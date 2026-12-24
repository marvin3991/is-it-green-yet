//! 單獨一個設定頁，接上真的畫面邏輯與假的環境；內容同參考圖的 `settings`。

use std::io;
use std::path::Path;
use std::sync::Arc;

use iigy_app::app_window::Placement;
use iigy_app::events::Events;
use iigy_app::ui;
use iigy_app::windows::Settings;
use iigy_core::auth::{AuthStatus, CredentialStore, TokenSource};
use iigy_core::engine::{EngineCommand, MonitorSnapshot};
use iigy_core::localization::{self, AppLanguage};
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::models::{AccountInfo, AppSettings, AuthMode, ConnectionIssue};
use iigy_core::{CoreError, Result};
use iigy_presenter::app_host::StartupEntry;
use iigy_presenter::settings_view_model::SettingsWindow;
use iigy_presenter::window_host::{SettingsHost, WindowHost};
use iigy_test_support::{ManualClock, TempWorkspace};

use super::{data, headless, stage};

/// 格式正確、內容沒有意義的 PAT；不送到任何地方。
pub const PAT: &str = "ghp_000000000000000000000000000000000000";

/// 假的登錄檔與認證管理員。
#[derive(Default)]
pub struct FakeSystem {
    pub starts_with_windows: bool,
    pub startup_fails: bool,
    pub credentials_fail: bool,
}

impl FakeSystem {
    fn use_credentials(&self) -> Result<()> {
        if self.credentials_fail { Err(access_denied()) } else { Ok(()) }
    }
}

pub fn access_denied() -> CoreError {
    CoreError::Os { code: 5, message: "存取被拒。".to_owned() }
}

/// 假的 `AppHost`：設定在記憶體裡。
pub struct FakeHost {
    pub settings: AppSettings,
    pub snapshot: MonitorSnapshot,
    pub login: Option<&'static str>,
    pub system: FakeSystem,
    /// settings.json 寫不進去。
    pub saving_fails: bool,
    error_log: ErrorLog,
    _workspace: TempWorkspace,
}

impl FakeHost {
    pub fn new(language: AppLanguage) -> Self {
        headless::install();
        localization::set_current(language);
        let workspace = TempWorkspace::new();
        let redactor = Arc::new(SecretRedactor::new());
        Self {
            settings: AppSettings { language, ..AppSettings::default() },
            snapshot: account(AuthStatus::Ok, TokenSource::GhStored, ConnectionIssue::NONE),
            login: Some("octocat"),
            system: FakeSystem::default(),
            saving_fails: false,
            error_log: ErrorLog::new(workspace.root(), redactor, ManualClock::new(data::now())),
            _workspace: workspace,
        }
    }

    pub fn with_pat(language: AppLanguage) -> Self {
        let mut host = Self::new(language);
        host.settings.auth_mode = AuthMode::Pat;
        host
    }

    /// 打開設定頁，畫成這個大小。
    pub fn open(&self, width: f32, height: f32) -> Settings {
        let events = Events::unattended();
        let mut settings =
            Settings::new(&events, Placement::CenterOfScreen, SettingsWindow::new(self)).expect("the settings window");
        settings.refresh();
        headless::show(settings.window.ui(), width, height);
        settings
    }
}

/// 只有登入狀態與角標的快照。
pub fn account(auth: AuthStatus, token_source: TokenSource, issues: ConnectionIssue) -> MonitorSnapshot {
    let mut snapshot = MonitorSnapshot { auth, token_source, ..data::empty() };
    snapshot.summary.issues = issues;
    snapshot
}

pub fn data(settings: &Settings) -> ui::SettingsData<'_> {
    slint::Global::get(settings.window.ui())
}

impl WindowHost for FakeHost {
    fn settings(&self) -> &AppSettings {
        &self.settings
    }

    fn change_settings(&mut self, change: &mut dyn FnMut(&mut AppSettings)) {
        change(&mut self.settings);
    }

    fn save_settings(&self) -> Result<()> {
        if !self.saving_fails {
            return Ok(());
        }
        let path = r"C:\Users\octocat\AppData\Local\IsItGreenYet\settings.json";
        let message =
            format!("The process cannot access the file '{path}' because it is being used by another process.");
        Err(CoreError::Io(io::Error::other(message)))
    }

    fn post(&self, _: EngineCommand) {}

    fn latest_snapshot(&self) -> Option<Arc<MonitorSnapshot>> {
        Some(Arc::new(self.snapshot.clone()))
    }

    fn error_log(&self) -> &ErrorLog {
        &self.error_log
    }

    fn report_background_error(&self, _: &str, _: &CoreError) {}
}

impl SettingsHost for FakeHost {
    fn read_account(&self) -> Result<Option<AccountInfo>> {
        Ok(self.login.map(|login| AccountInfo { user_id: 1, login: login.to_owned() }))
    }

    fn credentials(&self) -> &dyn CredentialStore {
        &self.system
    }

    fn credential_target(&self) -> &str {
        stage::CREDENTIAL_TARGET
    }

    fn startup_entry(&self) -> &dyn StartupEntry {
        &self.system
    }

    fn display_version(&self) -> &str {
        "0.4.1"
    }

    fn data_folder(&self) -> &Path {
        Path::new(r"C:\Users\octocat\AppData\Local\IsItGreenYet")
    }
}

impl StartupEntry for FakeSystem {
    fn is_enabled(&self) -> bool {
        self.starts_with_windows
    }

    fn needs_rewrite(&self) -> bool {
        false
    }

    fn set_enabled(&self, _: bool) -> Result<()> {
        if !self.startup_fails {
            return Ok(());
        }
        let message = localization::of(localization::current()).startup_auto_start_key_failed;
        Err(CoreError::InvalidOperation(message.to_owned()))
    }
}

impl CredentialStore for FakeSystem {
    fn read(&self, _: &str) -> Result<Option<String>> {
        self.use_credentials().map(|()| None)
    }

    fn write(&self, _: &str, _: &str) -> Result<()> {
        self.use_credentials()
    }

    fn delete(&self, _: &str) -> Result<()> {
        self.use_credentials()
    }
}
