//! 一次命令列執行的環境，以及 §10.3 範例的狀態表內容。

use std::cell::{Cell, RefCell};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use iigy_cli::cli_app;
use iigy_cli::cli_environment::{CliEnvironment, RefreshSignal, SignalOpen};
use iigy_core::data::{CacheRepository, StatusSnapshotRow, clear_all_pools, database_initializer};
use iigy_core::status::{StatusConnection, StatusCounts, StatusPayload, StatusRun, status_json};
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::{CoreError, Result, embedded_notices, tuning};
use iigy_test_support::{ManualClock, TempWorkspace};
use iigy_win::AppProbe;
use rusqlite::Connection;
use serde_json::Value;

use crate::contract;

/// InformationalVersion 的格式：版本號接 `+` 與 40 字元的 commit（假的）。
pub const CLI_VERSION: &str = "0.2.0+fedcba9876543210fedcba9876543210fedcba98";
pub const APP_VERSION: &str = "0.2.0+0123456789abcdef0123456789abcdef01234567";

/// 錯誤訊息含中文：命令列不能把它印出來（stdout、stderr 都不行）。
pub const CHINESE_ERROR: &str = "測試用的錯誤：這段訊息不能出現在輸出裡";

pub const STATUS_ARGS: &[&str] = &["status", "--json"];
pub const REFRESH_ARGS: &[&str] = &["status", "--json", "--refresh"];

/// 狀態表裡刷新的序號：App 沒在刷新時 started 等於 done。
pub const IDLE_SEQ: i64 = 3;

pub const ONE_SECOND: TimeSpan = TimeSpan::from_secs(1);

fn utc(hour: u32, minute: u32, second: u32) -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 29), (hour, minute, second), TimeSpan::ZERO)
}

/// §10.3 範例的 generatedAt：命令列執行的時間。
pub fn now() -> DateTimeOffset {
    utc(2, 0, 5)
}

/// §10.3 範例的 snapshotAt、heartbeatAt：App 在 5 秒前寫的。
pub fn written_at() -> DateTimeOffset {
    utc(2, 0, 0)
}

pub fn last_updated_at() -> DateTimeOffset {
    utc(1, 59, 58)
}

/// §10.3 範例的 App 寫的部分，整體狀態是成功、資料是新的。
pub fn payload() -> StatusPayload {
    StatusPayload {
        app_version: APP_VERSION.to_owned(),
        snapshot_at: written_at(),
        overall: contract::STATE_SUCCESS.to_owned(),
        signed_in: Some(true),
        api_version_error: false,
        refresh_mode: "auto".to_owned(),
        counts: StatusCounts { failing: 0, in_progress: 0 },
        monitored_repos: 11,
        stale_repos: 0,
        connection: StatusConnection { offline: false, paused_until: None, server_errors: false },
        last_updated_at: Some(last_updated_at()),
        runs: vec![run()],
    }
}

/// 只換掉整體狀態。
pub fn payload_with(overall: &str) -> StatusPayload {
    StatusPayload { overall: overall.to_owned(), ..payload() }
}

pub fn run() -> StatusRun {
    StatusRun {
        repo: "octo-org/sample-app".to_owned(),
        workflow: "CI".to_owned(),
        run_id: 30_433_642,
        run_number: 123,
        attempt: 1,
        title: "Fix tests".to_owned(),
        branch: Some("main".to_owned()),
        event: "push".to_owned(),
        status: Some("completed".to_owned()),
        conclusion: Some("failure".to_owned()),
        state: "failure".to_owned(),
        cancelling: false,
        started_at: Some(utc(1, 50, 0)),
        url: "https://github.com/octo-org/sample-app/actions/runs/30433642".to_owned(),
    }
}

