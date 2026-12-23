//! 組裝引擎與各視窗共用的物件（AppHost.cs），並擁有引擎的執行緒（spec §3.3）。
//!
//! 平台自己的部分由 [`AppHostPlatform`] 傳入，這裡不含任何作業系統專屬的呼叫。
//!
//! 執行緒：
//! - [`AppHost`] 只在 UI 執行緒使用（建立、改設定、收尾）。
//! - 引擎跑在名為 `Engine` 的執行緒上，tokio 的單一執行緒執行環境。要交給 UI 執行緒的東西先放進信箱，再叫醒它一次
//!   （[`AppHostPlatform::wake_ui`]）；App 在 UI 執行緒上呼叫 [`AppHost::take_events`]。連續好幾份快照只留最新的一份。
//! - C# 在 UI 執行緒 `await` 的操作（檢查連線、複製 log、寫入、驗證 PAT）在引擎的執行緒上跑：把視窗回傳的請求交給同名的方法，
//!   結果是 [`HostEvent`] 的 `…Finished`，再交給那個視窗的 `finish_…`。App 對 [`HostEvent`] 的 `match` 寫不完整就編譯不過，
//!   所以不會漏掉哪一種結果。
//! - 其他執行緒要用的（單一實例的監聽）拿可以搬走的把手：[`AppHost::refresh_signal`]、[`AppHost::activation_signal`]、
//!   [`AppHost::background_errors`]。
//!
//! 和 C# 版不同的地方：
//! - 每秒一次的 `Tick` 由引擎的執行緒自己計時，不經過 UI 執行緒。UI 執行緒閒置時仍然每秒醒來一次：`Tick` 讓引擎走一步，
//!   每一步都發布快照，同 C# 版。內容沒變也不能直接略過：主視窗靠比 `WriteResult::snapshot_sequence` 新的快照清掉送出中的標記。
//! - 快照只在這裡轉一次 UI 執行緒，由 App 分送給開著的視窗。C# 版的每個視窗各自訂閱、各自轉送（EngineFeed.cs），
//!   這裡沒有對應的東西；剛打開的視窗用 [`AppHost::latest_snapshot`] 拿到最新的一份。

use std::future::pending;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};

use iigy_core::app_paths::AppPaths;
use iigy_core::auth::{CredentialStore, ProcessRunner};
use iigy_core::cancel::{Cancel, CancellationToken, Raced, race};
use iigy_core::data::{CacheRepository, clear_all_pools};
use iigy_core::engine::{
    BannerInfo, BannerKind, ConnectionCheckResult, CopyLogResult, EngineCommand, EngineDependencies, MonitorEngine,
    MonitorSnapshot, UpdateCheckRecord, WriteResult,
};
use iigy_core::error::{attempt, attempt_async};
use iigy_core::github::{ApiResult, GitHubApi, GitHubClient, HttpCacheEntry, HttpCacheStore};
use iigy_core::http::HttpTransport;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::logging::{ApiLog, ErrorLog, SecretRedactor};
use iigy_core::models::{AccountInfo, AppSettings};
use iigy_core::notifications::ToastContent;
use iigy_core::settings::SettingsService;
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::{CoreError, Result, tuning};
use parking_lot::Mutex;
use tokio::runtime::{Builder, Handle};

use crate::main_window::{CopyFailedLogRequest, SendWriteRequest};
use crate::settings_token_provider::{SettingsTokenProvider, TokenSettings};
use crate::settings_view_model::{CheckConnectionRequest, RequestId, VerifyTokenRequest};

/// User-Agent 的產品名稱（spec §4.1：`IsItGreenYet/<版本>`）。
const USER_AGENT_PRODUCT: &str = "IsItGreenYet";

/// 完整版本在版本號後面接 `+<commit>`，User-Agent 與畫面只放版本號。
const BUILD_METADATA_SEPARATOR: char = '+';

/// 設計選擇：結束時最多等引擎收尾這麼久，收不完就直接結束，不讓程式關不掉。
const HOST_DISPOSE_TIMEOUT: TimeSpan = TimeSpan::from_secs(5);

/// 引擎執行緒的名稱，除錯時看得出是哪一條。
const ENGINE_THREAD_NAME: &str = "Engine";

