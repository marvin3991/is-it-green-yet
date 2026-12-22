//! 監看引擎：單一背景迴圈，序列化送出請求、寫入 DB、發布快照（MonitorEngine*.cs；spec §3.1）。
//! App 只透過這裡的公開成員互動。
//!
//! 執行緒模型：
//! - 引擎跑在自己的執行緒上，tokio 的單一執行緒執行環境。輪詢的每一步（[`MonitorEngine::run_once`] 與背景迴圈）由
//!   `step_gate` 序列化，一次只有一步在跑；步驟專用的狀態是它保護的 [`StepState`]，只能用 `&mut` 拿到。
//! - [`MonitorEngine::tick`]、[`MonitorEngine::post`]、[`MonitorEngine::latest_snapshot`] 可從任何執行緒呼叫。
//! - 使用者操作（複製失敗 log、檢查連線、寫入）走另一條工作（spec §3.1），和輪詢共用同一個 `RequestThrottle`：
//!   `time_until_allowed` 與 `record_sent` 一律在 `throttle_gate` 裡成對呼叫。使用者操作只碰 [`SharedState`] 與有鎖的服務；
//!   要改步驟狀態時排進 `user_effects`，由下一步套用。
//! - 事件在引擎的執行緒上呼叫，由 App 自己轉到 UI 執行緒；處理常式裡的 panic 只寫 error.log，不影響迴圈。
//! - 畫面文字（快照、橫幅、提示、使用者操作的結果）一律用設定裡的語言（[`MonitorEngine::language`]）；
//!   [`EngineCommand::SettingsChanged`] 換了語言時，記住的文字（全域暫停與一次性提示的橫幅、repo 的問題標示）用新的語言重建。
//! - [`MonitorEngine::dispose`] 先取消，再等進行中的步驟（含 [`MonitorEngine::start`] 的初始化）與使用者操作結束；
//!   之後才結束的操作一律以取消結束。
//!
//! 錯誤的規則：C# 的每一個 `catch (Exception)` 對應一個 `attempt`／`attempt_async`，不可以只看 `Result`（panic 也要攔）。
//! `catch (OperationCanceledException) when (ct.IsCancellationRequested) { throw; }` 對應 [`is_stopping`]。

// 骨架階段：還沒填的方法用不到參數，也還沒有人呼叫。全部填完之後移除這一行。
#![allow(dead_code, unused_variables)]

mod actions;
mod commands;
mod post_action;
mod repos;
mod requests;
mod snapshot;
mod state;
mod status;
mod targets;
mod update_check;
mod user_actions;
mod writes;

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use tokio::sync::Semaphore;

use self::snapshot::BuiltSnapshot;
use super::state::{
    EngineSettings, Handlers, NO_RECOVERY_RETRY, NO_TICK, NoticeKind, OFFLINE_PROBE_TARGET, SharedState, StepState,
    WakeSignal,
};
use super::{EngineCommand, EngineDependencies, MonitorSnapshot, PollTarget, UpdateCheckRecord, engine_text};
use crate::auth::{AuthManager, AuthStatus};
use crate::cancel::{Cancel, race};
use crate::data::{CacheRepository, database_initializer};
use crate::error::{attempt, attempt_async};
use crate::github::{GitHubApi, GitHubClient};
use crate::localization::{self, AppLanguage};
use crate::models::{AuthMode, RepoInfo};
use crate::notifications::ToastContent;
use crate::polling::{
    ForbiddenBurstDetector, OfflineDetector, RequestThrottle, SecondaryBackoff, ServerErrorDetector, error_backoff,
    stretch_factor,
};
use crate::time::{DateTimeOffset, TimeProvider, TimeSpan};
use crate::updates::SemVersion;
use crate::{CoreError, Result, hook_scope, tuning};

/// 連續重建幾次（舊檔改名保留或丟棄都算）之後，又讀到損毀就改用退避（`recover_database_if_needed`）；兩次重建相隔不到
/// [`tuning::REBUILD_STREAK_WINDOW`] 才算連續，不管損毀是在寫回、重讀、寫狀態表還是步驟主體讀到的。
/// 是 2：新的資料庫只損毀一次時，第一次仍立即再重建一次（同一步結尾，或下一個步驟開頭），不必等退避；
/// 再讀到損毀才當成儲存層持續損毀，不再每一步或每個請求都改名重建。
const REBUILDS_BEFORE_BACKOFF: i32 = 2;

/// 丟棄損毀的資料庫之前 error.log 的標題。不可以包含「重建快取資料庫」或「讀取快取資料庫」：那兩個是重試失敗的紀錄，測試在數它們。
const DATABASE_DISCARDED_CONTEXT: &str = "未保留損毀的快取資料庫";

pub struct MonitorEngine {
    deps: EngineDependencies,
    time: Arc<dyn TimeProvider>,
    cache: Arc<CacheRepository>,
    client: Arc<GitHubClient>,
    /// 讀取的端點，也是四個寫入端點（`ActionsWriter`，第二階段 spec §3.1）；寫入只有 `send_write` 會用。
    api: GitHubApi,
    auth: AuthManager,
    throttle: RequestThrottle,
    secondary: SecondaryBackoff,
    forbidden_burst: ForbiddenBurstDetector,
    offline: OfflineDetector,
    server_errors: ServerErrorDetector,

    /// 目前版本；解析不了時是 `None`，這次執行不檢查，送了也比不出結果。
    current_version: Option<SemVersion>,