/// App 5 秒前寫的一列：沒有在刷新、沒有結束。
pub fn row(payload: &StatusPayload) -> StatusSnapshotRow {
    StatusSnapshotRow {
        written_at: written_at(),
        heartbeat_at: written_at(),
        stopped_at: None,
        app_version: APP_VERSION.to_owned(),
        status_json: status_json::serialize(payload),
        refresh_started_seq: IDLE_SEQ,
        refresh_done_seq: IDLE_SEQ,
        refresh_partial: false,
    }
}

/// 一次執行的結果。
#[derive(Debug)]
pub struct CliResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CliResult {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|error| panic!("{error}: {self:?}"))
    }
}

pub fn assert_ascii(text: &str) {
    assert!(text.is_ascii(), "{text}");
}

type AfterDelay = Box<dyn Fn(&Harness, usize)>;
type Probe = Box<dyn Fn() -> Result<AppProbe>>;

/// 開啟刷新事件的結果，不含事件本身。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Opened,
    Missing,
    AccessDenied,
}

/// 暫存資料夾的 cache.db、手動時鐘、假的 App 探測與刷新事件。
/// 等待立即完成並推進時鐘（牆鐘與單調時鐘一起），之後呼叫 `after_delay` 模擬 App 在這段時間寫狀態表。
pub struct Harness {
    pub workspace: TempWorkspace,
    pub time: Arc<ManualClock>,
    pub probe: Probe,
    pub signal: Signal,
    /// 參數是第幾次等待（從 1 開始）。
    pub after_delay: AfterDelay,
    pub read_notices: Box<dyn Fn() -> Result<String>>,
    /// 開啟原始 stdout 時的錯誤。
    pub raw_stdout_error: Option<fn() -> CoreError>,
    delays: Cell<usize>,
    events: Rc<RefCell<Vec<&'static str>>>,
    raw_stdout: SharedBuffer,
}

impl Harness {
    pub fn new() -> Self {
        Self {
            workspace: TempWorkspace::new(),
            time: ManualClock::new(now()),
            probe: Box::new(|| Ok(AppProbe::Running)),
            signal: Signal::Opened,
            after_delay: Box::new(|_, _| {}),
            read_notices: Box::new(|| Ok(embedded_notices::read_all())),
            raw_stdout_error: None,
            delays: Cell::new(0),
            events: Rc::default(),
            raw_stdout: SharedBuffer::default(),
        }
    }

    pub fn run(&self, args: &[&str]) -> CliResult {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let exit_code = cli_app::run(&args, &mut stdout, &mut stderr, self);
        let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
        CliResult { exit_code, stdout: text(stdout), stderr: text(stderr) }
    }

    pub fn database(&self) -> PathBuf {
        self.workspace.paths().cache_db_path()
    }

    pub fn delays(&self) -> usize {
        self.delays.get()
    }

    /// 依序記下 probe、open、set、dispose、delay。
    pub fn events(&self) -> Vec<&'static str> {
        self.events.borrow().clone()
    }

    /// `notices` 寫進原始 stdout 的位元組。
    pub fn raw_stdout(&self) -> Vec<u8> {
        self.raw_stdout.0.borrow().clone()
    }

    /// 寫一列狀態表（沒有 DB 時先建）。
    pub fn save_status(&self, payload: &StatusPayload) {
        self.save(&row(payload));
    }

    pub fn save(&self, row: &StatusSnapshotRow) {
        if !self.database().exists() {
            self.create_database();
        }
        CacheRepository::new(self.database(), self.time.clone()).save_status_snapshot(row).expect("status row");
    }

    pub fn create_database(&self) {
        database_initializer::ensure(&self.database(), self.time.as_ref()).expect("cache.db");
    }

    /// 第一階段的 cache.db：照目前的方式建好，再拿掉第二階段新增的三張表（PhaseOneDatabase.cs）。
    pub fn create_phase_one_database(&self) {
        self.create_database();
        self.execute("DROP TABLE pending_reruns; DROP TABLE repo_permissions; DROP TABLE status_snapshot;");
    }

    pub fn execute(&self, sql: &str) {
        Connection::open(self.database()).expect("cache.db").execute_batch(sql).expect(sql);
    }

    /// 模擬 App 照常執行、但這次刷新一直沒完成：started 前進了，done 不動，每 `STATUS_HEARTBEAT_INTERVAL` 整列重寫一次（心跳），
    /// 所以不會因為心跳太舊而提早結束。
    pub fn keep_beating_without_finishing(&mut self) {
        let last_beat = Cell::new(written_at());
        self.after_delay = Box::new(move |harness, _| {
            let now = harness.time.utc_now();
            if now - last_beat.get() >= tuning::STATUS_HEARTBEAT_INTERVAL {
                last_beat.set(now);
                harness.save(&StatusSnapshotRow {
                    written_at: now,
                    heartbeat_at: now,
                    refresh_started_seq: IDLE_SEQ + 1,
                    ..row(&payload())
                });
            }
        });
    }
}