/// 開機自動啟動的登記（C# 的 `StartupManager`；`iigy-win` 的同名型別）。
pub trait StartupEntry {
    /// 以系統的實際狀態為準，使用者可能在外面手動改過。
    fn is_enabled(&self) -> bool;

    /// 已啟用，但還是沒有 `--tray` 的舊格式。
    fn needs_rewrite(&self) -> bool;

    /// 寫不進去時回 `CoreError::InvalidOperation` 或 `CoreError::Context`，訊息可以直接顯示給使用者。
    fn set_enabled(&self, enabled: bool) -> Result<()>;
}

/// `AppHost` 用到、每個平台自己提供的東西。
#[derive(Clone)]
pub struct AppHostPlatform {
    /// HTTP 傳輸層，不跟隨轉址。
    pub transport: Arc<dyn HttpTransport>,
    /// 存放 PAT 的地方。
    pub credentials: Arc<dyn CredentialStore>,
    /// PAT 的目標名稱，正式的是 `tuning::CREDENTIAL_TARGET`。
    pub credential_target: String,
    /// 執行 gh。
    pub processes: Arc<dyn ProcessRunner>,
    /// 設定頁用。
    pub startup_entry: Arc<dyn StartupEntry>,
    pub time: Arc<dyn TimeProvider>,
    /// 完整的版本（`iigy_version::INFORMATIONAL_VERSION`），寫進狀態表給命令列讀（第二階段 spec §2、§10.3）。
    pub app_version: String,
    /// 有事件等著處理：排一次「呼叫 [`AppHost::take_events`]」到 UI 執行緒。可以從任何執行緒呼叫（包括 UI 執行緒自己），
    /// 不可以當場執行；UI 執行緒已經結束（程式正在結束）時直接放棄。拿走事件之前不會再叫。
    pub wake_ui: Arc<dyn Fn() + Send + Sync>,
}

/// [`crate::app_startup::launch`] 準備好的東西。
pub struct AppHostParts {
    pub paths: AppPaths,
    pub settings_store: SettingsService,
    pub settings: AppSettings,
    pub error_log: Arc<ErrorLog>,
    pub redactor: Arc<SecretRedactor>,
    pub started_at_utc: DateTimeOffset,
    pub startup_warning: Option<StartupWarning>,
}

/// 啟動時資料庫或設定檔損毀復原的提示，依語言產生橫幅。同一次執行的 [`BannerInfo::notice_id`] 都相同：
/// 換語言時重新產生，使用者關掉的不會再出現。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupWarning {
    kind: StartupWarningKind,
    notice_id: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartupWarningKind {
    /// 資料庫已經重建；`backup_name` 是改名保留的檔名，沒有留備份時是 `None`。
    DatabaseRebuilt { backup_name: Option<String> },
    /// 設定檔損毀，已改名保留。
    SettingsRecovered,
    /// 設定檔讀不到、改名也失敗：檔案沒有被改名，不能說「已改名保留」。
    SettingsLoadFailed,
}

impl StartupWarning {
    pub fn new(kind: StartupWarningKind) -> Self {
        Self { kind, notice_id: BannerInfo::next_notice_id() }
    }

    pub fn kind(&self) -> &StartupWarningKind {
        &self.kind
    }

    pub fn banner(&self, language: AppLanguage) -> BannerInfo {
        let text = localization::of(language);
        let (kind, text) = match &self.kind {
            StartupWarningKind::DatabaseRebuilt { backup_name } => {
                (BannerKind::DatabaseRecovered, localization::database_rebuilt(backup_name.as_deref(), language))
            }
            StartupWarningKind::SettingsRecovered => {
                (BannerKind::SettingsRecovered, text.banner_settings_recovered.to_owned())
            }
            StartupWarningKind::SettingsLoadFailed => {
                (BannerKind::SettingsRecovered, text.banner_settings_load_failed.to_owned())
            }
        };
        BannerInfo { notice_id: self.notice_id, ..BannerInfo::new(kind, text, None) }
    }
}

/// 交給 UI 執行緒的事件。
#[derive(Debug)]
#[expect(clippy::large_enum_variant, reason = "同時只有幾個，不必為了大小多包一層")]
pub enum HostEvent {
    /// 引擎最新的快照：交給系統匣、主視窗，以及開著的 repo 管理頁與設定頁。
    Snapshot(Arc<MonitorSnapshot>),
    /// 要顯示的提示（spec §9.4）。
    Toast(ToastContent),
    /// 背景錯誤的橫幅（spec §15），交給主視窗。
    BackgroundError(BannerInfo),
    /// 另一份行程被啟動：把主視窗叫到前景。
    ActivationRequested,