    /// 程式啟動時間：首輪時間界線的起點（spec §9.3）。執行中重建資料庫也不改（spec §9.3 最後一點、§14.3）；
    /// 重建前已經通知過的結果由 `SessionNotifiedStore` 擋下，不重發。
    epoch_utc: DateTimeOffset,

    /// 程式啟動（建立引擎）時的單調時間戳：「無法更新」最早從這裡起算（spec §7.3），剛啟動時不會全部算進去。
    started_at_timestamp: i64,

    /// 步驟的閘門，也是步驟專用狀態的所有者。
    step_gate: tokio::sync::Mutex<StepState>,

    /// 使用者操作的名額（[`tuning::MAX_CONCURRENT_USER`]），先到先得。
    user_gate: Semaphore,

    pub(super) shared: SharedState,
}

// ── App 與測試用的介面 ────────────────────────────────────────────
impl MonitorEngine {
    pub fn new(deps: EngineDependencies) -> Arc<Self> {
        let shared = SharedState::new(&deps.settings);
        let refresh_mode = shared.settings.lock().refresh_mode;
        let time = deps.time.clone();
        let client = Arc::new(GitHubClient::new(
            deps.transport.clone(),
            deps.cache.clone(),
            deps.api_log.clone(),
            time.clone(),
            deps.user_agent.clone(),
        ));
        Arc::new(Self {
            cache: deps.cache.clone(),
            api: GitHubApi::new(client.clone()),
            client,
            auth: AuthManager::new(deps.token_provider.clone(), deps.redactor.clone()),
            throttle: RequestThrottle::new(time.clone()),
            secondary: SecondaryBackoff::new(time.clone()),
            forbidden_burst: ForbiddenBurstDetector::new(time.clone()),
            offline: OfflineDetector::default(),
            server_errors: ServerErrorDetector::default(),
            current_version: SemVersion::try_parse_current(&deps.app_version),
            epoch_utc: deps.started_at_utc,
            started_at_timestamp: time.timestamp(),
            step_gate: tokio::sync::Mutex::new(StepState::new(&deps, refresh_mode)),
            user_gate: Semaphore::new(tuning::MAX_CONCURRENT_USER),
            shared,
            time,
            deps,
        })
    }

    /// 每發布一份快照呼叫一次（在引擎的執行緒上）。沒有取消登記：App 只登記一次，自己分送給各個視窗。
    pub fn on_snapshot(&self, handler: impl Fn(&Arc<MonitorSnapshot>) + Send + Sync + 'static) {
        self.shared.snapshot_handlers.lock().push(Arc::new(handler));
    }

    pub fn on_toast(&self, handler: impl Fn(&ToastContent) + Send + Sync + 'static) {
        self.shared.toast_handlers.lock().push(Arc::new(handler));
    }

    /// 檢查新版本的上次檢查時間或已通知版本改變了：引擎不寫設定檔，由 App 轉回 UI 執行緒寫入並存檔。
    pub fn on_update_check_recorded(&self, handler: impl Fn(&UpdateCheckRecord) + Send + Sync + 'static) {
        self.shared.update_check_handlers.lock().push(Arc::new(handler));
    }

    /// 最後一份已發布的快照；還沒發布過是 `None`。可以從任何執行緒讀。
    pub fn latest_snapshot(&self) -> Option<Arc<MonitorSnapshot>> {
        self.shared.last_snapshot.lock().clone()
    }

    /// App 每秒呼叫：記錄單調時間戳、喚醒迴圈。
    ///
    /// 相鄰兩次 tick 的單調時鐘間隔超過 `SLEEP_GAP_THRESHOLD` 就記下「剛喚醒」，由下一步處理（spec §6.5 喚醒的備援）。
    /// 迴圈正在等請求時 tick 照樣記錄，所以睡眠期間卡住的請求不影響判斷。
    pub fn tick(&self) {
        if self.is_disposed() {
            return;
        }

        let now = self.time.timestamp();
        let previous = self.shared.last_tick.swap(now, Ordering::AcqRel);
        if previous != NO_TICK && self.time.elapsed_between(previous, now) > tuning::SLEEP_GAP_THRESHOLD {
            self.shared.sleep_gap_detected.store(true, Ordering::Release);
        }

        self.wake();
    }

    pub fn post(&self, command: EngineCommand) {
        if self.is_disposed() {
            return;
        }

        if let EngineCommand::SettingsChanged(settings) = &command {
            // 不等指令處理：按下儲存之後就不會再有新的檢查請求，進行中的結果也看得到已經關閉（見 `check_for_updates` 的說明）。
            self.shared.check_for_updates.store(settings.check_for_updates, Ordering::Release);
        }
        self.shared.commands.lock().push_back(command);
        self.wake();
    }

    /// 讀 DB → 發布快取快照 → 認證 → 開始迴圈。要在引擎的執行環境裡呼叫。
    ///
    /// 迴圈不等它結束；`cancel` 取消時迴圈也會停下。讀 DB 失敗也不往外丟（spec §15）：照樣發布帶橫幅的快照並開始迴圈，
    /// 由迴圈稍後重試。初始化期間（取 token 最多 `GH_TIMEOUT`）呼叫 [`Self::dispose`] 時以取消結束，不啟動迴圈。
    pub async fn start(self: &Arc<Self>, cancel: &Cancel) -> Result<()> {
        self.check_disposed()?;
        if self.shared.started.swap(true, Ordering::AcqRel) {
            return Err(CoreError::InvalidOperation("監看引擎已經啟動。".to_owned()));
        }

        // 一開始就連到 lifetime：初始化期間釋放引擎也會取消它。
        let linked = cancel.link(&self.shared.lifetime);
        // catch：迴圈沒有啟動時，呼叫端取消初始化之後還可以再呼叫一次。
        let result = attempt_async(self.initialize_and_start_loop(linked)).await;
        if result.is_err() && self.shared.loop_task.lock().is_none() {
            self.shared.started.store(false, Ordering::Release);
        }
        result
    }

