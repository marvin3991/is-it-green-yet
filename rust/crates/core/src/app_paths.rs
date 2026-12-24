//! 資料存放的位置（AppPaths.cs）。測試傳入暫存資料夾就能完全隔離；正式的位置（Known Folder）由 `iigy-win` 決定。

use std::path::{Path, PathBuf};

use crate::localization::{self, AppLanguage};
use crate::{CoreError, Result};

/// `%LOCALAPPDATA%` 底下的資料夾名稱。
pub const FOLDER_NAME: &str = "IsItGreenYet";

#[derive(Clone, Debug)]
pub struct AppPaths {
    root: PathBuf,
}

impl AppPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root_directory(&self) -> &Path {
        &self.root
    }

    pub fn cache_db_path(&self) -> PathBuf {
        self.root.join("cache.db")
    }

    pub fn settings_path(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    pub fn logs_directory(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn error_log_path(&self) -> PathBuf {
        self.root.join("error.log")
    }

    /// 建立資料夾。無權限或路徑不可用時回傳訊息明確的錯誤（App 直接顯示給使用者），不靜默失敗。
    pub fn ensure_created(&self, language: AppLanguage) -> Result<()> {
        std::fs::create_dir_all(&self.root).and_then(|()| std::fs::create_dir_all(self.logs_directory())).map_err(
            |error| {
                let message = localization::format(
                    localization::of(language).startup_folder_failed,
                    &[&self.root.display().to_string(), &error.to_string()],
                );
                CoreError::Io(error).context(message)
            },
        )
    }
}
