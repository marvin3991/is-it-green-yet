//! Windows 的顯示語言（.NET 行程啟動時的 `CultureInfo.CurrentUICulture`），第一次執行時用它決定介面語言。

use std::ptr;

use windows_sys::Win32::Globalization::{GetUserDefaultLocaleName, GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
use windows_sys::Win32::System::SystemServices::LOCALE_NAME_MAX_LENGTH;

use crate::wide::until_nul;

/// 使用者偏好的第一個顯示語言，例如 `zh-TW`；問不到時用使用者的地區設定，都沒有時是 `None`。
/// 交給 `AppLanguage::from_display_culture`。
pub fn display_culture() -> Option<String> {
    preferred_ui_language().or_else(default_locale).filter(|name| !name.is_empty())
}

fn preferred_ui_language() -> Option<String> {
    let mut count = 0;
    let mut length = 0;
    // SAFETY: 緩衝區是 null、長度是 0 時只回報需要的長度。
    let sized = unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, ptr::null_mut(), &mut length) };
    if sized == 0 || length == 0 {
        return None;
    }
    let mut buffer = vec![0u16; length as usize];
    // SAFETY: `buffer` 有 `length` 個單位，就是傳進去的長度。
    let read = unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, buffer.as_mut_ptr(), &mut length) };
    // 內容是一串以 0 分隔的名稱，第一個是最優先的。
    (read != 0).then(|| until_nul(&buffer)).filter(|name| !name.is_empty())
}

fn default_locale() -> Option<String> {
    let mut buffer = [0u16; LOCALE_NAME_MAX_LENGTH as usize];
    // SAFETY: 傳進去的長度就是緩衝區的長度。
    let written = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), LOCALE_NAME_MAX_LENGTH.cast_signed()) };
    (written > 0).then(|| until_nul(&buffer))
}
