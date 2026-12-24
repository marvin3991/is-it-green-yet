//! 視窗的外框與前後順序：DwmFrame.cs、ToastWindow.xaml.cs 的延伸樣式、MainWindow.xaml.cs 的 `BringToFront`，
//! 以及 WPF 的 `ShowDialog` 對其他視窗做的事。
//!
//! 都在擁有視窗的執行緒（UI 執行緒）上呼叫。視窗已經關掉時每個函式都沒有作用，不會出錯。

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, S_OK};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT, DWMWCP_ROUND,
    DWMWCP_ROUNDSMALL, DwmSetWindowAttribute,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetActiveWindow, IsWindowEnabled, SetActiveWindow,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GWL_EXSTYLE, GWLP_HWNDPARENT, GetDesktopWindow, GetWindowLongPtrW, HWND_NOTOPMOST, HWND_TOPMOST,
    IsIconic, IsWindow, IsWindowVisible, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST,
};
use windows_sys::core::BOOL;

use crate::tray_image::Color;
use crate::window_handle::WindowHandle;

/// DWM 畫的圓角。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    /// 維持系統預設。
    Default,
    /// 圓角：選單、提示視窗、錯誤對話框。2026-10-26 在 Windows 11（build 26300、100% 縮放）從截圖像素反推約 8 px。
    Round,
    /// 小圓角：滑鼠停留提示。同上反推約 4 px。
    RoundSmall,
}

/// 讓 DWM 畫深色框架、Windows 11 的圓角（帶原生陰影）與框線色。圓角與框線色都設成功才回 `true`；
/// 不支援的 Windows（例如 Windows 10）回 `false`，畫面維持視窗自己畫的方角框線。
///
/// 視窗自己畫方角加 1 px 框線，框線色和這裡設給 DWM 的相同：Windows 11 上 DWM 把四角裁成圓角、沿圓角畫框線與陰影，
/// 方角框線和 DWM 的框線疊在同一圈像素上，看不出差別（2026-10-26 測試殼放大比對）。
/// 之後換了框線色（例如提示視窗換語氣）要再呼叫一次。`border` 是 `None` 時不設，用系統預設。
pub fn apply_frame(window: WindowHandle, corner: Corner, border: Option<Color>) -> bool {
    // 深色框架只影響標題列與系統畫的邊；舊版 Windows 不認得這個屬性時沒有影響，不算進結果。
    set_attribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
    let corner = match corner {
        Corner::Default => DWMWCP_DEFAULT,
        Corner::Round => DWMWCP_ROUND,
        Corner::RoundSmall => DWMWCP_ROUNDSMALL,
    };
    let rounded = set_attribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, corner.cast_unsigned());
    let coloured = border.is_none_or(|color| set_attribute(window, DWMWA_BORDER_COLOR, color_ref(color)));
    rounded && coloured
}

/// COLORREF：0x00BBGGRR。
fn color_ref(color: Color) -> COLORREF {
    u32::from_le_bytes([color.red, color.green, color.blue, 0])
}

/// 這裡用到的屬性值都是 32 位元整數。
fn set_attribute(window: WindowHandle, attribute: i32, value: u32) -> bool {
    // SAFETY: 指標指向有效的區域變數，大小就是它的大小。
    let result = unsafe {
        DwmSetWindowAttribute(
            window.hwnd(),
            attribute.cast_unsigned(),
            (&raw const value).cast(),
            size_of_val(&value) as u32,
        )
    };
    result == S_OK
}

/// 提示視窗：點它也不會把焦點從你正在用的程式搶走，也不出現在工作列與 Alt+Tab。顯示之前設。
pub fn set_no_activate_tool_window(window: WindowHandle) {
    // SAFETY: 視窗不對時只會失敗；延伸樣式是一般的旗標。
    unsafe {
        let style = GetWindowLongPtrW(window.hwnd(), GWL_EXSTYLE);
        SetWindowLongPtrW(window.hwnd(), GWL_EXSTYLE, style | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as isize);
    }
}

/// 顯示但不啟用（WPF 的 `ShowActivated = false`）。
pub fn show_without_activation(window: WindowHandle) {
    // SAFETY: 視窗不對時只會失敗。
    unsafe { ShowWindow(window.hwnd(), SW_SHOWNOACTIVATE) };
}

