//! 視窗的位置、大小、最大化與縮到最小、圖示，以及顯示之前先藏好（WPF 的 `Window` 裡和 Windows 有關的部分）。
//!
//! 位置與大小都是實際像素。都在擁有視窗的執行緒（UI 執行緒）上呼叫；視窗已經關掉時每個函式都沒有作用，不會出錯。

use std::ptr;

use iigy_core::Result;
use windows_sys::Win32::Foundation::{POINT, RECT, S_OK};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, InvalidateRect};
use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, SetActiveWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GUI_INMENUMODE, GUI_INMOVESIZE, GUI_POPUPMENUMODE, GUI_SYSTEMMENUMODE,
    GUITHREADINFO, GUITHREADINFO_FLAGS, GetClientRect, GetGUIThreadInfo, GetSystemMetrics, GetWindowPlacement,
    GetWindowRect, ICON_BIG, ICON_SMALL, IMAGE_ICON, IsIconic, IsWindowVisible, IsZoomed, LR_SHARED, LoadImageW,
    MB_ICONERROR, SM_CXICON, SM_CXMAXTRACK, SM_CXSMICON, SM_CYMAXTRACK, SW_MAXIMIZE, SW_MINIMIZE, SW_SHOWNORMAL,
    SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW, SetForegroundWindow, SetWindowPos, ShowWindow, WINDOWPLACEMENT,
    WM_SETICON, WS_POPUP,
};
use windows_sys::core::{BOOL, w};

use crate::display::{self, Rect};
use crate::os_error;
use crate::window_handle::WindowHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShowState {
    Normal,
    Maximized,
    Minimized,
}

/// 縮到最小時是 `Minimized`，不管縮小之前是不是最大化。
pub fn show_state(window: WindowHandle) -> ShowState {
    // SAFETY: 只查詢；視窗不對時回 0。
    unsafe {
        if IsIconic(window.hwnd()) != 0 {
            ShowState::Minimized
        } else if IsZoomed(window.hwnd()) != 0 {
            ShowState::Maximized
        } else {
            ShowState::Normal
        }
    }
}

/// 換成這個狀態。隱藏的視窗會因此顯示，除了縮到最小也都會變成用中的視窗。
pub fn set_show_state(window: WindowHandle, state: ShowState) {
    let command = match state {
        // 不用 SW_RESTORE：最大化之後才縮到最小的，它會還原成最大化。
        ShowState::Normal => SW_SHOWNORMAL,
        ShowState::Maximized => SW_MAXIMIZE,
        ShowState::Minimized => SW_MINIMIZE,
    };
    // SAFETY: 視窗不對時只會失敗。
    unsafe { ShowWindow(window.hwnd(), command) };
}

pub fn is_visible(window: WindowHandle) -> bool {
    // SAFETY: 只查詢。
    unsafe { IsWindowVisible(window.hwnd()) != 0 }
}

/// 這個執行緒目前用中的視窗。
pub fn is_active(window: WindowHandle) -> bool {
    // SAFETY: 沒有前提。
    unsafe { GetActiveWindow() == window.hwnd() }
}

/// 視窗現在的範圍；已經關掉時是 `None`。
pub fn bounds(window: WindowHandle) -> Option<Rect> {
    let mut rect = RECT::default();
    // SAFETY: 指標指向有效的區域變數。
    (unsafe { GetWindowRect(window.hwnd(), &mut rect) } != 0).then(|| rect.into())
}

/// 視窗裡自己畫的那一塊在螢幕上的範圍。用 `CustomFrame` 的視窗平常就是整個視窗，最大化時比視窗小一圈。
pub fn client_bounds(window: WindowHandle) -> Option<Rect> {
    let mut rect = RECT::default();
    let mut origin = POINT::default();
    // SAFETY: 指標都指向有效的區域變數。
    let found =
        unsafe { GetClientRect(window.hwnd(), &mut rect) != 0 && ClientToScreen(window.hwnd(), &mut origin) != 0 };
    found.then(|| Rect { left: origin.x, top: origin.y, right: origin.x + rect.right, bottom: origin.y + rect.bottom })
}

/// 一般狀態的範圍：現在是一般狀態時就是現在的，最大化或縮到最小時是還原之後的（WPF 的 `RestoreBounds`）。
pub fn normal_bounds(window: WindowHandle) -> Option<Rect> {
    if show_state(window) == ShowState::Normal {
        return bounds(window);
    }
    let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    // SAFETY: 結構填好了大小。
    if unsafe { GetWindowPlacement(window.hwnd(), &mut placement) } == 0 {
        return None;
    }
    // 這裡的座標是「工作區座標」：工作列在螢幕左邊或上面時，和螢幕座標差那個寬度。
    let mut rect = Rect::from(placement.rcNormalPosition);
    if let Some(monitor) = display::monitor_of_window(window) {
        let (x, y) = (monitor.work_area.left - monitor.bounds.left, monitor.work_area.top - monitor.bounds.top);
        rect = Rect { left: rect.left + x, top: rect.top + y, right: rect.right + x, bottom: rect.bottom + y };
    }
    Some(rect)
}