    /// 測試用：這個引擎重建了幾次資料庫。丟棄不留檔，所以備份份數不等於重建次數。
    #[doc(hidden)]
    pub fn database_rebuild_count(&self) -> i64 {
        self.shared.database_rebuild_count.load(Ordering::Acquire)
    }

    /// 測試用：處理所有排隊的指令，再最多送出一個到期請求；回傳送出的請求數。
    ///
    /// 一個目標收到 401、換到新 token 重送一次時算 2 個請求；節流器不放行而把重送延後時，這一步算 1 個。
    /// 背景迴圈每一步也是同一套步驟（spec §3.1）。
    #[doc(hidden)]
    pub async fn run_once(&self, cancel: &Cancel) -> Result<i32> {
        self.check_disposed()?;
        let (sent, _) = self.step(&cancel.link(&self.shared.lifetime)).await?;
        Ok(sent)
    }

    /// 停止引擎；可以重複呼叫，第二次以後立刻回傳。要在引擎的執行環境裡呼叫。
    pub async fn dispose(&self) {
        if self.shared.disposed.swap(true, Ordering::AcqRel) {
            return;
        }

        self.shared.lifetime.cancel();
        self.wake();

        // 等進行中的步驟（含 start 的初始化）結束；已經取消，之後不會再開始新的一步。
        drop(self.step_gate.lock().await);
        let loop_task = self.shared.loop_task.lock().take();
        if let Some(loop_task) = loop_task {
            // 迴圈自己攔下所有錯誤，只會正常結束。
            let _ = loop_task.await;
        }

        // 等進行中的使用者操作結束（排隊中的已經因為取消而離開）。這些名額不再歸還。
        for _ in 0..tuning::MAX_CONCURRENT_USER {
            if let Ok(slot) = self.user_gate.acquire().await {
                slot.forget();
            }
        }

        let mut st = self.step_gate.lock().await;
        self.persist_pending_choices(&mut st);

        // 命令列靠 stopped_at 分辨「App 已正常結束」和「App 當掉或停住」（第二階段 spec §10.2、§10.6）。
        self.write_stopped_status(&mut st);
    }
}

// ── 小工具 ────────────────────────────────────────────────────────

/// 停止中的取消：照原樣往外傳，不當成錯誤回報（C# 的 `catch (OperationCanceledException) when (ct.IsCancellationRequested) throw;`）。
/// 沒有要求停止、卻收到取消的（例如下層自己的逾時）是一般的錯誤。
pub(super) fn is_stopping(error: &CoreError, cancel: &Cancel) -> bool {
    error.is_cancelled() && cancel.is_cancelled()
}

impl MonitorEngine {
    /// 畫面文字的語言（設定裡的）。
    pub(super) fn language(&self) -> AppLanguage {
        self.settings().language
    }

    pub(super) fn settings(&self) -> EngineSettings {
        *self.shared.settings.lock()
    }

    pub(super) fn is_disposed(&self) -> bool {
        self.shared.disposed.load(Ordering::Acquire)
    }

    pub(super) fn version_error(&self) -> bool {
        self.shared.version_error.load(Ordering::Acquire)
    }

    pub(super) fn wake(&self) {
        self.shared.wake.lock().cancel();
    }

    fn check_disposed(&self) -> Result<()> {
        if self.is_disposed() { Err(CoreError::Disposed) } else { Ok(()) }
    }

    /// 已經開始釋放或呼叫端取消時，以取消結束。
    fn check_stopping(&self, cancel: &Cancel) -> Result<()> {
        cancel.check()?;
        if self.is_disposed() { Err(CoreError::Cancelled) } else { Ok(()) }
    }

    /// 改名重建失敗，或重建後仍損毀，還在等重試（不管到了重試的時間沒有）。
    pub(super) fn recovery_retry_scheduled(&self) -> bool {
        self.shared.recover_retry_at.load(Ordering::Acquire) != NO_RECOVERY_RETRY
    }

    /// 從 `since` 起算經過 `interval` 還要多久；已經過了回 0。
    pub(super) fn remaining(&self, since: i64, interval: TimeSpan) -> TimeSpan {
        (interval - self.time.elapsed_since(since)).max(TimeSpan::ZERO)
    }

    /// 逐一呼叫每個處理常式：其中一個 panic，其他照樣收到（spec §15）。
    pub(super) fn raise<T>(&self, handlers: &Handlers<T>, value: &T, context: &str) {
        // 先複製一份再呼叫：處理常式可能回頭登記新的，不能拿著鎖。
        let handlers = handlers.lock().clone();
        for handler in handlers {
            if let Err(error) = attempt(|| {
                handler(value);
                Ok(())
            }) {
                self.report_unexpected(context, &error);
            }
        }
    }

    /// 寫 error.log；`ErrorLog::write` 回 `true`（這種錯誤 10 分鐘內第一次）時才換上新的一則提示（spec §10.2）。
    /// 兩條工作都會呼叫。
    ///
    /// cache.db 損毀不提示未預期錯誤：記下來交給下一次 `recover_database_if_needed` 改名重建（什麼時候重建見 `database_corrupt`），
    /// 改顯示「快取資料庫已復原」（spec §15）。
    /// 改名重建正在退避中時不喚醒迴圈：到了重試的時間迴圈自己會醒來（`next_wake_delay`），不會空轉。
    pub(super) fn report_unexpected(&self, context: &str, error: &CoreError) {
        hook_scope!("ReportUnexpected");
        let first_in_window = self.deps.error_log.write(context, error);
        if error.is_database_corruption() {
            self.shared.database_corrupt.store(true, Ordering::Release);
            if !self.recovery_waiting() {
                self.wake();
            }

            return;
        }

        if first_in_window {
            self.set_notice(NoticeKind::Unexpected, |language| engine_text::unexpected_error(language).to_owned());
        }
    }
}