/// 置頂，或取消置頂。不啟用、不移動。
pub fn set_topmost(window: WindowHandle, topmost: bool) {
    let after = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
    // SAFETY: 視窗不對時只會失敗。
    unsafe { SetWindowPos(window.hwnd(), after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

/// 把視窗叫回前景，供重複啟動與系統匣使用（同 SAM）。隱藏的會顯示，縮到最小的會還原成縮小前的樣子（包括最大化）。
/// `always_on_top` 是使用者的「視窗置頂」設定，結束時照它設。
pub fn bring_to_front(window: WindowHandle, always_on_top: bool) {
    // SAFETY: 視窗不對時只會失敗。
    unsafe {
        let command = if IsIconic(window.hwnd()) == 0 { SW_SHOW } else { SW_RESTORE };
        ShowWindow(window.hwnd(), command);
    }
    // 置頂關閉時，單純啟用不一定能搶到前景，先短暫置頂再還原（同 SAM）。
    set_topmost(window, true);
    // SAFETY: 視窗不對時只會失敗。
    unsafe { SetForegroundWindow(window.hwnd()) };
    set_topmost(window, always_on_top);
}

/// 設定擁有者：對話框永遠在擁有者上面，跟著它縮小、關閉。`None` 是沒有擁有者。顯示之前設。
///
/// 擁有者被摧毀時 Windows 連帶摧毀這個視窗，所以不要用會被程式關掉的視窗當擁有者（App.xaml.cs 的 `ErrorDialogOwner`）。
pub fn set_owner(window: WindowHandle, owner: Option<WindowHandle>) {
    let parent = owner.map_or(0, WindowHandle::raw);
    // SAFETY: 視窗不對時只會失敗。
    unsafe { SetWindowLongPtrW(window.hwnd(), GWLP_HWNDPARENT, parent) };
    // 建立時就有擁有者的，Windows 自己會跟著置頂；之後才設的不會，會被置頂的擁有者蓋住。
    if owner.is_some_and(is_topmost) {
        set_topmost(window, true);
    }
}

fn is_topmost(window: WindowHandle) -> bool {
    // SAFETY: 只查詢；視窗不對時是 0。
    unsafe { GetWindowLongPtrW(window.hwnd(), GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0 }
}

/// 桌面本身的視窗，一直都在；給 UI 套件的介面用，所以是原始的值。
pub fn desktop_window() -> isize {
    // SAFETY: 沒有前提。
    unsafe { GetDesktopWindow() as isize }
}

/// 能不能用滑鼠與鍵盤操作。
pub fn set_enabled(window: WindowHandle, enabled: bool) {
    // SAFETY: 視窗不對時只會失敗。
    unsafe { EnableWindow(window.hwnd(), BOOL::from(enabled)) };
}

/// 對話框開著的期間（WPF 的 `ShowDialog`）：建立時停用這個執行緒目前看得到、可以操作的其他視窗，丟掉時恢復。
///
/// 一定要在對話框關掉（隱藏或摧毀）**之前**丟掉：擁有者還停用著的話，對話框一關，
/// Windows 就把前景交給別的程式的視窗。
pub struct ModalScope {
    dialog: WindowHandle,
    disabled: Vec<HWND>,
    previously_active: HWND,
}

impl ModalScope {
    pub fn begin(dialog: WindowHandle) -> Self {
        // SAFETY: 沒有前提。
        let previously_active = unsafe { GetActiveWindow() };
        let mut windows: Vec<HWND> = Vec::new();
        // SAFETY: 回呼只在這個呼叫期間執行，`windows` 一直有效。
        unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(collect_window), (&raw mut windows) as LPARAM) };
        windows.retain(|window| *window != dialog.hwnd());
        for window in &windows {
            // SAFETY: 剛列舉到的視窗，屬於這個執行緒。
            unsafe { EnableWindow(*window, 0) };
        }
        Self { dialog, disabled: windows, previously_active }
    }
}

impl Drop for ModalScope {
    fn drop(&mut self) {
        // SAFETY: 視窗在這段期間可能已經關掉，那樣只會失敗。
        unsafe {
            let dialog_was_active = GetActiveWindow() == self.dialog.hwnd();
            for window in &self.disabled {
                EnableWindow(*window, 1);
            }
            // 使用者已經切到別的視窗時不搶回來。
            if dialog_was_active && !self.previously_active.is_null() && IsWindow(self.previously_active) != 0 {
                SetActiveWindow(self.previously_active);
            }
        }
    }
}

/// 只收看得到而且可以操作的；本來就停用的，結束時不能把它打開。
unsafe extern "system" fn collect_window(window: HWND, windows: LPARAM) -> BOOL {
    // SAFETY: `ModalScope::begin` 傳進來的就是這個 `Vec` 的位址，這時沒有別人在用；視窗由系統列舉，有效。
    unsafe {
        if IsWindowVisible(window) != 0 && IsWindowEnabled(window) != 0 {
            (*(windows as *mut Vec<HWND>)).push(window);
        }
    }
    // 不是 0 表示繼續。
    1
}

#[cfg(test)]
mod tests;
