//! Win32 錯誤碼與它的說明，寫法同 .NET 的 `Win32Exception`：兩個版本給使用者看的文字與記錄才會一樣。

use std::ptr;

use iigy_core::CoreError;
use windows_sys::Win32::Foundation::{GetLastError, LocalFree};
use windows_sys::Win32::System::Diagnostics::Debug::{
    FORMAT_MESSAGE_ALLOCATE_BUFFER, FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS, FormatMessageW,
};

/// 結尾小於等於這個值的字元（空白、換行、控制字元）都去掉，同 .NET。
const LAST_TRIMMED: u16 = 32;

/// 這個錯誤碼在 Windows 顯示語言的說明；系統沒有這個錯誤碼時是 `Unknown error (0x…)`。
pub fn message(code: u32) -> String {
    let mut buffer: *mut u16 = ptr::null_mut();
    // SAFETY: 有 ALLOCATE_BUFFER 時，`lpBuffer` 要傳「指標的位址」，系統把配置好的緩衝區寫進去；IGNORE_INSERTS 表示不讀參數。
    let length = unsafe {
        FormatMessageW(
            FORMAT_MESSAGE_ALLOCATE_BUFFER | FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            ptr::null(),
            code,
            0,
            (&raw mut buffer).cast(),
            0,
            ptr::null(),
        )
    };
    if length == 0 || buffer.is_null() {
        return format!("Unknown error (0x{code:x})");
    }

    // SAFETY: 成功時 `buffer` 指向系統配置的 `length` 個 UTF-16 單位，釋放之前不會變。
    let text = unsafe { std::slice::from_raw_parts(buffer, length as usize) };
    let kept = text.iter().rposition(|unit| *unit > LAST_TRIMMED).map_or(0, |last| last + 1);
    let message = String::from_utf16_lossy(&text[..kept]);
    // SAFETY: ALLOCATE_BUFFER 的緩衝區由呼叫端用 LocalFree 釋放，之後不再使用。
    unsafe { LocalFree(buffer.cast()) };
    message
}

/// 指定的錯誤碼。
pub fn from_code(code: u32) -> CoreError {
    CoreError::Os { code: code.cast_signed(), message: message(code) }
}

/// 這個執行緒上一次 Win32 呼叫的錯誤碼；要緊接在失敗的呼叫之後讀。
pub(crate) fn last_code() -> u32 {
    // SAFETY: 只讀這個執行緒的錯誤碼，沒有前提。
    unsafe { GetLastError() }
}

/// 同 [`last_code`]，轉成錯誤。
pub(crate) fn last() -> CoreError {
    from_code(last_code())
}