// ── 啟動、迴圈與一步 ──────────────────────────────────────────────
impl MonitorEngine {
    /// [`Self::start`] 的主體：在步驟的閘門裡初始化，再啟動迴圈。
    async fn initialize_and_start_loop(self: &Arc<Self>, cancel: Cancel) -> Result<()> {
        cancel.check()?;
        let mut st = crate::cancel::or_cancelled(self.step_gate.lock(), &cancel).await?;
        self.check_stopping(&cancel)?;
        if !self.ensure_initialized(&mut st, &cancel).await? {
            self.publish_snapshot(&mut st);
        }

        self.check_stopping(&cancel)?;
        let engine = Arc::clone(self);
        *self.shared.loop_task.lock() = Some(tokio::spawn(async move { engine.run_loop(&cancel).await }));
        Ok(())
    }

    async fn run_loop(&self, cancel: &Cancel) {
        while !cancel.is_cancelled() {
            // 先換上新的喚醒訊號再做這一步：步驟進行中收到的 tick 或指令會讓下面的等待立刻結束。
            let signal = WakeSignal::new();
            *self.shared.wake.lock() = signal.clone();

            // catch：step 自己會攔下每一步的錯誤；這裡只是最後一道防線，迴圈不能停（spec §15）。
            let (sent, next_wake) = match attempt_async(self.step(cancel)).await {
                Ok(done) => done,
                // 停止中（dispose 或 start 的 cancel 取消）：不管是哪一種錯誤都不回報。
                Err(_) if cancel.is_cancelled() => return,
                Err(error) => {
                    self.report_unexpected("監看迴圈", &error);
                    (0, Some(tuning::ENGINE_TICK))
                }
            };

            if sent > 0 {
                continue;
            }

            // catch：等待本身不會失敗，除了時間來源 panic。
            match attempt_async(self.wait_for_wake(&signal, next_wake, cancel)).await {
                Err(error) if is_stopping(&error, cancel) => return,
                Err(error) => self.report_unexpected("監看迴圈", &error),
                Ok(()) => {}
            }
        }
    }

    /// 等喚醒訊號或 `delay`，取最早者；`delay` 是 `None` 代表只等喚醒。
    async fn wait_for_wake(&self, signal: &WakeSignal, delay: Option<TimeSpan>, cancel: &Cancel) -> Result<()> {
        if delay.is_some_and(|delay| delay <= TimeSpan::ZERO) {
            return Ok(());
        }

        let deadline = async {
            match delay {
                Some(delay) => self.time.delay(delay).await,
                None => std::future::pending().await,
            }
        };
        race(signal.cancelled(), cancel, deadline).await;
        cancel.check()
    }

    /// 迴圈的一步（spec §3.1）：指令 → 睡眠偵測 → 送一個到期請求並處理 → 清理 → 提示 → 命令列刷新的完成判斷 → 快照與狀態表。
    /// 回傳送出的請求數，與迴圈下一次最晚要在多久後醒來（`None` 代表只等喚醒訊號）。
    async fn step(&self, cancel: &Cancel) -> Result<(i32, Option<TimeSpan>)> {
        cancel.check()?;
        let mut st = crate::cancel::or_cancelled(self.step_gate.lock(), cancel).await?;
        self.check_disposed()?;
        let st = &mut *st;

        // catch：單一步失敗不能讓迴圈停掉（spec §15）；後半段不管前半段有沒有失敗都要做。
        let sent = match attempt_async(self.step_body(st, cancel)).await {
            Ok(sent) => sent,
            Err(error) if is_stopping(&error, cancel) => return Err(error),
            Err(error) => {
                self.report_unexpected("監看迴圈", &error);
                0
            }
        };

        // 這一步讀寫 DB 時發現損毀：馬上改名重建，這一步的快照就帶著復原的提示（spec §15）。
        // 改名重建還在退避中時等到重試的時間；連續重建已達 REBUILDS_BEFORE_BACKOFF 次時改排退避，不管損毀是在這一步的哪裡讀到的。
        // catch
        if let Err(error) = attempt(|| self.recover_database_if_needed(st)) {
            self.report_unexpected("重建快取資料庫", &error);
        }

        self.note_pause_ended();
        self.flush_toasts(st);
        self.check_cli_refresh(st)?;
        self.publish_snapshot(st);
        Ok((sent, self.next_wake_delay(st)))
    }

    /// 一步的前半段（C# `StepAsync` 的第一個 `try`）；回傳送出的請求數。
    async fn step_body(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        let rebuilt = self.recover_database_if_needed(st)?;

        // 步驟開頭改名重建後，寫回或重讀時新的資料庫又讀到損毀：這一步不送請求，交給這一步結尾再改名重建一次；
        // 連續重建已達 REBUILDS_BEFORE_BACKOFF 次時，結尾那一次改排退避，等到重試的時間才再改名重建（spec §15）。
        if rebuilt && self.shared.database_corrupt.load(Ordering::Acquire) {
            return Ok(0);
        }
        if !self.ensure_initialized(st, cancel).await? {
            return Ok(0);
        }

        self.apply_user_effects(st);
        self.process_commands(st, cancel).await?;
        self.detect_sleep_gap(st)?;
        self.maintain_auth(st, cancel).await?;
        self.cleanup_if_due(st)?;
        self.evaluate_update_check(st);
        self.send_next(st, cancel).await
    }

