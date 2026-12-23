//! 各視窗用到的 [`AppHost`]。
//!
//! 視窗自己不持有它：要用到設定、引擎與 error.log 的方法由呼叫端每次傳進來，App 用一個結構同時擁有 `AppHost` 與所有視窗就好，
//! 不必到處放 `Rc<RefCell<…>>`。測試換成假的，看得到送給引擎的指令，也注入得了每一種失敗。

use std::path::Path;
use std::sync::Arc;

use iigy_core::auth::CredentialStore;
use iigy_core::engine::{EngineCommand, MonitorSnapshot};
use iigy_core::logging::ErrorLog;
use iigy_core::models::{AccountInfo, AppSettings};
use iigy_core::{CoreError, Result};

use crate::app_host::{AppHost, StartupEntry};

/// 主視窗、repo 管理頁與提示都用到的部分。
pub trait WindowHost {
    fn settings(&self) -> &AppSettings;

    /// 改目前的設定（只在記憶體）。
    fn change_settings(&mut self, change: &mut dyn FnMut(&mut AppSettings));

    /// 把目前的設定寫進 settings.json；失敗回 `CoreError::Io`（C# 的 IOException、UnauthorizedAccessException）。
    fn save_settings(&self) -> Result<()>;

    fn post(&self, command: EngineCommand);

    /// 引擎最近發布的快照（可能還在送來 UI 執行緒的路上）；還沒有任何快照時是 `None`。
    fn latest_snapshot(&self) -> Option<Arc<MonitorSnapshot>>;

    fn error_log(&self) -> &ErrorLog;

    /// 套用快照等背景性質的失敗：寫 error.log，同一種錯誤 10 分鐘內只用橫幅提示一次（spec §15）。
    fn report_background_error(&self, context: &str, error: &CoreError);
}

/// 設定頁另外要的（spec §11.2）。「檢查連線」與「驗證 PAT」要在引擎的執行緒上跑，是設定頁回傳的動作，不在這裡。
pub trait SettingsHost: WindowHost {
    /// 最近一次 E1 驗證成功的帳號（cache.db 的 account）；沒有時是 `None`。
    fn read_account(&self) -> Result<Option<AccountInfo>>;

    fn credentials(&self) -> &dyn CredentialStore;

    /// PAT 在 [`Self::credentials`] 裡的目標名稱。
    fn credential_target(&self) -> &str;

    fn startup_entry(&self) -> &dyn StartupEntry;

    /// 版本號，不含 `+` 後面的 commit。
    fn display_version(&self) -> &str;

    /// 「資料」區塊顯示的資料夾（spec §11.2：`%LOCALAPPDATA%\IsItGreenYet`）。
    fn data_folder(&self) -> &Path;
}

impl WindowHost for AppHost {
    fn settings(&self) -> &AppSettings {
        self.settings()
    }

    fn change_settings(&mut self, change: &mut dyn FnMut(&mut AppSettings)) {
        self.change_settings(change);
    }

    fn save_settings(&self) -> Result<()> {
        self.save_settings()
    }

    fn post(&self, command: EngineCommand) {
        self.post(command);
    }

    fn latest_snapshot(&self) -> Option<Arc<MonitorSnapshot>> {
        self.latest_snapshot()
    }

    fn error_log(&self) -> &ErrorLog {
        self.error_log()
    }

    fn report_background_error(&self, context: &str, error: &CoreError) {
        self.report_background_error(context, error);
    }
}

impl SettingsHost for AppHost {
    fn read_account(&self) -> Result<Option<AccountInfo>> {
        self.read_account()
    }

    fn credentials(&self) -> &dyn CredentialStore {
        self.credentials()
    }

    fn credential_target(&self) -> &str {
        self.credential_target()
    }

    fn startup_entry(&self) -> &dyn StartupEntry {
        self.startup_entry()
    }

    fn display_version(&self) -> &str {
        self.display_version()
    }

    fn data_folder(&self) -> &Path {
        self.paths().root_directory()
    }
}
