use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, GetDlgItem, GetWindowTextW, PostMessageW, WM_CLOSE};

use super::*;
use crate::hidden_window::UiPoster;
use crate::test_desktop::{hidden_window, on_private_desktop};
use crate::wide::until_nul;

/// 對話框的視窗類別。
const DIALOG_CLASS: &str = "#32770";

/// 訊息框裡文字的控制項編號。
const MESSAGE_CONTROL: i32 = 0xFFFF;

const TITLE: &str = "IsItGreenYet 測試";
const MESSAGE: &str = "第一行\n第二行：C:\\路徑 & 100%";

fn text_of(window: HWND) -> String {
    let mut buffer = [0u16; 128];
    // SAFETY: 指標與長度來自同一個緩衝區。
    unsafe { GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32) };
    until_nul(&buffer)
}

/// 在訊息框自己的訊息迴圈裡執行：找到它、檢查內容、關掉。還沒出現就再排一次。
fn close_when_shown(poster: &UiPoster) {
    let (class, title) = (wide(DIALOG_CLASS), wide(TITLE));
    // SAFETY: 字串以 0 結尾；只找這個桌面上的視窗。
    let dialog = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
    if dialog.is_null() {
        let again = poster.clone();
        poster.post(move || close_when_shown(&again));
        return;
    }
    // SAFETY: 剛找到的視窗，屬於這個執行緒。
    unsafe {
        let shown = text_of(GetDlgItem(dialog, MESSAGE_CONTROL));
        PostMessageW(dialog, WM_CLOSE, 0, 0);
        assert_eq!(shown, MESSAGE);
    }
}

/// 訊息框在看不到的桌面上，但 Windows 照樣會放錯誤的音效。
#[test]
#[ignore = "會發出系統的錯誤音效"]
fn 顯示標題與訊息並等使用者關掉() {
    on_private_desktop(|| {
        let window = hidden_window();
        let poster = window.poster();
        let first = poster.clone();
        poster.post(move || close_when_shown(&first));
        show_error(None, TITLE, MESSAGE);
    });
}