    /// 第一次執行時：讀 DB、發布快取快照、取得 token。取得 token 之後的 E1 驗證由第一個步驟送出（經過節流器）。
    /// 讀 DB 失敗時不往外丟（spec §15）：損毀就改名重建後再讀，其他錯誤依退避稍後再試。
    /// 初始化已經完成時回 `true`。
    async fn ensure_initialized(&self, st: &mut StepState, cancel: &Cancel) -> Result<bool> {
        if st.initialized {
            return Ok(true);
        }

        if st.init_retry_at.is_some_and(|retry_at| self.time.elapsed_since(retry_at) < TimeSpan::ZERO) {
            return Ok(false);
        }

        if !self.try_load_database(st)? {
            // 和單一目標的錯誤一樣退避（spec §6.4），不會每一秒都重試一次、寫一筆 error.log。
            st.init_retry_delay = error_backoff(tuning::ENGINE_TICK, st.init_retry_delay, stretch_factor(None));
            st.init_retry_at = Some(self.future_timestamp(st.init_retry_delay));
            return Ok(false);
        }

        st.init_retry_at = None;
        st.init_retry_delay = TimeSpan::ZERO;
        self.publish_snapshot(st);

        match attempt_async(self.auth.initialize(cancel)).await {
            Err(error) if is_stopping(&error, cancel) => return Err(error),
            // 取 token 失敗時 AuthManager 已經是未登入；橫幅與角標照常顯示。
            Err(error) => self.report_unexpected("取得 token", &error),
            Ok(()) => {}
        }

        st.needs_verify = self.auth.token().is_some();
        st.last_auth_recheck_at = self.time.timestamp();
        st.initialized = true;
        Ok(true)
    }

    /// 讀 DB；讀到損毀就改名重建後再讀一次（spec §15）。
    fn try_load_database(&self, st: &mut StepState) -> Result<bool> {
        match attempt(|| self.load_from_database(st)) {
            Ok(()) => return Ok(true),
            Err(error) => self.report_unexpected("讀取快取資料庫", &error),
        }

        if !self.recover_database_if_needed(st)? {
            return Ok(false);
        }

        match attempt(|| self.load_from_database(st)) {
            Ok(()) => Ok(true),
            Err(error) => {
                self.report_unexpected("讀取快取資料庫", &error);
                Ok(false)
            }
        }
    }

