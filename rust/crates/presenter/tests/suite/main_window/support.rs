//! 假的 `AppHost`、手寫的快照，以及一個接好的主視窗。

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io;
use std::rc::Rc;
use std::sync::Arc;

use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::engine::{ActionBlock, EngineCommand, LoadingProgress, MonitorSnapshot, RunActions};
use iigy_core::filtering::RunRow;
use iigy_core::localization::AppLanguage;
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::models::{AppSettings, ConnectionIssue, OverallState, RefreshMode, RepoCategory, RepoInfo, RunInfo};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::{StatusSummary, map_run_in};
use iigy_core::{CoreError, Result};
use iigy_presenter::main_window::view::MainView;
use iigy_presenter::main_window::{MainWindow, MainWindowHost};
use iigy_presenter::run_row_view_model::RunRowView;
use iigy_presenter::window_placement::{MainWindowPlacement, PixelRect, Screens};
use iigy_test_support::{ManualClock, TempWorkspace};

pub fn now() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO)
}

pub struct FakeHost {
    pub settings: AppSettings,
    pub posted: RefCell<Vec<EngineCommand>>,
    /// 每次成功存檔的內容。
    pub saved: RefCell<Vec<AppSettings>>,
    pub fail_to_save: Cell<bool>,
    pub reported: RefCell<Vec<String>>,
    clock: Arc<ManualClock>,
    /// 第一次寫 error.log 時才建立資料夾：大部分的測試用不到，而這台機器建立檔案很慢。
    error_log: OnceCell<(ErrorLog, TempWorkspace)>,
}

impl FakeHost {
    pub fn new(clock: &Arc<ManualClock>) -> Self {
        Self {
            settings: AppSettings::default(),
            posted: RefCell::default(),
            saved: RefCell::default(),
            fail_to_save: Cell::new(false),
            reported: RefCell::default(),
            clock: clock.clone(),
            error_log: OnceCell::new(),
        }
    }

    /// error.log 目前的內容；還沒寫過是空字串。
    pub fn error_log_text(&self) -> String {
        let written = self.error_log.get().map(|(_, workspace)| workspace.file("error.log"));
        written.and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default()
    }

    /// 取出到目前為止送給引擎的指令。
    pub fn take_posted(&self) -> Vec<EngineCommand> {
        self.posted.take()
    }
}

impl MainWindowHost for FakeHost {
    fn settings(&self) -> &AppSettings {
        &self.settings
    }

    fn change_settings(&mut self, change: &mut dyn FnMut(&mut AppSettings)) {
        change(&mut self.settings);
    }

    fn save_settings(&self) -> Result<()> {
        if self.fail_to_save.get() {
            return Err(CoreError::Io(io::Error::other("disk full")));
        }
        self.saved.borrow_mut().push(self.settings.clone());
        Ok(())
    }

    fn post(&self, command: EngineCommand) {
        self.posted.borrow_mut().push(command);
    }

    fn error_log(&self) -> &ErrorLog {
        let create = || {
            let workspace = TempWorkspace::new();
            (ErrorLog::new(workspace.root(), Arc::new(SecretRedactor::new()), self.clock.clone()), workspace)
        };
        &self.error_log.get_or_init(create).0
    }

    fn report_background_error(&self, context: &str, error: &CoreError) {
        self.reported.borrow_mut().push(format!("{context}: {error}"));
    }
}

/// 主視窗加上它的假環境；一開始看得到。
pub struct World {
    pub clock: Arc<ManualClock>,
    pub host: FakeHost,
    pub main: MainWindow,
}

impl World {
    pub fn new() -> Self {
        Self::with_settings(|_| {})
    }

    pub fn with_settings(change: impl FnOnce(&mut AppSettings)) -> Self {
        let clock = ManualClock::new(now());
        let mut host = FakeHost::new(&clock);
        change(&mut host.settings);
        let screen = PixelRect { left: 0, top: 0, right: 1920, bottom: 1040 };
        let screens = Screens { primary: screen, all: vec![screen] };
        let (placement, _) = MainWindowPlacement::restore(&host.settings.window, &screens, 1.0);
        let main = MainWindow::new(&host.settings, None, placement, clock.clone());
        let mut world = Self { clock, host, main };
        world.main.set_visible(&mut world.host, true);
        world
    }

    /// 已經套用一份快照。
    pub fn showing(snapshot: MonitorSnapshot) -> Self {
        let mut world = Self::new();
        world.apply(snapshot);
        world
    }

    pub fn apply(&mut self, snapshot: MonitorSnapshot) {
        self.main.on_snapshot(&mut self.host, Arc::new(snapshot));
    }

    pub fn view(&self) -> MainView {
        self.main.view(&self.host.settings)
    }

    pub fn row(&self, run_id: i64) -> Rc<RunRowView> {
        self.main.view_model().row(run_id).expect("row").clone()
    }

    pub fn row_ids(&self) -> Vec<i64> {
        self.main.view_model().rows().map(|row| row.run_id).collect()
    }

