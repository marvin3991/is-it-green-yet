//! 這次執行用的環境：資料夾、名稱、網路與「開瀏覽器」這類程式外的動作。
//!
//! 正式的由 [`Setup::for_this_user`] 給。測試與 `examples/demo.rs` 換成假的，其餘的程式一模一樣。

use std::path::Path;
use std::sync::Arc;

use iigy_core::Result;
use iigy_core::app_paths::{AppPaths, FOLDER_NAME};
use iigy_core::auth::{CredentialStore, ProcessRunner};
use iigy_core::http::HttpTransport;
use iigy_core::time::TimeProvider;
use iigy_core::tuning;
use iigy_core::uri::Uri;
use iigy_presenter::app_host::StartupEntry;
use iigy_presenter::app_startup::APP_TITLE;
use iigy_win::startup_manager::{RUN_KEY_PATH, VALUE_NAME};
use iigy_win::{
    InstanceNames, StartupManager, SystemClock, WinHttpTransport, WindowsCredentialStore, WindowsProcessRunner,
    display_language, folders, message_box, shell, window_control,
};

/// 並排試用的版本（`preview` 功能）接在每個名稱後面：資料夾、認證、單一實例、開機啟動都和已安裝的正式版分開。
const PREVIEW_SUFFIX: &str = "-preview";

pub struct Setup {
    pub paths: AppPaths,
    pub names: InstanceNames,
    /// 主視窗的標題（標題列、工作列、Alt+Tab）。
    pub title: String,
    pub credentials: Arc<dyn CredentialStore>,
    pub credential_target: String,
    pub startup_entry: Arc<dyn StartupEntry>,
    pub processes: Arc<dyn ProcessRunner>,
    /// 啟動途中才建立：建立不起來時是啟動失敗，要走同一個錯誤對話框。
    pub transport: Box<dyn Fn() -> Result<Arc<dyn HttpTransport>>>,
    pub time: Arc<dyn TimeProvider>,
    /// 命令列參數，不含程式自己。
    pub arguments: Vec<String>,
    /// Windows 的顯示語言。
    pub display_culture: Option<String>,
    /// 完整的版本（版本號加 commit）。
    pub app_version: String,
    pub outside: Outside,
}

/// 用系統預設的程式開啟。
pub type Open<T> = Box<dyn Fn(&T) -> Result<()>>;
/// 標題與內容；等使用者關掉才返回。
pub type ShowMessage = Box<dyn Fn(&str, &str)>;

/// 會離開這個程式的動作。
pub struct Outside {
    pub open_url: Open<Uri>,
    pub open_folder: Open<Path>,
    /// 系統訊息框：標題與內容；關掉才返回。
    pub show_message: ShowMessage,
    /// 錯誤對話框出現時的音效。
    pub play_error_sound: Box<dyn Fn()>,
}

impl Setup {
    /// 正式執行的環境。開了 `preview` 功能時每個名稱都加上 [`PREVIEW_SUFFIX`]。
    pub fn for_this_user() -> Result<Self> {
        let suffix = if cfg!(feature = "preview") { PREVIEW_SUFFIX } else { "" };
        Ok(Self {
            paths: folders::app_paths_in(&format!("{FOLDER_NAME}{suffix}"))?,
            names: InstanceNames::with_suffix(suffix),
            title: if suffix.is_empty() { APP_TITLE.to_owned() } else { format!("{APP_TITLE} (preview)") },
            credentials: Arc::new(WindowsCredentialStore),
            credential_target: format!("{}{suffix}", tuning::CREDENTIAL_TARGET),
            startup_entry: Arc::new(RunAtLogon(StartupManager::new(RUN_KEY_PATH, format!("{VALUE_NAME}{suffix}")))),
            processes: Arc::new(WindowsProcessRunner::new()),
            transport: Box::new(|| Ok(Arc::new(WinHttpTransport::new()?))),
            time: Arc::new(SystemClock),
            arguments: std::env::args_os().skip(1).map(|argument| argument.to_string_lossy().into_owned()).collect(),
            display_culture: display_language::display_culture(),
            app_version: iigy_version::INFORMATIONAL_VERSION.to_owned(),
            outside: Outside {
                open_url: Box::new(shell::open_url),
                open_folder: Box::new(shell::open_folder),
                show_message: Box::new(|title, message| message_box::show_error(None, title, message)),
                play_error_sound: Box::new(window_control::play_error_sound),
            },
        })
    }
}

/// `iigy-win` 不認識畫面邏輯的介面，在這裡接上。
struct RunAtLogon(StartupManager);

impl StartupEntry for RunAtLogon {
    fn is_enabled(&self) -> bool {
        self.0.is_enabled()
    }

    fn needs_rewrite(&self) -> bool {
        self.0.needs_rewrite()
    }

    fn set_enabled(&self, enabled: bool) -> Result<()> {
        self.0.set_enabled(enabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只比名稱：不建立資料夾，也不碰認證與登錄檔。
    #[test]
    fn 正式版的名稱和csharp版相同_試用版全部不同() {
        let setup = Setup::for_this_user().unwrap();
        let folder = setup.paths.root_directory().file_name().unwrap().to_string_lossy().into_owned();
        let names = [&folder, &setup.names.mutex, &setup.credential_target, &setup.title];
        let real = ["IsItGreenYet", r"Local\IsItGreenYet.SingleInstance", "IsItGreenYet:github.com", "IsItGreenYet"];
        if cfg!(feature = "preview") {
            assert!(names.iter().zip(real).all(|(name, real)| name.starts_with(real) && *name != real), "{names:?}");
        } else {
            assert_eq!(names, real);
        }
    }
}