    /// 有工作回報 cache.db 損毀時：舊檔改名保留或丟棄、重建空白資料庫，換上 §10.2 的提示（spec §14.3、§15）。
    /// `database_initializer::ensure` 啟動時不做完整檢查，所以內容的損毀要到讀寫時才會發現（handoff Task 8）。
    /// 這一次真的重建了資料庫時回 `true`。
    ///
    /// 留檔規則：第一次損毀一定改名保留。持續損毀的重試，這份檔是這個程序自己重建的、之後沒設過靜音或強制納入（`database_may_hold_settings`）、
    /// 磁碟上至少已有 1 份編號備份、當下也讀不到 repo_overrides 的資料列時，先寫 error.log 再直接刪掉（連同附屬檔）；其他情況一律改名保留，
    /// 編號備份滿額時存到 latest 並覆寫（`database_initializer::set_aside`）。丟棄也算一次重建，下面的退避與連續次數都一樣。
    /// 暫停時不走別的路：重試不再留檔，照常重試就好，儲存層恢復後最晚 10 分鐘自動恢復，不必解除暫停或重開 App。
    /// 這個檔案其他地方說的「改名重建」都包含丟棄這條路。
    ///
    /// 改名重建失敗時（例如另一個程式開著 cache.db）損毀的旗標留著，和初始化一樣退避後再試（從 `ENGINE_TICK` 起倍增，上限 `REPO_ERROR_BACKOFF_MAX` × k）。
    /// 新的資料庫又讀到損毀（例如儲存層壞掉）也算進退避，不管是在寫回、重讀、寫狀態表還是步驟主體讀到的：連續改名重建未達 [`REBUILDS_BEFORE_BACKOFF`] 次時立即再重建，
    /// 達到之後這一次不重建、旗標留著，同樣退避，間隔接著倍增；到了重試的時間照常重建一次。
    /// 兩次重建相隔不到 [`tuning::REBUILD_STREAK_WINDOW`] 才算連續（比退避上限長，到上限之後的重試仍算連續；連續中改名失敗的重試也算，視窗從失敗那次起算）；超過時次數與間隔才重新起算，
    /// 所以儲存層恢復之後，還在視窗內又讀到損毀會直接退避。不用「新的資料庫正常」當歸零的條件：撐過一個步驟可能只是那一步沒有碰到壞掉的地方。
    /// 退避期間不重試、不喚醒迴圈，快照沿用上一份的內容（`publish_snapshot`），不會每一步都重試、都寫 error.log。
    fn recover_database_if_needed(&self, st: &mut StepState) -> Result<bool> {
        if !self.shared.database_corrupt.load(Ordering::Acquire) || self.recovery_waiting() {
            return Ok(false);
        }

        if !self.recovery_retry_scheduled()
            && st.rebuild_streak >= REBUILDS_BEFORE_BACKOFF
            && self.rebuilt_within_streak_window(st)
        {
            // 連續重建之後又讀到損毀（例如儲存層壞掉）：和改名重建失敗一樣退避，不會每一步或每個請求都重建一次。
            self.schedule_recovery_retry(st);
            return Ok(false);
        }

        self.shared.database_corrupt.store(false, Ordering::Release);
        let database_path = self.deps.paths.cache_db_path();
        let rebuilt = attempt(|| {
            if !st.database_may_hold_settings && database_initializer::is_discardable(&database_path)? {
                self.log_database_discard(&database_path)?;
                database_initializer::discard(&database_path)?;
            } else if let Some(backup_path) = database_initializer::set_aside(&database_path, self.time.as_ref())? {
                // 在 rebuild 之前記好：rebuild 失敗時這份已經留下了，之後的重試成功時橫幅要指向它。
                st.last_kept_backup_name = backup_path.file_name().map(|name| name.to_string_lossy().into_owned());
            }

            // 舊檔已離開這個路徑，之後這個路徑上的檔都是這個程序建的。在 rebuild 之前設：
            // rebuild 失敗時下一次重試不會把半成品再佔一個名額；set_aside 或 discard 失敗時走不到這裡，旗標不變（set_aside 最後才搬主檔，失敗時舊檔還在）。
            st.database_may_hold_settings = false;
            database_initializer::rebuild(&database_path)
        });
        if let Err(error) = rebuilt {
            // 連續中改名失敗（例如另一個程式開著 cache.db）：視窗從這次失敗起算，下一次重建成功時仍算連續，次數與間隔不會因為隔了失敗的重試而歸零。
            if self.rebuilt_within_streak_window(st) {
                st.last_rebuild_at = Some(self.time.timestamp());
            } else if !self.recovery_retry_scheduled() {
                // 不是在重試、上一次重建也已超過視窗：這是新的一段，不沿用上一段留下的間隔。
                st.recover_retry_delay = TimeSpan::ZERO;
            }

            // 先排好下一次重試再回報：回報時就知道正在退避，不會立刻喚醒迴圈。
            self.schedule_recovery_retry(st);
            self.shared.database_corrupt.store(true, Ordering::Release);
            self.report_unexpected("重建快取資料庫", &error);
            return Ok(false);
        }

        self.shared.recover_retry_at.store(NO_RECOVERY_RETRY, Ordering::Release);

        // 在 reset_after_database_recovery 之前記好：它失敗時，這一次重建也算進連續的次數。
        if self.rebuilt_within_streak_window(st) {
            st.rebuild_streak += 1;
        } else {
            st.rebuild_streak = 1;
            st.recover_retry_delay = TimeSpan::ZERO;
        }

        st.last_rebuild_at = Some(self.time.timestamp());
        self.shared.database_rebuild_count.fetch_add(1, Ordering::AcqRel);

        // 丟棄時仍然指向這個程序最後留下的那份（檔案還在，文字是真的）；一份都沒留過只有主檔已經不在的情況。每次重建都換一則新的。
        let kept_backup_name = st.last_kept_backup_name.clone();
        self.set_notice(NoticeKind::Database, move |language| {
            localization::database_rebuilt(kept_backup_name.as_deref(), language)
        });
        if st.initialized {
            self.reset_after_database_recovery(st)?;
        }

        Ok(true)
    }

    /// 改名重建的下一次重試：間隔從 `ENGINE_TICK` 起倍增，上限 `REPO_ERROR_BACKOFF_MAX`。
    fn schedule_recovery_retry(&self, st: &mut StepState) {
        st.recover_retry_delay = error_backoff(tuning::ENGINE_TICK, st.recover_retry_delay, stretch_factor(None));
        self.shared.recover_retry_at.store(self.future_timestamp(st.recover_retry_delay), Ordering::Release);
    }

    /// 刪掉資料庫之前留下紀錄，事後查得到這份檔不是不見，是程式刪的。同一種情況重試幾次就寫幾筆（`ErrorLog` 只有橫幅去重）。
    fn log_database_discard(&self, database_path: &Path) -> Result<()> {
        let size_bytes =
            std::fs::metadata(database_path).ok().filter(|file| file.is_file()).map_or(0, |file| file.len());
        let message =
            engine_text::database_discarded_log(size_bytes, database_initializer::count_backups(database_path)?);
        self.deps.error_log.write_message(DATABASE_DISCARDED_CONTEXT, &message);
        Ok(())
    }

    /// 改名重建失敗或重建後仍損毀之後還在退避中：cache.db 仍是損毀的，還沒到下一次重試的時間。
    pub(super) fn recovery_waiting(&self) -> bool {
        let retry_at = self.shared.recover_retry_at.load(Ordering::Acquire);
        retry_at != NO_RECOVERY_RETRY && self.time.elapsed_since(retry_at) < TimeSpan::ZERO
    }

    /// 上一次改名重建（連續中改名失敗的重試也算）還在 [`tuning::REBUILD_STREAK_WINDOW`] 內：這次的損毀算連續。
    fn rebuilt_within_streak_window(&self, st: &StepState) -> bool {
        st.last_rebuild_at.is_some_and(|last| self.time.elapsed_since(last) < tuning::REBUILD_STREAK_WINDOW)
    }

    /// 套用使用者操作交給步驟的改變。每一個各自攔錯：其中一個失敗時其他照樣套用，
    /// 寫入的「發布時釋放」不會因為排在後面而一直留著（第二階段 spec §5.3）。
    fn apply_user_effects(&self, st: &mut StepState) {
        loop {
            // 取出一個就放掉佇列的鎖再執行：執行途中會再排進新的。
            let next = self.shared.user_effects.lock().pop_front();
            let Some(effect) = next else { break };
            if let Err(error) = attempt(|| effect(self, st)) {
                self.report_unexpected("套用使用者操作的結果", &error);
            }
        }
    }