    // ── 使用者操作的結果；成功、失敗、取消與 panic 都會送來 ──
    /// 交給 `MainWindow::finish_copy_failed_log`。
    CopyFailedLogFinished(Result<CopyLogResult>),
    /// 交給 `MainWindow::finish_send_write`。
    SendWriteFinished { run_id: i64, result: Result<WriteResult> },
    /// 交給 `SettingsWindow::finish_save`；設定頁已經關掉時丟掉。
    VerifyTokenFinished { id: RequestId, result: Result<ApiResult<AccountInfo>> },
    /// 交給 `SettingsWindow::finish_check_connection`；設定頁已經關掉時丟掉。
    CheckConnectionFinished { id: RequestId, result: Result<ConnectionCheckResult> },
}

/// 信箱裡的東西。
#[expect(clippy::large_enum_variant, reason = "同 HostEvent")]
enum Mail {
    Event(HostEvent),
    UpdateCheck(UpdateCheckRecord),
}

#[derive(Default)]
struct Mailbox {
    mail: Vec<Mail>,
    snapshot: Option<Arc<MonitorSnapshot>>,
    /// 已經叫過 UI 執行緒，它還沒來拿。
    scheduled: bool,
    /// 開始收尾之後不再收。
    closed: bool,
}

/// 其他執行緒回報背景錯誤用的把手（引擎的執行緒、監聽執行緒、網路變化的通知）。
#[derive(Clone)]
pub struct BackgroundErrors {
    shared: Arc<Shared>,
}

impl BackgroundErrors {
    /// 背景發生的未預期錯誤：寫 error.log；同一種錯誤在 `ERROR_BANNER_DEDUP_WINDOW` 內只用橫幅提示一次，
    /// 不跳對話框（spec §15）。可以從任何執行緒呼叫。橫幅是新的一則（新的識別碼）；文字用設定的語言，換語言時主畫面依種類重新產生。
    pub fn report(&self, context: &str, error: &CoreError) {
        if !self.shared.error_log.write(context, error) {
            return;
        }

        let language = self.shared.token_settings.lock().language;
        let text = localization::of(language).common_unexpected_error;
        let banner = BannerInfo {
            notice_id: BannerInfo::next_notice_id(),
            ..BannerInfo::new(BannerKind::UnexpectedError, text, None)
        };
        self.shared.deliver(Mail::Event(HostEvent::BackgroundError(banner)));
    }
}

/// UI 執行緒與其他執行緒共用的部分。
struct Shared {
    error_log: Arc<ErrorLog>,
    token_settings: Arc<Mutex<TokenSettings>>,
    mailbox: Mutex<Mailbox>,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn deliver(&self, mail: Mail) {
        self.put(|mailbox| mailbox.mail.push(mail));
    }

    fn put(&self, change: impl FnOnce(&mut Mailbox)) {
        {
            let mut mailbox = self.mailbox.lock();
            if mailbox.closed {
                return;
            }
            change(&mut mailbox);
            if std::mem::replace(&mut mailbox.scheduled, true) {
                return;
            }
        }
        // 在鎖外面叫：App 的實作可能也有自己的鎖。
        (self.wake_ui)();
    }
}

pub struct AppHost {
    paths: AppPaths,
    settings_store: SettingsService,
    settings: AppSettings,
    startup_warning: Option<StartupWarning>,
    redactor: Arc<SecretRedactor>,
    shared: Arc<Shared>,
    cache: Arc<CacheRepository>,
    engine: Arc<MonitorEngine>,
    /// 設定頁驗證 PAT 用（[`Self::verify_token`]）：和引擎共用傳輸層、api.log 與 User-Agent，但不讀快取。
    verify_api: Arc<GitHubApi>,
    credentials: Arc<dyn CredentialStore>,
    credential_target: String,
    startup_entry: Arc<dyn StartupEntry>,
    app_version: String,
    time: Arc<dyn TimeProvider>,
    /// 結束時取消。
    shutdown: CancellationToken,
    thread: Option<EngineThread>,
}

