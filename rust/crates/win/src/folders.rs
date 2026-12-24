//! 正式執行時的資料夾（`AppPaths.Default`）。

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr;

use iigy_core::Result;
use iigy_core::app_paths::{AppPaths, FOLDER_NAME};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

use crate::os_error;

/// `%LOCALAPPDATA%`。問的是 Known Folder，不看環境變數（同 .NET 的 `Environment.GetFolderPath`）。
pub fn local_app_data() -> Result<PathBuf> {
    let mut path: *mut u16 = ptr::null_mut();
    // SAFETY: 兩個指標都指向這個函式裡的有效變數；權杖是 null 表示目前的使用者。
    let result = unsafe {
        SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT.cast_unsigned(), ptr::null_mut(), &raw mut path)
    };
    let folder = (result >= 0 && !path.is_null()).then(|| {
        // SAFETY: 成功時 `path` 是以 0 結尾的 UTF-16 字串，釋放之前不會變。
        let text = unsafe {
            let length = (0..).take_while(|index| *path.add(*index) != 0).count();
            std::slice::from_raw_parts(path, length)
        };
        PathBuf::from(OsString::from_wide(text))
    });
    // SAFETY: 不管成功與否都由呼叫端釋放（SHGetKnownFolderPath 的約定），可以是 null。
    unsafe { CoTaskMemFree(path.cast()) };
    folder.ok_or_else(|| os_error::from_code(result.cast_unsigned()))
}

/// 正式執行時的位置：`%LOCALAPPDATA%\IsItGreenYet`。
/// C# 版在問不到這個資料夾時會變成目前目錄底下的相對路徑；這裡回錯誤，不把資料寫到不知道的地方。
pub fn default_app_paths() -> Result<AppPaths> {
    app_paths_in(FOLDER_NAME)
}

/// 同 [`default_app_paths`]，換一個資料夾名稱（並排試用的版本）。
pub fn app_paths_in(folder_name: &str) -> Result<AppPaths> {
    Ok(AppPaths::new(local_app_data()?.join(folder_name)))
}
