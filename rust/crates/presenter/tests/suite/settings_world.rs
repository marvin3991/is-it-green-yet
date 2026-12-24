//! 設定頁與 repo 管理頁測試共用的假環境：記憶體裡的設定、登錄檔、認證管理員與帳號，記下每一次呼叫，可以逐次注入失敗。

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::Path;
use std::sync::Arc;

use iigy_core::auth::{AuthStatus, CredentialStore, TokenSource};
use iigy_core::engine::{EngineCommand, LoadingProgress, MonitorSnapshot, RepoStatusRow};
use iigy_core::localization::AppLanguage;
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::models::{AccountInfo, AppSettings, AuthMode, ConnectionIssue, OverallState, RefreshMode};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::StatusSummary;
use iigy_core::{CoreError, Result};
use iigy_presenter::app_host::StartupEntry;
use iigy_presenter::window_host::{SettingsHost, WindowHost};
use iigy_test_support::{ManualClock, TempWorkspace};
use parking_lot::Mutex;

/// 認證管理員 blob 的上限是 2,560 bytes，UTF-16 剛好 1,280 個字元。
pub const LONGEST_PAT: usize = 1280;

/// 比對檔與呼叫紀錄裡，太長的 PAT 只寫名稱。
pub const LONG_NAMES: [(&str, usize); 2] = [("<too long>", LONGEST_PAT + 1), ("<longest>", LONGEST_PAT)];

pub fn shorten(pat: &str) -> &str {
    LONG_NAMES.iter().find(|(_, length)| pat.len() == *length).map_or(pat, |(name, _)| name)
}

/// 注入的失敗；名稱與訊息同 `rust/tools/golden` 的 ScreenDump.Fault。
pub fn fault(name: &str) -> CoreError {
    match name {
        "io" => CoreError::Io(io::Error::other("磁碟已滿")),
        "invalid" => CoreError::InvalidOperation("登錄檔寫不進去".to_owned()),
        "os" => CoreError::Os { code: 1312, message: "指定的登入工作階段不存在。".to_owned() },
        "argument" => CoreError::Argument("太長：pat-one".to_owned()),
        "format" => CoreError::Data("{0} 格式錯誤".to_owned()),
        "cancelled" => CoreError::Cancelled,
        "disposed" => CoreError::Disposed,
        "panic" => panic!("測試注入的 panic"),
        other => panic!("unknown fault {other}"),
    }
}

/// 每一次呼叫依序拿一個；空字串或用完了就是成功。
#[derive(Default)]
pub struct Faults(VecDeque<String>);

impl Faults {
    pub fn set<T: AsRef<str>>(&mut self, faults: impl IntoIterator<Item = T>) {
        self.0 = faults.into_iter().map(|fault| fault.as_ref().to_owned()).collect();
    }
}

/// 設定以外的狀態。
#[derive(Default)]
pub struct Outside {
    /// 依序發生的事：`startup on`、`save …`、`write …`、`delete`、`read`、`post …`。
    pub calls: Vec<String>,
    /// 回報的背景錯誤（標題與種類）。
    pub reported: Vec<String>,
    pub startup_enabled: bool,
    pub startup_legacy: bool,
    pub account: Option<String>,
    pub account_fault: String,
    pub stored: Option<String>,
    pub save_faults: Faults,
    pub startup_faults: Faults,
    pub credential_faults: Faults,
}

/// 記下呼叫，再拿下一個注入的失敗。panic 在放開鎖之後才發生，之後還能繼續用。
fn attempt(outside: &Mutex<Outside>, call: String, faults: fn(&mut Outside) -> &mut Faults) -> Result<()> {
    let next = {
        let mut outside = outside.lock();
        outside.calls.push(call);
        faults(&mut outside).0.pop_front().filter(|name| !name.is_empty())
    };
    next.map_or(Ok(()), |name| Err(fault(&name)))
}

/// 假的 `AppHost`。
pub struct SettingsWorld {
    pub settings: AppSettings,
    pub latest_snapshot: Option<Arc<MonitorSnapshot>>,
    outside: Arc<Mutex<Outside>>,
    credentials: FakeCredentials,
    /// 第一次寫 error.log 時才建立資料夾：大部分的測試用不到，而這台機器建立檔案很慢。
    error_log: OnceCell<(ErrorLog, TempWorkspace)>,
}

