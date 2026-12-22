//! 系統訊息框：自己的對話框開不起來，或結束程式之後才通知時的最後手段（App.xaml.cs）。
//! 由 Windows 繪製，UI 套件失效時照樣顯示得出來。

use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

use crate::wide::wide;
use crate::window_handle::WindowHandle;

/// 顯示錯誤，使用者關掉才返回，期間這個執行緒的訊息照常處理。`owner` 是 `None` 時用這個執行緒目前的作用中視窗
/// （同 WPF 的 `MessageBox.Show`）；都沒有的話是獨立的視窗，會出現在工作列。
pub fn show_error(owner: Option<WindowHandle>, title: &str, message: &str) {
    let title = wide(title);
    let message = wide(message);
    // SAFETY: 沒有前提。
    let owner = owner.map_or_else(|| unsafe { GetActiveWindow() }, WindowHandle::hwnd);
    // 開不起來時沒有別的辦法可以通知了，不看結果。
    // SAFETY: 字串以 0 結尾；`owner` 是 null 表示沒有擁有者。
    unsafe { MessageBoxW(owner, message.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
}

#[cfg(test)]
mod tests;