    pub fn snackbar(&self) -> Option<String> {
        self.view().snackbar
    }

    /// 時間前進，到期的計時器照 App 的做法一個一個跑。
    pub fn advance(&mut self, delta: TimeSpan) {
        let mut left = delta;
        while let Some(next) = self.main.next_tick().map(|next| next.max(TimeSpan::ZERO)).filter(|next| *next <= left) {
            self.clock.advance(next);
            left = left - next;
            assert!(self.main.tick().is_empty(), "這個測試沒有預期的動作");
        }
        self.clock.advance(left);
    }
}

pub fn repo() -> RepoInfo {
    RepoInfo {
        id: 100,
        full_name: "octo-org/sample-app".into(),
        name: "sample-app".into(),
        owner_id: 10,
        owner_login: "octo-org".into(),
        owner_type: "Organization".into(),
        is_private: false,
        is_fork: false,
        is_archived: false,
        is_disabled: false,
        default_branch: "main".into(),
        html_url: "https://github.com/octo-org/sample-app".into(),
        pushed_at: None,
        category: RepoCategory::Organization,
    }
}

/// 一筆 5 分鐘前由 alice 推送 main 觸發的 run。
pub fn run(id: i64, status: &str, conclusion: Option<&str>) -> RunInfo {
    let started = now() - TimeSpan::from_mins(5);
    RunInfo {
        id,
        repo_id: 100,
        workflow_id: 1,
        workflow_name: Some("CI".into()),
        path: ".github/workflows/ci.yml".into(),
        run_number: 40 + i32::try_from(id).expect("small id"),
        run_attempt: 1,
        display_title: format!("Run {id}"),
        event: "push".into(),
        status: Some(status.into()),
        conclusion: conclusion.map(Into::into),
        head_branch: Some("main".into()),
        head_sha: "dcf27ad4e5f60718293a4b5c6d7e8f9012345678".into(),
        head_repo_id: 100,
        head_repo_full_name: None,
        head_repo_html_url: None,
        actor_id: Some(9),
        actor_login: Some("alice".into()),
        triggering_actor_login: Some("alice".into()),
        pull_request_numbers: Vec::new(),
        run_started_at: Some(started),
        created_at: started,
        updated_at: now(),
        html_url: format!("https://github.com/octo-org/sample-app/actions/runs/{id}"),
    }
}

pub fn row(run: RunInfo) -> RunRow {
    RunRow {
        state: map_run_in(&run, AppLanguage::TraditionalChinese),
        run: Arc::new(run),
        repo: Arc::new(repo()),
        workflow_name: "CI".into(),
        is_tracked_failure: false,
    }
}

pub fn succeeded(id: i64) -> RunRow {
    row(run(id, "completed", Some("success")))
}

pub fn failed(id: i64) -> RunRow {
    row(run(id, "completed", Some("failure")))
}

pub fn in_progress(id: i64) -> RunRow {
    row(run(id, "in_progress", None))
}

/// 已登入、載入完成，序號 1。
pub fn snapshot(rows: Vec<RunRow>) -> MonitorSnapshot {
    MonitorSnapshot {
        rows: Arc::new(rows),
        summary: StatusSummary {
            state: OverallState::NoData,
            pending_count: 0,
            failing_count: 0,
            stale_repo_count: 0,
            issues: ConnectionIssue::NONE,
        },
        last_updated_utc: Some(now()),
        rate_limit: None,
        repos: Arc::default(),
        banner: None,
        loading: LoadingProgress { completed: 1, total: 1 },
        auth: AuthStatus::Ok,
        token_source: TokenSource::None,
        tray_issue_line: None,
        offline: false,
        refresh_mode: RefreshMode::Auto,
        watched_run_ids: Arc::new(HashSet::new()),
        eta: Arc::new(HashMap::new()),
        completed_durations: Arc::new(HashMap::new()),
        pull_request_numbers: Arc::new(HashMap::new()),
        repo_list_fetched: true,
        actions: Arc::new(HashMap::new()),
        cancelling: Arc::new(HashMap::new()),
        writes_enabled: false,
        sequence: 1,
    }
}

/// 四個寫入動作都能用（強制取消沒有出現），除非 `change` 改掉。
pub fn actions(change: impl FnOnce(&mut RunActions)) -> RunActions {
    let mut actions = RunActions {
        repo_id: 100,
        run_attempt: 1,
        rerun_failed_jobs: ActionBlock::None,
        rerun_all: ActionBlock::None,
        cancel: ActionBlock::None,
        show_force_cancel: false,
        force_cancel: ActionBlock::ForceNotYet,
    };
    change(&mut actions);
    actions
}

/// 寫入功能開啟，每一列都能操作。
pub fn writable(rows: Vec<RunRow>) -> MonitorSnapshot {
    let all = rows.iter().map(|row| (row.run.id, actions(|_| {}))).collect();
    MonitorSnapshot { actions: Arc::new(all), writes_enabled: true, ..snapshot(rows) }
}