impl SettingsWorld {
    pub fn new() -> Self {
        let outside: Arc<Mutex<Outside>> = Arc::default();
        Self {
            settings: AppSettings::default(),
            latest_snapshot: None,
            credentials: FakeCredentials(outside.clone()),
            outside,
            error_log: OnceCell::new(),
        }
    }

    /// 改或讀設定以外的狀態。
    pub fn with<T>(&self, change: impl FnOnce(&mut Outside) -> T) -> T {
        change(&mut self.outside.lock())
    }

    pub fn take_calls(&self) -> Vec<String> {
        self.with(|outside| std::mem::take(&mut outside.calls))
    }

    pub fn log_text(&self) -> String {
        let path = self.error_log.get().map(|(_, workspace)| workspace.file("error.log"));
        let text = path.and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
        // 檔案開頭有 BOM，同 C# 版。
        text.trim_start_matches("\u{FEFF}").to_owned()
    }

    /// error.log 每一筆的標題。
    pub fn log_contexts(&self) -> Vec<String> {
        let text = self.log_text();
        let entries = text.lines().filter(|line| line.starts_with("["));
        entries.map(|line| line.split_once("] ").expect("timestamp").1.to_owned()).collect()
    }
}

impl WindowHost for SettingsWorld {
    fn settings(&self) -> &AppSettings {
        &self.settings
    }

    fn change_settings(&mut self, change: &mut dyn FnMut(&mut AppSettings)) {
        change(&mut self.settings);
    }

    fn save_settings(&self) -> Result<()> {
        let call = format!("save {}", settings_text(&self.settings));
        attempt(&self.outside, call, |outside| &mut outside.save_faults)
    }

    fn post(&self, command: EngineCommand) {
        self.with(|outside| outside.calls.push(format!("post {}", command_text(&command))));
    }

    fn latest_snapshot(&self) -> Option<Arc<MonitorSnapshot>> {
        self.latest_snapshot.clone()
    }

    fn error_log(&self) -> &ErrorLog {
        let create = || {
            let workspace = TempWorkspace::new();
            let clock = ManualClock::new(DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO));
            (ErrorLog::new(workspace.root(), Arc::new(SecretRedactor::new()), clock), workspace)
        };
        &self.error_log.get_or_init(create).0
    }

    fn report_background_error(&self, context: &str, error: &CoreError) {
        self.with(|outside| outside.reported.push(format!("{context}: {}", error.type_name())));
    }
}

pub const FOLDER: &str = r"C:\Users\alice\AppData\Local\IsItGreenYet";
const TARGET: &str = "IsItGreenYet.Presenter.Tests";

impl SettingsHost for SettingsWorld {
    fn read_account(&self) -> Result<Option<AccountInfo>> {
        let (account, name) = self.with(|outside| (outside.account.clone(), outside.account_fault.clone()));
        if name.is_empty() { Ok(account.map(|login| AccountInfo { user_id: 1, login })) } else { Err(fault(&name)) }
    }

    fn credentials(&self) -> &dyn CredentialStore {
        &self.credentials
    }

    fn credential_target(&self) -> &str {
        TARGET
    }

    fn startup_entry(&self) -> &dyn StartupEntry {
        self
    }

    fn display_version(&self) -> &str {
        "9.8.7"
    }

    fn data_folder(&self) -> &Path {
        Path::new(FOLDER)
    }
}

impl StartupEntry for SettingsWorld {
    fn is_enabled(&self) -> bool {
        self.with(|outside| outside.startup_enabled)
    }

    fn needs_rewrite(&self) -> bool {
        self.with(|outside| outside.startup_legacy)
    }

    fn set_enabled(&self, enabled: bool) -> Result<()> {
        let call = if enabled { "startup on" } else { "startup off" };
        attempt(&self.outside, call.to_owned(), |outside| &mut outside.startup_faults)?;
        self.with(|outside| (outside.startup_enabled, outside.startup_legacy) = (enabled, false));
        Ok(())
    }
}

struct FakeCredentials(Arc<Mutex<Outside>>);

impl FakeCredentials {
    fn attempt(&self, target: &str, call: String) -> Result<()> {
        assert_eq!(target, TARGET);
        attempt(&self.0, call, |outside| &mut outside.credential_faults)
    }
}

