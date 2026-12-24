//! 開關一個視窗的輸入法。
//!
//! PAT 輸入框有焦點時要關掉：輸入法會把打的字留在自己的組字視窗與學習紀錄裡。WPF 的 `PasswordBox` 自己會關；
//! winit 在 Windows 上收下「這是密碼」的提示但不做事。

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::Ime::{IACE_DEFAULT, ImmAssociateContextEx, ImmGetContext, ImmReleaseContext};

use crate::window_handle::WindowHandle;

/// `false` 時這個視窗打字不經過輸入法；`true` 換回系統預設的。在擁有視窗的執行緒上呼叫。
///
/// UI 套件在輸入框取得焦點時會自己打開，所以關掉要排在那之後。做不到時回 `false`（視窗已經關掉、系統沒有輸入法）。
pub fn set_enabled(window: WindowHandle, enabled: bool) -> bool {
    // 沒有旗標、內容是 null：把視窗和它的輸入法拆開。
    let flags = if enabled { IACE_DEFAULT } else { 0 };
    // SAFETY: 視窗不對時只會失敗；內容是 null 是規格允許的值。
    unsafe { ImmAssociateContextEx(window.hwnd(), std::ptr::null_mut(), flags) != 0 }
}

/// 這個視窗現在打字會不會經過輸入法。
pub fn is_enabled(window: WindowHandle) -> bool {
    has_context(window.hwnd())
}

fn has_context(window: HWND) -> bool {
    // SAFETY: 視窗不對時回 null；拿到的要還回去。
    unsafe {
        let context = ImmGetContext(window);
        if context.is_null() {
            return false;
        }
        ImmReleaseContext(window, context);
        true
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_IMMENABLED, WS_OVERLAPPEDWINDOW};

    use super::*;
    use crate::test_desktop::{TestWindow, on_private_desktop};

    #[test]
    fn 關掉再打開() {
        on_private_desktop(|| {
            let window = TestWindow::new("iigy-test-input-method", WS_OVERLAPPEDWINDOW);
            // SAFETY: 沒有前提。
            if unsafe { GetSystemMetrics(SM_IMMENABLED) } == 0 || !is_enabled(window.0) {
                println!("這台電腦沒有輸入法，跳過");
                return;
            }
            for _ in 0..2 {
                assert!(set_enabled(window.0, false));
                assert!(!is_enabled(window.0));
            }
            // 執行緒的預設輸入法屬於原本的桌面，在測試桌面上連沒關過的視窗都換不回來（拒絕存取，2026-12-24 實測）。
            if !set_enabled(window.0, true) {
                println!("測試桌面不能換回預設的輸入法，「再打開」沒有測到");
                return;
            }
            assert!(is_enabled(window.0));
        });
    }
}