impl AppHost {
    /// 組裝引擎並啟動它的執行緒；監看要等 [`Self::start`] 才開始。
    pub fn new(parts: AppHostParts, platform: AppHostPlatform) -> Result<Self> {
        let AppHostParts { paths, settings_store, settings, error_log, redactor, started_at_utc, startup_warning } =
            parts;
        let AppHostPlatform {
            transport,
            credentials,
            credential_target,
            processes,
            startup_entry,
            time,
            app_version,
            wake_ui,
        } = platform;

        let shared = Arc::new(Shared {
            error_log: error_log.clone(),
            token_settings: Arc::new(Mutex::new(TokenSettings::from(&settings))),
            mailbox: Mutex::default(),
            wake_ui,
        });
        let api_log = Arc::new(ApiLog::new(paths.logs_directory(), redactor.clone(), time.clone()));
        let user_agent = user_agent(&app_version);
        let verify_api = Arc::new(GitHubApi::new(Arc::new(GitHubClient::new(
            transport.clone(),
            Arc::new(NoHttpCache),
            api_log.clone(),
            time.clone(),
            user_agent.clone(),
        ))));
        let cache = Arc::new(CacheRepository::new(paths.cache_db_path(), time.clone()));
        let token_provider = SettingsTokenProvider::new(
            shared.token_settings.clone(),
            processes,
            credentials.clone(),
            &credential_target,
        );
        let engine = MonitorEngine::new(EngineDependencies {
            time: time.clone(),
            transport,
            paths: paths.clone(),
            cache: cache.clone(),
            settings: settings.clone(),
            token_provider: Arc::new(token_provider),
            api_log,
            error_log,
            redactor: redactor.clone(),
            user_agent,
            started_at_utc,
            app_version: app_version.clone(),
        });

        let inbox = shared.clone();
        engine.on_snapshot(move |snapshot| inbox.put(|mailbox| mailbox.snapshot = Some(snapshot.clone())));
        let inbox = shared.clone();
        engine.on_toast(move |content| inbox.deliver(Mail::Event(HostEvent::Toast(content.clone()))));
        let inbox = shared.clone();
        engine.on_update_check_recorded(move |record| inbox.deliver(Mail::UpdateCheck(record.clone())));

        let thread = EngineThread::spawn({
            let engine = engine.clone();
            async move { engine.dispose().await }
        })?;
        Ok(Self {
            paths,
            settings_store,
            settings,
            startup_warning,
            redactor,
            shared,
            cache,
            engine,
            verify_api,
            credentials,
            credential_target,
            startup_entry,
            app_version,
            time,
            shutdown: CancellationToken::new(),
            thread: Some(thread),
        })
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    /// App 與引擎共用的 error.log（同一個遮罩、同一個去重狀態）。
    pub fn error_log(&self) -> &Arc<ErrorLog> {
        &self.shared.error_log
    }

    pub fn redactor(&self) -> &Arc<SecretRedactor> {
        &self.redactor
    }

    pub fn time(&self) -> &Arc<dyn TimeProvider> {
        &self.time
    }

    /// 啟動時資料庫或設定檔損毀復原的提示，交給主視窗。
    pub fn startup_warning(&self) -> Option<&StartupWarning> {
        self.startup_warning.as_ref()
    }

    /// 畫面上顯示的版本（設定頁最下方）：不含 `+` 後面的 commit；沒有版本時是空字串。
    pub fn display_version(&self) -> &str {
        display_version(&self.app_version)
    }

    pub fn credentials(&self) -> &dyn CredentialStore {
        self.credentials.as_ref()
    }

    pub fn credential_target(&self) -> &str {
        &self.credential_target
    }

    pub fn startup_entry(&self) -> &dyn StartupEntry {
        self.startup_entry.as_ref()
    }

    // ── 設定 ──────────────────────────────────────────────────────

    /// 目前的設定。
    pub fn settings(&self) -> &AppSettings {
        &self.settings
    }

    /// 改記憶體裡的設定。引擎取 token 用的認證方式、語言跟著更新；其他設定引擎有自己的一份，
    /// 設定頁儲存時另外送 `EngineCommand::SettingsChanged`。
    pub fn change_settings(&mut self, change: impl FnOnce(&mut AppSettings)) {
        change(&mut self.settings);
        *self.shared.token_settings.lock() = TokenSettings::from(&self.settings);
    }

    /// 寫進 settings.json，失敗時由呼叫端決定怎麼提示。所有存檔都在 UI 執行緒：[`SettingsService`] 沒有鎖。
    pub fn save_settings(&self) -> Result<()> {
        self.settings_store.save(&self.settings)
    }

    // ── 事件 ──────────────────────────────────────────────────────

    /// 取出等著處理的事件，依發生的順序；快照只有最新的一份，排在最後面。
    ///
    /// 引擎交回的「上次檢查新版本的時間與已通知版本」在這裡寫進設定並存檔，不往外傳。那是背景工作，失敗只寫 error.log，
    /// 不跳訊息條、橫幅或對話框；記憶體的值留著，下一次成功的存檔會一起寫出。
    pub fn take_events(&mut self) -> Vec<HostEvent> {
        let (mail, snapshot) = {
            let mut mailbox = self.shared.mailbox.lock();
            mailbox.scheduled = false;
            (std::mem::take(&mut mailbox.mail), mailbox.snapshot.take())
        };
        let mut events = Vec::with_capacity(mail.len() + 1);
        for mail in mail {
            match mail {
                Mail::Event(event) => events.push(event),
                Mail::UpdateCheck(record) => self.save_update_check(&record),
            }
        }
        events.extend(snapshot.map(HostEvent::Snapshot));
        events
    }

    fn save_update_check(&mut self, record: &UpdateCheckRecord) {
        let saved = attempt(|| {
            record.apply_to(&mut self.settings);
            self.settings_store.save(&self.settings)
        });
        if let Err(error) = saved {
            self.shared.error_log.write("儲存檢查新版本紀錄失敗", &error);
        }
    }

    /// 同 [`BackgroundErrors::report`]。
    pub fn report_background_error(&self, context: &str, error: &CoreError) {
        self.background_errors().report(context, error);
    }

    /// 給其他執行緒回報背景錯誤用。
    pub fn background_errors(&self) -> BackgroundErrors {
        BackgroundErrors { shared: self.shared.clone() }
    }

    /// 單一實例的監聽執行緒收到「把視窗叫出來」時呼叫：交回 UI 執行緒處理（[`HostEvent::ActivationRequested`]）。
    pub fn activation_signal(&self) -> impl Fn() + Send + Sync + use<> {
        let shared = self.shared.clone();
        move || shared.deliver(Mail::Event(HostEvent::ActivationRequested))
    }

    /// 單一實例的監聽執行緒收到命令列 `--refresh` 的訊號時呼叫（第二階段 spec §10.5）：直接交給引擎，不必經過 UI 執行緒。
    /// 引擎已經釋放時不做事，結束途中收到的訊號就此忽略。
    pub fn refresh_signal(&self) -> impl Fn() + Send + Sync + use<> {
        let engine = self.engine.clone();
        move || engine.post(EngineCommand::CliRefresh)
    }

    // ── 引擎 ──────────────────────────────────────────────────────

    pub fn post(&self, command: EngineCommand) {
        self.engine.post(command);
    }

    /// 引擎最近發布的快照，可能比 [`HostEvent::Snapshot`] 送來的還新；還沒有任何快照時是 `None`。
    pub fn latest_snapshot(&self) -> Option<Arc<MonitorSnapshot>> {
        self.engine.latest_snapshot()
    }

    /// 開始監看，並每 `ENGINE_TICK` 呼叫一次引擎的 `tick`（spec §3.1：睡眠偵測與喚醒迴圈都靠它）。
    /// 啟動失敗時停掉 `tick`（引擎沒在跑，每秒只會一直失敗），寫 error.log 並用橫幅提示（spec §15）。
    pub fn start(&self) {
        let Some(thread) = &self.thread else { return };
        let engine = self.engine.clone();
        let time = self.time.clone();
        let errors = self.background_errors();
        let cancel = Cancel::from(self.shutdown.clone());
        thread.runtime.spawn(async move {
            let ticking = CancellationToken::new();
            let ticked = engine.clone();
            tokio::spawn(tick_periodically(move || ticked.tick(), time, errors.clone(), cancel.link(&ticking)));
            if let Err(error) = attempt_async(engine.start(&cancel)).await {
                ticking.cancel();
                // 程式正在結束時的取消不是錯誤。
                if !(error.is_cancelled() && cancel.is_cancelled()) {
                    errors.report("監看引擎啟動失敗", &error);
                }
            }
        });
    }

    /// 在引擎的執行緒上跑 `work`，結果（含 panic）包成 `finished` 的事件送回 UI 執行緒。
    /// 程式開始結束之後不再送：那時已經沒有人要看（C# 版的 Dispatcher 已經關閉，接續的部分同樣直接被放棄）。
    fn run<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T>> + Send + 'static,
        finished: impl FnOnce(Result<T>) -> HostEvent + Send + 'static,
    ) {
        let Some(thread) = &self.thread else { return };
        let shared = self.shared.clone();
        thread.runtime.spawn(async move {
            let result = attempt_async(work).await;
            shared.deliver(Mail::Event(finished(result)));
        });
    }