    /// tick 間隔顯示剛從睡眠醒來：當成 Resume（spec §6.5）。
    fn detect_sleep_gap(&self, st: &mut StepState) -> Result<()> {
        if !self.shared.sleep_gap_detected.swap(false, Ordering::AcqRel) {
            return Ok(());
        }

        st.suspended = false;
        st.update_eval_requested = true;
        self.full_refresh(st)?;
        Ok(())
    }

    /// 每 `CLEANUP_INTERVAL` 清理一次舊 run（spec §14.3）；啟動後第一步就先清一次。
    fn cleanup_if_due(&self, st: &mut StepState) -> Result<()> {
        let now = self.time.timestamp();
        if st.last_cleanup_at.is_some_and(|last| self.time.elapsed_between(last, now) < tuning::CLEANUP_INTERVAL) {
            return Ok(());
        }

        st.last_cleanup_at = Some(now);
        let utc_now = self.time.utc_now();
        let protected_run_ids = self.protected_run_ids(st)?;
        self.cache.cleanup(utc_now, &protected_run_ids)?;
        st.data.clear();

        // 已經不在排程裡的目標（完成的 E6、做完的補抓）不再需要「上次送出／上次間隔」，長時間執行也不累積。
        let scheduled: HashSet<PollTarget> = st.scheduler.scheduled().into_iter().collect();
        st.last_sent.retain(|target, _| scheduled.contains(target));
        st.last_delay.retain(|target, _| scheduled.contains(target));
        st.error_backoff.retain(|target| scheduled.contains(target));
        st.unanswered.retain(|target| scheduled.contains(target));
        Ok(())
    }

    /// 迴圈最晚多久後要醒來：下一個可送的請求、節流器放行、提示合併視窗、未登入的重新檢查、清理、檢查新版本的每小時判斷、初始化重試、
    /// 資料庫重建重試、狀態表的心跳（或寫入失敗後的重試）、命令列刷新的上限（第二階段 spec §10.2、§10.5）。
    fn next_wake_delay(&self, st: &StepState) -> Option<TimeSpan> {
        let mut candidates: Vec<TimeSpan> = self.send_wait(st).into_iter().collect();
        if let Some(pending_since) = st.toast_pending_since
            && !st.locked
        {
            let remaining = self.remaining(pending_since, tuning::NOTIFICATION_MERGE_WINDOW);
            candidates.push(if remaining > TimeSpan::ZERO { remaining } else { tuning::ENGINE_TICK });
        }

        if self.auth.status() == AuthStatus::Unauthorized
            && !st.needs_verify
            && self.settings().auth_mode == AuthMode::GhCli
        {
            candidates.push(self.remaining(st.last_auth_recheck_at, tuning::AUTH_RECHECK_INTERVAL));
        }

        if let Some(cleanup) = st.last_cleanup_at {
            candidates.push(self.remaining(cleanup, tuning::CLEANUP_INTERVAL));
        }

        if self.update_check_enabled()
            && let Some(update_eval) = st.update_last_eval_at
        {
            candidates.push(self.remaining(update_eval, tuning::UPDATE_CHECK_LOCAL_INTERVAL));
        }

        candidates.extend(self.throttle.pause_remaining());

        if !st.initialized
            && let Some(retry_at) = st.init_retry_at
        {
            candidates.push(self.remaining(retry_at, TimeSpan::ZERO));
        }

        let recover_at = self.shared.recover_retry_at.load(Ordering::Acquire);
        if recover_at != NO_RECOVERY_RETRY {
            candidates.push(self.remaining(recover_at, TimeSpan::ZERO));
        }

        candidates.extend(self.status_wake_delay(st));
        candidates.extend(self.cli_refresh_wake_delay(st));

        // 最久等到下一次清理：間隔算到飽和（TimeSpan::MAX）時也不會讓迴圈出錯。
        candidates.into_iter().min().map(|earliest| earliest.min(tuning::CLEANUP_INTERVAL))
    }

    /// 下一個請求最快多久後可以送；目前不會送任何請求時回 `None`。
    fn send_wait(&self, st: &StepState) -> Option<TimeSpan> {
        if self.version_error() || st.suspended || !st.initialized {
            return None;
        }

        // 使用者操作正在等節流器：輪詢讓它先送（send_next 不會送），等它送出時的喚醒（wait_for_user_slot），不空轉。
        if self.shared.user_waiting.load(Ordering::Acquire) > 0 {
            return None;
        }

        let due = if self.offline.is_offline() {
            st.scheduler.time_until_due(&OFFLINE_PROBE_TARGET)?
        } else if st.needs_verify {
            st.verify_at.map_or(TimeSpan::ZERO, |at| self.remaining(at, TimeSpan::ZERO))
        } else if self.auth.status() != AuthStatus::Ok {
            return None;
        } else if st.startup_rate_limit_pending || st.recheck_pending || self.update_check_ready(st) {
            TimeSpan::ZERO
        } else {
            st.scheduler.time_until_next_due()?
        };

        Some(self.throttle.time_until_allowed().map_or(due, |allowed| allowed.max(due)))
    }

    // ── 事件 ──────────────────────────────────────────────────────