impl CliEnvironment for Harness {
    fn time(&self) -> &dyn TimeProvider {
        self.time.as_ref()
    }

    fn database_path(&self) -> Result<PathBuf> {
        Ok(self.database())
    }

    fn cli_version(&self) -> &str {
        CLI_VERSION
    }

    fn probe_app(&self) -> Result<AppProbe> {
        self.events.borrow_mut().push("probe");
        (self.probe)()
    }

    fn open_refresh_signal(&self) -> Result<SignalOpen> {
        self.events.borrow_mut().push("open");
        Ok(match self.signal {
            Signal::Opened => SignalOpen::Opened(Box::new(FakeSignal(self.events.clone()))),
            Signal::Missing => SignalOpen::Missing,
            Signal::AccessDenied => SignalOpen::AccessDenied,
        })
    }

    fn delay(&self, delay: TimeSpan) -> Result<()> {
        self.events.borrow_mut().push("delay");
        self.delays.set(self.delays.get() + 1);
        self.time.advance(delay);
        (self.after_delay)(self, self.delays.get());
        Ok(())
    }

    fn read_notices(&self) -> Result<String> {
        (self.read_notices)()
    }

    fn open_raw_stdout(&self) -> Result<Box<dyn Write>> {
        match self.raw_stdout_error {
            Some(error) => Err(error()),
            None => Ok(Box::new(self.raw_stdout.clone())),
        }
    }
}

struct FakeSignal(Rc<RefCell<Vec<&'static str>>>);

impl RefreshSignal for FakeSignal {
    fn set(&self) -> Result<()> {
        self.0.borrow_mut().push("set");
        Ok(())
    }
}

impl Drop for FakeSignal {
    fn drop(&mut self) {
        self.0.borrow_mut().push("dispose");
    }
}

/// 命令列用完會丟掉，測試照樣讀得到內容。
#[derive(Clone, Default)]
struct SharedBuffer(Rc<RefCell<Vec<u8>>>);

impl Write for SharedBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 一直佔著 cache.db 的寫入鎖：WAL 模式下 locking_mode=EXCLUSIVE 的連線一旦寫入就獨占整個檔案，讀取會一直拿到 BUSY。
/// 丟掉就放開。
pub fn lock_exclusively(database: &Path) -> Connection {
    clear_all_pools();
    let connection = Connection::open(database).expect("cache.db");
    connection
        .execute_batch(
            "PRAGMA locking_mode = EXCLUSIVE; BEGIN IMMEDIATE; UPDATE status_snapshot SET written_at = written_at;",
        )
        .expect("exclusive lock");
    connection
}

/// 資料夾裡所有檔案（含子資料夾）的相對路徑，排好序。
pub fn files(root: &Path) -> Vec<String> {
    fn collect(root: &Path, folder: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).expect("folder") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                collect(root, &path, found);
            } else {
                found.push(path.strip_prefix(root).expect("inside").display().to_string());
            }
        }
    }

    let mut found = Vec::new();
    collect(root, root, &mut found);
    found.sort();
    found
}