    /// 「複製失敗的 log」（spec §10.9）；結果是 [`HostEvent::CopyFailedLogFinished`]。
    pub fn copy_failed_log(&self, request: CopyFailedLogRequest) {
        let engine = self.engine.clone();
        let work = async move { engine.copy_failed_log(request.repo_id, request.run_id, &request.cancel).await };
        self.run(work, HostEvent::CopyFailedLogFinished);
    }

    /// 重跑或取消（第二階段 spec §5）；結果是 [`HostEvent::SendWriteFinished`]。
    pub fn send_write(&self, request: SendWriteRequest) {
        let SendWriteRequest { action, repo_id, run_id, expected_attempt, cancel } = request;
        let engine = self.engine.clone();
        let work = async move { engine.send_write(action, repo_id, run_id, expected_attempt, &cancel).await };
        self.run(work, move |result| HostEvent::SendWriteFinished { run_id, result });
    }

    /// 設定頁的「檢查連線」（spec §11.2）；結果是 [`HostEvent::CheckConnectionFinished`]。
    pub fn check_connection(&self, request: CheckConnectionRequest) {
        let CheckConnectionRequest { id, cancel } = request;
        let engine = self.engine.clone();
        let work = async move { engine.check_connection(&cancel).await };
        self.run(work, move |result| HostEvent::CheckConnectionFinished { id, result });
    }

