//! 引擎整合測試的共用環境（EngineHarness.cs）：暫存資料夾裡的 cache.db、假 GitHub、假 token、可手動推進的時間。

use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use iigy_core::cancel::Cancel;
use iigy_core::data::{CacheRepository, clear_all_pools, database_initializer};
use iigy_core::engine::{
    EngineCommand, EngineDependencies, MonitorEngine, MonitorSnapshot, RepoStatusRow, UpdateCheckRecord,
};
use iigy_core::logging::{ApiLog, ErrorLog, SecretRedactor};
use iigy_core::models::AppSettings;
use iigy_core::notifications::ToastContent;
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::tuning;
use parking_lot::Mutex;
use rusqlite::Connection;

use crate::clock::{ManualClock, TAIPEI};
use crate::fake_data::{self, Item};
use crate::fake_github::{FakeGitHub, RepoWorld};
use crate::fake_tokens::FakeTokenProvider;
use crate::settle;
use crate::workspace::{FAKE_TOKEN, TempWorkspace};

pub const USER_AGENT: &str = "IsItGreenYet/0.0.0-test";

/// 傳給引擎的 App 版本（寫進狀態表用）。
pub const APP_VERSION: &str = "0.0.0-test";

pub const RUNS_PATH: &str = "/repos/octo-org/sample-app/actions/runs?per_page=30";
pub const WORKFLOWS_PATH: &str = "/repos/octo-org/sample-app/actions/workflows?per_page=100";
pub const PULLS_PATH: &str = "/repos/octo-org/sample-app/pulls?state=open&per_page=100";
pub const LIST_A_PATH: &str = "/user/repos?affiliation=owner,organization_member&per_page=100";
pub const PROBE_A_PATH: &str = "/user/repos?affiliation=owner,organization_member&sort=pushed&per_page=100";
pub const SEED_PATH: &str = "/repos/octo-org/sample-app/actions/workflows/161335/runs?branch=main&per_page=5";

/// 檢查新版本的端點；刻意寫字面值，不用 `tuning`：owner 與 repo 是需求。
pub const RELEASE_PATH: &str = "/repos/marvin3991/is-it-green-yet/releases/latest";

/// 超過 90 天沒有 push 的假 repo（第 6 條）。
pub const STALE_REPO_ID: i64 = 2007;
pub const STALE_REPO_NAME: &str = "octo-org/sample-old";

/// 防止 [`EngineHarness::drain`] 因為實作錯誤無限迴圈。
const MAX_DRAIN_STEPS: usize = 500;

/// 讀 log 失敗（例如防毒軟體暫時獨占開檔）時最多試幾次，與每次之間的等待。
const READ_LOG_ATTEMPTS: usize = 5;
const READ_LOG_RETRY_DELAY: Duration = Duration::from_millis(20);

/// 引擎建立時的時間（UTC），台北是 10:00。
pub fn start() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO)
}

/// 第二把假 token（重新取得 token 時換到的值）：由 [`FAKE_TOKEN`] 改幾個字元而來，格式相同。
pub fn other_fake_token() -> String {
    FAKE_TOKEN.replace('0', "1")
}

/// 引擎發布過的東西。
#[derive(Default)]
struct Recorded {
    snapshots: Mutex<Vec<Arc<MonitorSnapshot>>>,
    toasts: Mutex<Vec<ToastContent>>,
}

/// 預設的世界：帳號 alice（1001）、組織 repo octo-org/sample-app（2001，兩天前 push），一個 active 的 CI workflow。
///
/// 欄位的順序就是釋放的順序：引擎與資料庫要先放掉，暫存資料夾才刪得掉。
pub struct EngineHarness {
    engine: Mutex<Option<Arc<MonitorEngine>>>,
    pub clock: Arc<ManualClock>,
    pub cache: Arc<CacheRepository>,
    pub github: Arc<FakeGitHub>,
    pub tokens: Arc<FakeTokenProvider>,
    pub redactor: Arc<SecretRedactor>,
    pub api_log: Arc<ApiLog>,
    pub error_log: Arc<ErrorLog>,
    /// 預設的 repo（octo-org/sample-app）。
    pub main: Arc<RepoWorld>,
    settings: Arc<Mutex<AppSettings>>,
    app_version: Mutex<String>,
    recorded: Arc<Recorded>,
    pub workspace: TempWorkspace,
}

