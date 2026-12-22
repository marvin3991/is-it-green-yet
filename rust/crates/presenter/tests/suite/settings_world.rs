//! 設定頁與 repo 管理頁測試共用的假環境：記憶體裡的設定、登錄檔、認證管理員與帳號，記下每一次呼叫，可以逐次注入失敗。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::sync::Arc;

use iigy_core::auth::{AuthStatus, CredentialStore, TokenSource};
use iigy_core::engine::{EngineCommand, LoadingProgress, MonitorSnapshot, RepoStatusRow};
use iigy_core::localization::AppLanguage;
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::models::{AccountInfo, AppSettings, AuthMode, ConnectionIssue, OverallState, RefreshMode};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::StatusSummary;
use iigy_core::{CoreError, Result};
use iigy_presenter::engine_feed::EngineFeed;
use iigy_presenter::settings_view_model::SettingsDependencies;
use iigy_test_support::{ManualClock, TempWorkspace};
use parking_lot::Mutex;

/// 認證管理員 blob 的上限是 2,560 bytes，UTF-16 剛好 1,280 個字元。
pub const LONGEST_PAT: usize = 1280;

/// 比對檔與呼叫紀錄裡，太長的 PAT 只寫名稱。
const LONG_NAMES: [(&str, usize); 2] = [("<too long>", LONGEST_PAT + 1), ("<longest>", LONGEST_PAT)];

pub fn expand(pat: &str) -> String {
    LONG_NAMES.iter().fold(pat.to_owned(), |text, (name, length)| text.replace(name, &"x".repeat(*length)))
}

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

#[derive(Default)]
pub struct World {
    /// 依序發生的事：`startup on`、`save …`、`write …`、`delete`、`read`、`post …`。
    pub calls: Vec<String>,
    /// 交給引擎的背景錯誤回報（標題與種類）。
    pub reported: Vec<String>,
    pub settings: AppSettings,
    pub startup_enabled: bool,
    pub startup_legacy: bool,
    pub account: Option<String>,
    pub account_fault: String,
    pub stored: Option<String>,
    pub save_faults: Faults,
    pub startup_faults: Faults,
    pub credential_faults: Faults,
}

/// 可以複製，每一份都是同一個環境。
#[derive(Clone)]
pub struct SettingsWorld {
    state: Arc<Mutex<World>>,
    workspace: Arc<TempWorkspace>,
    pub feed: Arc<EngineFeed>,
    error_log: Arc<ErrorLog>,
}

impl SettingsWorld {
    pub fn new() -> Self {
        let state = Arc::new(Mutex::new(World::default()));
        let (posted, reported) = (state.clone(), state.clone());
        let feed = EngineFeed::new(
            move |command| posted.lock().calls.push(format!("post {}", command_text(&command))),
            move |context, error| reported.lock().reported.push(format!("{context}: {}", error.type_name())),
        );
        let workspace = Arc::new(TempWorkspace::new());
        let clock = ManualClock::new(DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO));
        let error_log = Arc::new(ErrorLog::new(workspace.root(), Arc::new(SecretRedactor::new()), clock));
        Self { state, workspace, feed, error_log }
    }

    /// 改或讀假環境的狀態。
    pub fn with<T>(&self, change: impl FnOnce(&mut World) -> T) -> T {
        change(&mut self.state.lock())
    }

    pub fn take_calls(&self) -> Vec<String> {
        self.with(|world| std::mem::take(&mut world.calls))
    }

    pub fn dependencies(&self) -> SettingsDependencies {
        let world = || self.clone();
        let (settings, set_settings, save_settings) = (world(), world(), world());
        let (is_startup_enabled, needs_rewrite, set_startup, read_account) = (world(), world(), world(), world());
        SettingsDependencies {
            settings: Box::new(move || settings.with(|world| world.settings.clone())),
            set_settings: Box::new(move |value| set_settings.with(|world| world.settings = value)),
            save_settings: Box::new(move || {
                save_settings
                    .attempt(|world| format!("save {}", settings_text(&world.settings)), |w| &mut w.save_faults)
            }),
            engine: self.feed.clone(),
            credentials: Arc::new(FakeCredentials(self.clone())),
            credential_target: TARGET.to_owned(),
            is_startup_enabled: Box::new(move || is_startup_enabled.with(|world| world.startup_enabled)),
            startup_needs_rewrite: Box::new(move || needs_rewrite.with(|world| world.startup_legacy)),
            set_startup_enabled: Box::new(move |enabled| {
                let name = if enabled { "startup on" } else { "startup off" };
                set_startup.attempt(|_| name.to_owned(), |world| &mut world.startup_faults)?;
                set_startup.with(|world| {
                    world.startup_enabled = enabled;
                    world.startup_legacy = false;
                });
                Ok(())
            }),
            read_account: Box::new(move || {
                let (account, name) = read_account.with(|world| (world.account.clone(), world.account_fault.clone()));
                if name.is_empty() {
                    Ok(account.map(|login| AccountInfo { user_id: 1, login }))
                } else {
                    Err(fault(&name))
                }
            }),
            error_log: self.error_log.clone(),
            display_version: "9.8.7".to_owned(),
        }
    }

    pub fn log_text(&self) -> String {
        let text = std::fs::read_to_string(self.workspace.file("error.log")).unwrap_or_default();
        // 檔案開頭有 BOM，同 C# 版。
        text.trim_start_matches('\u{FEFF}').to_owned()
    }

    /// error.log 每一筆的標題。
    pub fn log_contexts(&self) -> Vec<String> {
        let text = self.log_text();
        let entries = text.lines().filter(|line| line.starts_with('['));
        entries.map(|line| line.split_once("] ").expect("timestamp").1.to_owned()).collect()
    }

    /// 記下呼叫，再拿下一個注入的失敗。
    fn attempt(&self, name: impl FnOnce(&World) -> String, faults: fn(&mut World) -> &mut Faults) -> Result<()> {
        let next = self.with(|world| {
            let call = name(world);
            world.calls.push(call);
            faults(world).0.pop_front()
        });
        match next {
            Some(name) if !name.is_empty() => Err(fault(&name)),
            _ => Ok(()),
        }
    }
}

const TARGET: &str = "IsItGreenYet.Presenter.Tests";

struct FakeCredentials(SettingsWorld);

impl FakeCredentials {
    fn attempt(&self, target: &str, name: String) -> Result<()> {
        assert_eq!(target, TARGET);
        self.0.attempt(|_| name, |world| &mut world.credential_faults)
    }
}

impl CredentialStore for FakeCredentials {
    fn read(&self, target: &str) -> Result<Option<String>> {
        self.attempt(target, "read".to_owned())?;
        Ok(self.0.with(|world| world.stored.clone()))
    }

    fn write(&self, target: &str, secret: &str) -> Result<()> {
        self.attempt(target, format!("write {}", shorten(secret)))?;
        self.0.with(|world| world.stored = Some(secret.to_owned()));
        Ok(())
    }

    fn delete(&self, target: &str) -> Result<()> {
        self.attempt(target, "delete".to_owned())?;
        self.0.with(|world| world.stored = None);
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