    /// 設定頁「儲存前先用 E1 驗證」PAT（spec §11.2、§13.3）：用候選的 token 單獨送一次 GET /user，
    /// 不經過引擎，也不改變引擎正在用的 token。共用引擎的傳輸層（不跟隨轉址）、api.log 與 User-Agent；
    /// 不帶 If-None-Match，結果也不寫進快取。結果是 [`HostEvent::VerifyTokenFinished`]。
    pub fn verify_token(&self, request: VerifyTokenRequest) {
        let VerifyTokenRequest { id, token, cancel } = request;
        let api = self.verify_api.clone();
        let work = async move {
            if token.as_str().trim().is_empty() {
                return Err(CoreError::Argument("the token must not be blank".to_owned()));
            }
            api.get_user(Some(token.as_str()), &cancel).await
        };
        self.run(work, move |result| HostEvent::VerifyTokenFinished { id, result });
    }

    /// 設定頁顯示「目前登入的 login」（spec §11.2）：快照沒有帳號，讀引擎最近一次驗證成功時寫進 cache.db 的帳號。
    /// 和引擎同時讀寫沒有問題（各用一條連線，WAL）。
    pub fn read_account(&self) -> Result<Option<AccountInfo>> {
        self.cache.get_account()
    }

    // ── 結束 ──────────────────────────────────────────────────────

    /// 結束的第一步：不再把事件交給 UI 執行緒，還沒處理的也丟掉。之後才收掉提示與系統匣，它們就不會再收到東西。
    pub fn stop_events(&self) {
        *self.shared.mailbox.lock() = Mailbox { closed: true, ..Mailbox::default() };
    }

    /// 停止引擎並結束它的執行緒，最多等 `HOST_DISPOSE_TIMEOUT`；時限內收完才關閉資料庫的連線。可以重複呼叫。
    pub fn shut_down(&mut self) {
        self.shut_down_within(HOST_DISPOSE_TIMEOUT);
    }