impl EngineHarness {
    /// 預設的世界，先排一個 [`FAKE_TOKEN`] 給引擎初始化用。
    pub fn new() -> Self {
        Self::create(|_| {})
    }

    /// `arrange`：建立引擎之前呼叫，設定假 GitHub 的內容、預先寫入 DB、排好更多 token。
    pub fn create(arrange: impl FnOnce(&Self)) -> Self {
        Self::create_without_token(|harness| {
            harness.tokens.returns(FAKE_TOKEN);
            arrange(harness);
        })
    }

    /// 同 [`Self::create`]，不先排 token。
    pub fn create_without_token(arrange: impl FnOnce(&Self)) -> Self {
        let clock = ManualClock::with_offset(start(), TAIPEI);
        let workspace = TempWorkspace::new();
        let paths = workspace.paths();
        let database_path = paths.cache_db_path();
        database_initializer::ensure(&database_path, clock.as_ref()).expect("cache.db");
        let github = FakeGitHub::new(clock.clone());
        let redactor = Arc::new(SecretRedactor::new());
        let two_days_ago = start() - TimeSpan::from_days(2);
        let harness = Self {
            engine: Mutex::default(),
            cache: Arc::new(CacheRepository::new(database_path, clock.clone())),
            main: github.add_repo(fake_data::repo(fake_data::REPO_ID, fake_data::REPO_NAME, Some(two_days_ago))),
            github,
            tokens: Arc::default(),
            api_log: Arc::new(ApiLog::new(paths.logs_directory(), redactor.clone(), clock.clone())),
            error_log: Arc::new(ErrorLog::new(paths.root_directory(), redactor.clone(), clock.clone())),
            redactor,
            // 檢查新版本預設關閉，其他測試的請求序列才不會多一個 GET；要測的測試自己打開。
            settings: Arc::new(Mutex::new(AppSettings { check_for_updates: false, ..AppSettings::default() })),
            app_version: Mutex::new(APP_VERSION.to_owned()),
            recorded: Arc::default(),
            clock,
            workspace,
        };
        arrange(&harness);
        harness.start_engine(start());
        harness
    }

    /// 目前的引擎；[`Self::restart`] 之後是新的那一個。
    pub fn engine(&self) -> Arc<MonitorEngine> {
        self.engine.lock().clone().expect("the engine is created after arrange")
    }

    /// 模擬程式重新啟動：同一個 cache.db，新的引擎，啟動時間是現在，先排好一個 token。
    pub async fn restart(&self) {
        self.engine().dispose().await;
        self.tokens.returns(FAKE_TOKEN);
        self.start_engine(self.clock.utc_now());
    }

    fn start_engine(&self, started_at_utc: DateTimeOffset) {
        let engine = MonitorEngine::new(EngineDependencies {
            time: self.clock.clone(),
            transport: self.github.clone(),
            paths: self.workspace.paths().clone(),
            cache: self.cache.clone(),
            settings: self.settings(),
            token_provider: self.tokens.clone(),
            api_log: self.api_log.clone(),
            error_log: self.error_log.clone(),
            redactor: self.redactor.clone(),
            user_agent: USER_AGENT.to_owned(),
            started_at_utc,
            app_version: self.app_version.lock().clone(),
        });

        let recorded = self.recorded.clone();
        engine.on_snapshot(move |snapshot| recorded.snapshots.lock().push(snapshot.clone()));
        let recorded = self.recorded.clone();
        engine.on_toast(move |toast| recorded.toasts.lock().push(toast.clone()));

        // 同 App：引擎交回的紀錄寫進設定，restart 之後的引擎讀得到。
        let settings = self.settings.clone();
        engine.on_update_check_recorded(move |record: &UpdateCheckRecord| record.apply_to(&mut settings.lock()));
        *self.engine.lock() = Some(engine);
    }

    // ── 設定 ──────────────────────────────────────────────────────

    /// 目前設定的一份複本。
    pub fn settings(&self) -> AppSettings {
        self.settings.lock().clone()
    }

    /// 改設定但不通知引擎：在 `arrange` 裡、或 [`Self::restart`] 之前用。
    pub fn change_settings(&self, change: impl FnOnce(&mut AppSettings)) {
        change(&mut self.settings.lock());
    }

