//! 假的 [`WindowHost`]：記下送給引擎的指令、存檔的內容與回報的錯誤。設定頁用的在 `settings_world`。
//! `tests/shell_language.rs` 也用這個檔案。
#![allow(dead_code, reason = "兩個測試執行檔各用一部分")]

use std::cell::{Cell, OnceCell, RefCell};
use std::io;
use std::sync::Arc;

use iigy_core::engine::{EngineCommand, MonitorSnapshot};
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::models::AppSettings;
use iigy_core::{CoreError, Result};
use iigy_presenter::window_host::WindowHost;
use iigy_test_support::{ManualClock, TempWorkspace};

pub struct FakeHost {
    pub settings: AppSettings,
    /// 引擎最新的快照；`None` 是還沒有。
    pub latest_snapshot: Option<Arc<MonitorSnapshot>>,
    posted: RefCell<Vec<EngineCommand>>,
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
            latest_snapshot: None,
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

impl WindowHost for FakeHost {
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

    fn latest_snapshot(&self) -> Option<Arc<MonitorSnapshot>> {
        self.latest_snapshot.clone()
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