    fn shut_down_within(&mut self, limit: TimeSpan) {
        self.stop_events();
        self.shutdown.cancel();
        let Some(thread) = self.thread.take() else { return };
        match thread.stop(limit) {
            Stopped::Finished(Ok(())) => {}
            Stopped::Finished(Err(error)) => {
                self.shared.error_log.write("結束監看引擎失敗", &error);
            }
            Stopped::TimedOut => {
                let seconds = limit.total_seconds();
                self.shared
                    .error_log
                    .write_message("結束程式", &format!("監看引擎在 {seconds} 秒內沒有收尾完成，直接結束。"));
                // 引擎可能就是卡在磁碟上，關閉連線會跟著卡住。不關也不會遺失資料：WAL 留著，下次開啟時 SQLite 自己接上。
                return;
            }
        }

        // 引擎停下之後才關：最後一條連線關閉時 SQLite 才會把 WAL 寫回主檔並刪掉附屬檔。
        clear_all_pools();
    }
}

/// 啟動到一半失敗、沒有走到結束流程時也要停下引擎。
impl Drop for AppHost {
    fn drop(&mut self) {
        self.shut_down();
    }
}

async fn tick_periodically(tick: impl Fn(), time: Arc<dyn TimeProvider>, errors: BackgroundErrors, cancel: Cancel) {
    while race(time.delay(tuning::ENGINE_TICK), &cancel, pending()).await == Raced::Done(()) {
        let ticked = attempt(|| {
            tick();
            Ok(())
        });
        if let Err(error) = ticked {
            // tick 只記時間戳並喚醒迴圈，會失敗代表引擎已經不能用；停下來，免得每秒寫一筆 error.log。
            errors.report("監看引擎 Tick 失敗", &error);
            return;
        }
    }
}

fn user_agent(app_version: &str) -> String {
    match display_version(app_version) {
        "" => USER_AGENT_PRODUCT.to_owned(),
        version => format!("{USER_AGENT_PRODUCT}/{version}"),
    }
}

/// 完整版本裡的版本號，不含 `+` 之後的 commit；空白時是空字串。
pub fn display_version(app_version: &str) -> &str {
    let version = app_version.split(BUILD_METADATA_SEPARATOR).next().unwrap_or_default();
    if version.trim().is_empty() { "" } else { version }
}

/// 驗證 PAT 用的空快取：一律沒有 ETag，請求不帶 If-None-Match。
struct NoHttpCache;

impl HttpCacheStore for NoHttpCache {
    fn get(&self, _: &str) -> Result<Option<HttpCacheEntry>> {
        Ok(None)
    }
}

// ── 引擎的執行緒 ──────────────────────────────────────────────────

/// 一條執行緒跑一個單一執行緒的執行環境，直到 [`Self::stop`]。
struct EngineThread {
    runtime: Handle,
    stop: CancellationToken,
    finished: mpsc::Receiver<Result<()>>,
    thread: JoinHandle<()>,
}

enum Stopped {
    /// 收尾完成（或失敗），執行緒已經結束。
    Finished(Result<()>),
    /// 時限內沒有結束；執行緒留著，行程結束時由系統收回。
    TimedOut,
}

impl EngineThread {
    /// `close`：停止時要做的收尾。
    fn spawn(close: impl Future<Output = ()> + Send + 'static) -> Result<Self> {
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let handle = runtime.handle().clone();
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        let (done, finished) = mpsc::channel();
        let thread = thread::Builder::new().name(ENGINE_THREAD_NAME.to_owned()).spawn(move || {
            // 執行環境只有在這裡面才會跑：交給它的工作都在這條執行緒上輪流執行。
            let result = runtime.block_on(async {
                stopped.cancelled().await;
                attempt_async(async {
                    close.await;
                    Ok(())
                })
                .await
            });
            // 還沒做完的工作在這裡丟掉，之後才算收尾完成。
            drop(runtime);
            // 等的人已經放棄時沒有人收。
            let _ = done.send(result);
        })?;
        Ok(Self { runtime: handle, stop, finished, thread })
    }

    fn stop(self, limit: TimeSpan) -> Stopped {
        self.stop.cancel();
        let result = match self.finished.recv_timeout(limit.to_duration()) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => return Stopped::TimedOut,
            // 執行緒沒有回報就結束了：收尾之外的地方 panic。
            Err(RecvTimeoutError::Disconnected) => Err(CoreError::Panic("the engine thread panicked".to_owned())),
        };
        // 已經回報完，只剩下從函式返回。
        let _ = self.thread.join();
        Stopped::Finished(result)
    }
}

#[cfg(test)]
mod tests;