    /// 同 App 按下儲存：改設定，再把整份交給引擎（`EngineCommand::SettingsChanged`）。
    pub fn save_settings(&self, change: impl FnOnce(&mut AppSettings)) {
        self.change_settings(change);
        self.engine().post(EngineCommand::SettingsChanged(Box::new(self.settings())));
    }

    /// 建立引擎時傳入的 App 版本；檢查新版本的測試在 `arrange` 裡換目前版本。
    pub fn set_app_version(&self, version: &str) {
        version.clone_into(&mut self.app_version.lock());
    }

    // ── 推進 ──────────────────────────────────────────────────────

    /// 跑一步，回傳送出的請求數。這一步本身失敗時測試失敗；要看錯誤的直接呼叫 `engine().run_once`。
    pub async fn step(&self) -> i32 {
        self.engine().run_once(&Cancel::none()).await.expect("engine step")
    }

    /// 一直推進到沒有到期的請求為止，回傳這段期間送出的請求總數。
    pub async fn drain(&self) -> i32 {
        let mut total = 0;
        for _ in 0..MAX_DRAIN_STEPS {
            let sent = self.step().await;
            if sent == 0 {
                return total;
            }
            total += sent;
        }
        panic!("引擎在測試上限內沒有停下來，可能有無限重排。");
    }

    /// 送出指令，再把到期的請求都送完。
    pub async fn post_and_drain(&self, command: EngineCommand) -> i32 {
        self.engine().post(command);
        self.drain().await
    }

    /// 推進時間後把到期的請求都送完。
    pub async fn advance(&self, delta: TimeSpan) -> i32 {
        self.advance_clock(delta).await;
        self.drain().await
    }

    /// 只推進時間，讓等著計時器的其他工作（使用者操作、背景迴圈）跑到不能再跑為止。
    /// C# 的計時器回呼在 `Advance` 裡同步執行；這裡要讓出執行緒，它們才輪得到。
    pub async fn advance_clock(&self, delta: TimeSpan) {
        self.clock.advance(delta);
        settle().await;
    }

    /// 每次推進 `step`（最後一步只推進剩下的），共推進 `total`，每一步都把到期的請求送完。
    pub async fn advance_in_steps(&self, total: TimeSpan, step: TimeSpan) -> i32 {
        let mut sent = 0;
        let mut elapsed = TimeSpan::ZERO;
        while elapsed < total {
            let delta = step.min(total - elapsed);
            sent += self.advance(delta).await;
            elapsed += delta;
        }
        sent
    }

    /// 一步一步送，直到 `condition` 成立（每一步最多送一個請求）；沒有請求可以送、或步數用完還不成立時測試失敗。
    pub async fn step_until(&self, condition: impl Fn(&Self) -> bool) {
        const MAX_STEPS: usize = 100;
        for _ in 0..MAX_STEPS {
            if condition(self) || self.step().await == 0 {
                break;
            }
        }
        assert!(condition(self));
    }

    /// 同一刻反覆全量刷新，直到節流器擋住為止（時間不前進，所有請求都在同一個 60 秒視窗內）。
    pub async fn fill_request_window(&self) {
        for _ in 0..tuning::MAX_REQUESTS_PER_MINUTE {
            if self.post_and_drain(EngineCommand::RefreshAll).await == 0 {
                return;
            }
        }
    }

    // ── 對 cache.db 動手腳 ────────────────────────────────────────

    /// 用另一條連線執行 SQL（模擬另一個程式，或準備測試要的內容）。
    pub fn execute(&self, sql: &str) {
        self.connect().execute_batch(sql).expect(sql);
    }

    /// 把某個資料表（或索引）的根頁蓋成垃圾：檔頭與其他資料表都還能讀，讀寫它時才回 SQLITE_CORRUPT。
    pub fn corrupt_table(&self, table: &str) {
        let (root_page, page_size) = {
            let connection = self.connect();
            // 先把 WAL 寫回主檔：之後蓋掉的頁面才是 SQLite 真正會讀的那一份。
            connection.query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |_| Ok(())).expect("checkpoint");
            let root_page: i64 = connection
                .query_row(
                    "SELECT rootpage FROM sqlite_master WHERE type IN ('table', 'index') AND name = ?1;",
                    [table],
                    |row| row.get(0),
                )
                .expect("table");
            let page_size: i64 = connection.query_row("PRAGMA page_size;", [], |row| row.get(0)).expect("page size");
            (root_page, page_size)
        };
        clear_all_pools();