    /// 發布一份快照。建立失敗時不發布。
    ///
    /// 「發布時釋放」的送出中（第二階段 spec §5.3 第 2 點）只在 `build_snapshot` 組出並發布的那一次移除：
    /// 那份快照已經套用過寫入的結果（當成不在送出中組出，見 `action_context_for`），而且先換上它的查表才移除，
    /// 使用者操作不會看到「舊的查表、又不在送出中」。沿用上一份內容的快照（`carry_over`、`memory_snapshot`）與建立失敗時不移除，
    /// 留到下一次成功的 `build_snapshot`。
    pub(super) fn publish_snapshot(&self, st: &mut StepState) {
        let (mut snapshot, run_states, built) = if self.recovery_retry_scheduled() {
            // 改名重建失敗或重建後仍損毀、還在等重試：不讀 DB（讀了只會再遇到損毀、再寫 error.log），
            // 沿用上一份快照的內容、換上目前的橫幅與連線狀態，畫面才看得到提示（spec §15）。
            // 還沒有任何一份快照（例如啟動時第一份快照就讀到損毀）時，只用記憶體組一份。
            // run 狀態查表跟著快照的 actions：沿用時沿用，只用記憶體組時清空。
            match self.latest_snapshot() {
                Some(last) => {
                    let run_states = Arc::clone(&self.shared.lookups.lock().run_states);
                    (self.carry_over(st, &last), run_states, false)
                }
                None => (self.memory_snapshot(st), Arc::default(), false),
            }
        } else {
            match attempt(|| self.build_snapshot(st)) {
                Ok(BuiltSnapshot { snapshot, run_states }) => (snapshot, Arc::new(run_states), true),
                Err(error) => {
                    self.report_unexpected("建立快照", &error);
                    return;
                }
            }
        };

        // 只有真的發布出去的快照才加 1（建立失敗的不算），carry_over 沿用上一份的值也在這裡換掉。
        snapshot.sequence = self.shared.snapshot_sequence.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut lookups = self.shared.lookups.lock();
            lookups.run_states = run_states;
            lookups.actions = Arc::clone(&snapshot.actions);
        }
        if built {
            self.release_published_writes(st);
        }

        let snapshot = Arc::new(snapshot);
        *self.shared.last_snapshot.lock() = Some(Arc::clone(&snapshot));
        self.shared.banners.lock().publish_window += 1;
        self.raise(&self.shared.snapshot_handlers, &snapshot, "SnapshotPublished 事件處理");

        // 給命令列讀的狀態表（第二階段 spec §10.2）；沿用上一份內容的那段（等重建重試）不寫，write_status 自己判斷。
        self.update_status_table(st, &snapshot);
    }

    fn flush_toasts(&self, st: &mut StepState) {
        if !self.update_check_enabled() {
            self.cancel_update_check(st);
        }

        let settings = self.settings();
        let flushed = attempt(|| {
            Ok(st.toasts.try_flush_in(
                TimeSpan::from_secs(settings.failure_toast_seconds.into()),
                TimeSpan::from_secs(settings.success_toast_seconds.into()),
                settings.language,
            ))
        });
        let content = match flushed {
            Ok(content) => content,
            Err(error) => {
                self.report_unexpected("組合提示", &error);
                return;
            }
        };

        if let Some(content) = content {
            st.toast_pending_since = None;
            self.raise(&self.shared.toast_handlers, &content, "ToastReady 事件處理");
            self.on_update_notice_flushed(st);
        } else if !st.locked
            && st
                .toast_pending_since
                .is_some_and(|since| self.time.elapsed_since(since) >= tuning::NOTIFICATION_MERGE_WINDOW)
        {
            // 合併視窗已過卻沒有內容：只是重複加入已顯示的通知，不必再醒來。
            st.toast_pending_since = None;
        }
    }

    /// 結束時還在佇列裡、使用者已經做的選擇（靜音、強制納入、完成時通知我）直接寫進 DB，不因為迴圈來不及處理而遺失；
    /// 其他指令只影響這次執行，丟掉沒關係。迴圈與使用者操作都已經停下。
    /// 「完成時通知我」照平常的規則（`can_watch`）判斷，已經完成的 run 不寫，免得留下永遠清不掉的標記。
    fn persist_pending_choices(&self, st: &mut StepState) {
        loop {
            let next = self.shared.commands.lock().pop_front();
            let Some(command) = next else { break };
            if let Err(error) = attempt(|| self.persist_choice(st, &command)) {
                self.deps.error_log.write(&format!("結束前寫入指令 {}", command.name()), &error);
            }
        }
    }

    fn persist_choice(&self, st: &mut StepState, command: &EngineCommand) -> Result<()> {
        match *command {
            EngineCommand::SetOverride { repo_id, value } => self.cache.set_override(repo_id, value),
            EngineCommand::SetWatched { run_id, watched } if !watched || self.can_watch(st, run_id)? => {
                self.cache.set_watched(run_id, watched)
            }
            _ => Ok(()),
        }
    }
}

/// 編譯期檢查：每個步驟的 future 都要能跨執行緒搬移（`tokio::spawn` 的要求）。呼叫端還是骨架時，公開方法的檢查走不到這些方法；
/// 新填好的 async 方法先加在這裡，錯誤訊息才會指到真正有問題的那一個。全部填完之後移除，由 tests/engine/harness.rs 檢查。
fn async_methods_are_send(engine: &MonitorEngine, st: &mut StepState, repo: &Arc<RepoInfo>, cancel: &Cancel) {
    fn check(_: impl Send) {}
    check(engine.ensure_initialized(st, cancel));
    check(engine.on_unauthorized(None, cancel));
    check(engine.refuse_token(None, cancel));
    check(engine.startup_rate_limit(st, cancel));
    check(engine.download_log(repo, 1, 1, cancel));
}