/// 視窗最大可以多大（寬、高）：全部的螢幕合起來，再多一圈邊框。
pub fn largest_size() -> (i32, i32) {
    // SAFETY: 沒有前提。
    unsafe { (GetSystemMetrics(SM_CXMAXTRACK), GetSystemMetrics(SM_CYMAXTRACK)) }
}

/// 移動並改變大小；不改前後順序，也不啟用。
pub fn set_bounds(window: WindowHandle, bounds: Rect) {
    let flags = SWP_NOZORDER | SWP_NOACTIVATE;
    // SAFETY: 視窗不對時只會失敗。
    unsafe {
        SetWindowPos(window.hwnd(), ptr::null_mut(), bounds.left, bounds.top, bounds.width(), bounds.height(), flags)
    };
}

/// 設計選擇：建一個視窗要留幾個的空間。真的建立之前，計時器、輸入法也會用掉同一種資源。
const ROOM_FOR_ONE: usize = 8;

/// 現在建得了視窗嗎：建幾個看不到的，馬上收掉。建不了時是原因：系統的資源用完了（記憶體，或太多視窗與選單）。
pub fn check_creation() -> Result<()> {
    let mut windows = Vec::with_capacity(ROOM_FOR_ONE);
    let mut result = Ok(());
    while result.is_ok() && windows.len() < ROOM_FOR_ONE {
        // SAFETY: 類別是系統內建的，名稱以 0 結尾；其他指標是 null，表示沒有標題、父視窗、選單與參數。
        let window = unsafe {
            CreateWindowExW(
                0,
                w!("Static"),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if window.is_null() {
            result = Err(os_error::last());
        } else {
            windows.push(window);
        }
    }
    for window in windows {
        // SAFETY: 剛剛由這個執行緒建立。
        unsafe { DestroyWindow(window) };
    }
    result
}

/// 這個執行緒正在系統自己的移動、縮放或選單的訊息迴圈裡（使用者抓著標題列、系統選單開著）。
pub fn in_system_loop() -> bool {
    const LOOPS: GUITHREADINFO_FLAGS = GUI_INMOVESIZE | GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE;
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: 結構填好了大小。
    unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut info) != 0 && info.flags & LOOPS != 0 }
}

/// 變成前景視窗，鍵盤跟著過來。使用者正在用別的程式時，Windows 可能只讓工作列上的按鈕閃一下；
/// 這時它仍然是這個程式裡用中的視窗，使用者切過來時鍵盤就在它上面（同 WPF 的 `Window.Show`）。
pub fn activate(window: WindowHandle) {
    // SAFETY: 視窗不對時只會失敗。
    unsafe {
        SetForegroundWindow(window.hwnd());
        SetActiveWindow(window.hwnd());
    }
}

/// 整個視窗重畫一次。
pub fn repaint(window: WindowHandle) {
    // SAFETY: 視窗不對時只會失敗；null 表示整個視窗。
    unsafe { InvalidateRect(window.hwnd(), ptr::null(), 0) };
}

/// 藏起來，但對系統來說還是顯示著：第一次顯示、最大化、移到定位的過程都在藏著時做完，畫好了才露出來，
/// 不會看到視窗在別的位置或用別的大小閃一下。`false` 是露出來。做不到時回 `false`，視窗照常看得到。
pub fn set_cloaked(window: WindowHandle, cloaked: bool) -> bool {
    let value = BOOL::from(cloaked);
    // SAFETY: 指標指向有效的區域變數，大小就是它的大小。
    let result = unsafe {
        DwmSetWindowAttribute(
            window.hwnd(),
            DWMWA_CLOAK.cast_unsigned(),
            (&raw const value).cast(),
            size_of_val(&value) as u32,
        )
    };
    result == S_OK
}

/// 用 exe 裡編號 `resource` 的圖示當視窗的圖示（工作列、Alt+Tab）。沒有這個圖示時維持系統預設的。
pub fn set_icon_from_resource(window: WindowHandle, resource: u16) {
    for (kind, metric) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
        // SAFETY: 名稱是編號（高位是 0）；共用的圖示由系統管理，不必釋放。沒有這個圖示時回 null。
        unsafe {
            let side = GetSystemMetrics(metric);
            let name = usize::from(resource) as *const u16;
            let icon = LoadImageW(GetModuleHandleW(ptr::null()), name, IMAGE_ICON, side, side, LR_SHARED);
            if !icon.is_null() {
                SendMessageW(window.hwnd(), WM_SETICON, kind as usize, icon as isize);
            }
        }
    }
}

/// 系統訊息框的錯誤音效（C# 的 `SystemSounds.Hand.Play()`）；不等它播完。
pub fn play_error_sound() {
    // SAFETY: 沒有前提；沒有音效裝置時只會失敗。
    unsafe { MessageBeep(MB_ICONERROR) };
}

#[cfg(test)]
mod tests;