        let mut file = OpenOptions::new().write(true).open(self.database_path()).expect("cache.db");
        file.seek(SeekFrom::Start(((root_page - 1) * page_size) as u64)).expect("seek");
        file.write_all(&vec![0xFF; page_size as usize]).expect("garbage");
    }

    pub fn database_path(&self) -> PathBuf {
        self.workspace.paths().cache_db_path()
    }

    fn connect(&self) -> Connection {
        Connection::open(self.database_path()).expect("cache.db")
    }

    // ── 看結果 ────────────────────────────────────────────────────

    /// 發布過的所有快照（含重新啟動之前的）。
    pub fn snapshots(&self) -> Vec<Arc<MonitorSnapshot>> {
        self.recorded.snapshots.lock().clone()
    }

    pub fn last(&self) -> Arc<MonitorSnapshot> {
        self.recorded.snapshots.lock().last().cloned().expect("a published snapshot")
    }

    pub fn toasts(&self) -> Vec<ToastContent> {
        self.recorded.toasts.lock().clone()
    }

    pub fn repo_row(&self, repo_id: i64) -> RepoStatusRow {
        let last = self.last();
        last.repos.iter().find(|row| row.repo.id == repo_id).cloned().unwrap_or_else(|| panic!("no repo {repo_id}"))
    }

    pub fn api_log_text(&self) -> String {
        read_log(&self.workspace.paths().logs_directory().join("api.log"))
    }

    pub fn error_log_text(&self) -> String {
        read_log(&self.workspace.paths().error_log_path())
    }
}

/// 幾個測試檔共用的情境（MonitorEngineReviewTests.cs 結尾的輔助方法）。
impl EngineHarness {
    /// 預設分支有成功；開啟中 PR 17 的失敗 run 只在 E4 第 1 頁之外（啟動之前就失敗），只有補抓看得到。
    pub fn arrange_open_pull_request_with_older_failure(&self) {
        let hour = TimeSpan::from_hours(1);
        self.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - hour));
        self.main.pulls.lock().push(fake_data::pull(17, "feature/login", fake_data::FEATURE_SHA));
        self.main.older_runs.lock().push(
            fake_data::run(9010, 43, "completed", Some("failure"), start() - TimeSpan::from_hours(2))
                .branch("feature/login")
                .sha(fake_data::FEATURE_SHA)
                .event("pull_request")
                .pull_requests(&[17]),
        );
    }

    /// 超過 90 天沒有 push、但 10 天前有排程 run 的 repo（Q7 要救回來的那種）。
    pub fn arrange_stale_repo_with_recent_run(&self) -> Arc<RepoWorld> {
        let pushed_at = start() - TimeSpan::from_days(120);
        let stale = self.github.add_repo(fake_data::repo(STALE_REPO_ID, STALE_REPO_NAME, Some(pushed_at)));
        stale.runs.lock().push(
            fake_data::run(9201, 3, "completed", Some("success"), start() - TimeSpan::from_days(10))
                .event("schedule")
                .in_repo(STALE_REPO_ID, STALE_REPO_NAME),
        );
        stale
    }
}

/// 功能分支上進行中的 run（不在追蹤範圍）：被擠出第 1 頁之後改用 E6 以 `QUIET_MAX` 追蹤。
pub fn stuck_feature_run() -> Item {
    fake_data::run(9100, 77, "in_progress", None, start() - TimeSpan::from_mins(1))
        .updated(start())
        .branch("feature/x")
        .sha(fake_data::FEATURE_SHA)
}

impl Default for EngineHarness {
    fn default() -> Self {
        Self::new()
    }
}

/// 還沒寫過任何一行時是空字串。
fn read_log(path: &Path) -> String {
    for _ in 1..READ_LOG_ATTEMPTS {
        match std::fs::read_to_string(path) {
            Ok(text) => return text.trim_start_matches('\u{feff}').to_owned(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return String::new(),
            Err(_) => thread::sleep(READ_LOG_RETRY_DELAY),
        }
    }
    panic!("{} cannot be read", path.display());
}