impl CredentialStore for FakeCredentials {
    fn read(&self, target: &str) -> Result<Option<String>> {
        self.attempt(target, "read".to_owned())?;
        Ok(self.0.lock().stored.clone())
    }

    fn write(&self, target: &str, secret: &str) -> Result<()> {
        self.attempt(target, format!("write {}", shorten(secret)))?;
        self.0.lock().stored = Some(secret.to_owned());
        Ok(())
    }

    fn delete(&self, target: &str) -> Result<()> {
        self.attempt(target, "delete".to_owned())?;
        self.0.lock().stored = None;
        Ok(())
    }
}

pub fn command_text(command: &EngineCommand) -> String {
    match command {
        EngineCommand::SettingsChanged(settings) => format!("SettingsChanged {}", settings_text(settings)),
        EngineCommand::SetOverride { repo_id, value } => {
            format!("SetOverride {repo_id} muted={} forced={}", value.muted, value.force_included)
        }
        other => other.name().to_owned(),
    }
}

/// 設定頁改得到的 16 個欄位，加上它不能動到的更新模式；寫法同 `rust/tools/golden` 的 SettingsScreenGolden。
pub fn settings_text(settings: &AppSettings) -> String {
    let auth_mode = match settings.auth_mode {
        AuthMode::GhCli => "GhCli",
        AuthMode::Pat => "Pat",
    };
    let refresh_mode = match settings.refresh_mode {
        RefreshMode::Auto => "Auto",
        RefreshMode::Seconds30 => "Seconds30",
        RefreshMode::Minute1 => "Minute1",
        RefreshMode::Minutes5 => "Minutes5",
        RefreshMode::Paused => "Paused",
    };
    let flags: String = [
        settings.ignore_gh_token_env,
        settings.include_forks,
        settings.include_collaborator_repos,
        settings.notify_tracked_failure,
        settings.notify_my_run_success,
        settings.notify_watched_run_done,
        settings.allow_write_actions,
        settings.always_on_top,
        settings.run_at_startup,
        settings.minimize_to_tray,
        settings.check_for_updates,
    ]
    .iter()
    .map(|flag| if *flag { '1' } else { '0' })
    .collect();
    format!(
        "{auth_mode},{},{refresh_mode},{flags},{},{},{}",
        language_name(settings.language),
        settings.failure_toast_seconds,
        settings.success_toast_seconds,
        settings.log_tail_lines
    )
}

pub fn language_name(language: AppLanguage) -> &'static str {
    match language {
        AppLanguage::English => "English",
        AppLanguage::TraditionalChinese => "TraditionalChinese",
    }
}

/// 只有登入狀態與角標的快照。
pub fn auth_snapshot(auth: AuthStatus, token_source: TokenSource, issues: ConnectionIssue) -> Arc<MonitorSnapshot> {
    Arc::new(MonitorSnapshot { auth, token_source, summary: summary(issues), ..empty_snapshot() })
}

pub fn repo_snapshot(repos: Vec<RepoStatusRow>, repo_list_fetched: bool) -> Arc<MonitorSnapshot> {
    Arc::new(MonitorSnapshot { repos: Arc::new(repos), repo_list_fetched, ..empty_snapshot() })
}

fn summary(issues: ConnectionIssue) -> StatusSummary {
    StatusSummary { state: OverallState::NoData, pending_count: 0, failing_count: 0, stale_repo_count: 0, issues }
}

fn empty_snapshot() -> MonitorSnapshot {
    MonitorSnapshot {
        rows: Arc::default(),
        summary: summary(ConnectionIssue::NONE),
        last_updated_utc: None,
        rate_limit: None,
        repos: Arc::default(),
        banner: None,
        loading: LoadingProgress::default(),
        auth: AuthStatus::Unknown,
        token_source: TokenSource::None,
        tray_issue_line: None,
        offline: false,
        refresh_mode: RefreshMode::Auto,
        watched_run_ids: Arc::new(HashSet::new()),
        eta: Arc::new(HashMap::new()),
        completed_durations: Arc::new(HashMap::new()),
        pull_request_numbers: Arc::new(HashMap::new()),
        repo_list_fetched: false,
        actions: Arc::new(HashMap::new()),
        cancelling: Arc::new(HashMap::new()),
        writes_enabled: false,
        sequence: 0,
    }
}
