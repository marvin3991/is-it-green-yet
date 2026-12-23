//! 螢幕、縮放比例與畫面相關的系統設定（WindowPlacement.cs 裡問系統的部分，以及 WPF 的 `SystemParameters`）。
//!
//! 座標與大小都是裝置像素。設定檔存的位置是 DIP，用系統 DPI（[`system_scale`]）換算，同 C# 版。

use std::ptr;

use iigy_core::time::TimeSpan;
use windows_sys::Win32::Foundation::{LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
    MONITORINFO, MonitorFromPoint, MonitorFromWindow,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows_sys::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, APPBARDATA, SHAppBarMessage,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, MONITORINFOF_PRIMARY, SM_CXSMICON, SPI_GETCLIENTAREAANIMATION,
    SPI_GETWHEELSCROLLLINES, SystemParametersInfoW,
};
use windows_sys::core::BOOL;

use crate::window_handle::WindowHandle;

/// 1 DIP = 1/96 英吋。
const DIPS_PER_INCH: f64 = 96.0;

/// 設計選擇：自動隱藏的工作列那一邊留 2 個裝置像素（至少要 1 px）。工作列自動隱藏時工作區等於整個螢幕，
/// 無邊框視窗最大化會蓋滿螢幕，shell 會把它當成全螢幕視窗，自動隱藏的工作列就叫不出來（spec §10.1「不蓋住工作列」）。
const AUTO_HIDE_TASKBAR_RESERVE: i32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// 不含 `right` 與 `bottom` 那一行一列。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn width(&self) -> i32 {
        self.right - self.left
    }

    pub const fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

impl From<RECT> for Rect {
    fn from(rect: RECT) -> Self {
        Self { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }
    }
}

impl From<Rect> for RECT {
    fn from(rect: Rect) -> Self {
        Self { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }
    }
}

/// 螢幕目前的狀態；使用者隨時可能改，要用的時候再問。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    pub bounds: Rect,
    /// 扣掉工作列等固定在邊緣的東西。
    pub work_area: Rect,
    pub is_primary: bool,
    /// 100% 是 1.0。
    pub scale: f64,
}

/// 所有螢幕；判斷儲存的視窗位置還看不看得到時用。
pub fn monitors() -> Vec<Monitor> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: 回呼只在這個呼叫期間執行，`handles` 一直有效；null 表示不限範圍。
    unsafe { EnumDisplayMonitors(ptr::null_mut(), ptr::null(), Some(collect_monitor), (&raw mut handles) as LPARAM) };
    handles.into_iter().filter_map(monitor).collect()
}

unsafe extern "system" fn collect_monitor(handle: HMONITOR, _: HDC, _: *mut RECT, handles: LPARAM) -> BOOL {
    // SAFETY: `monitors` 傳進來的就是這個 `Vec` 的位址，這時沒有別人在用。
    let handles = unsafe { &mut *(handles as *mut Vec<HMONITOR>) };
    handles.push(handle);
    // 不是 0 表示繼續。
    1
}

/// 理論上一定有主螢幕；螢幕正在重新設定時可能剛好問不到。
pub fn primary_monitor() -> Option<Monitor> {
    // 主螢幕的左上角就是原點。
    // SAFETY: 沒有前提。
    monitor(unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) })
}

/// 視窗所在（佔面積最多）的螢幕；完全在螢幕外時是最近的。
pub fn monitor_of_window(window: WindowHandle) -> Option<Monitor> {
    // SAFETY: 不對的控制代碼只會得到 null 或最近的螢幕。
    monitor(unsafe { MonitorFromWindow(window.hwnd(), MONITOR_DEFAULTTONEAREST) })
}

/// 這一點所在的螢幕；在螢幕外時是最近的。
pub fn monitor_at(point: Point) -> Option<Monitor> {
    // SAFETY: 沒有前提。
    monitor(unsafe { MonitorFromPoint(POINT { x: point.x, y: point.y }, MONITOR_DEFAULTTONEAREST) })
}

/// 滑鼠游標現在的位置；問不到時（例如鎖定畫面）是 `None`。
pub fn cursor_position() -> Option<Point> {
    let mut point = POINT::default();
    // SAFETY: 指標指向有效的區域變數。
    (unsafe { GetCursorPos(&mut point) } != 0).then_some(Point { x: point.x, y: point.y })
}

fn monitor(handle: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: 結構填好了大小；螢幕已經拔掉（或 null）時只會失敗。
    if unsafe { GetMonitorInfoW(handle, &mut info) } == 0 {
        return None;
    }
    let (mut dpi_x, mut dpi_y) = (0, 0);
    // SAFETY: 指標指向有效的區域變數。失敗時維持 0，當成 100%。
    unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    Some(Monitor {
        bounds: info.rcMonitor.into(),
        work_area: info.rcWork.into(),
        is_primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
        scale: scale_of(dpi_x),
    })
}

/// 視窗目前的縮放比例；控制代碼不對時當成 100%。
pub fn window_scale(window: WindowHandle) -> f64 {
    // SAFETY: 不對的控制代碼只會回 0。
    scale_of(unsafe { GetDpiForWindow(window.hwnd()) })
}

/// 系統 DPI 的縮放比例：登入時主螢幕的縮放比例，登入期間不會變。C# 版的 DIP 與像素都用它換算。
pub fn system_scale() -> f64 {
    // SAFETY: 沒有前提。
    scale_of(unsafe { GetDpiForSystem() })
}

/// 問不到（0）時當成 100%。
fn scale_of(dpi: u32) -> f64 {
    if dpi == 0 { 1.0 } else { f64::from(dpi) / DIPS_PER_INCH }
}

/// 螢幕的哪幾邊有自動隱藏的工作列（或其他自動隱藏的 appbar）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutoHideEdges {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

/// `bounds` 是螢幕的範圍（[`Monitor::bounds`]）。
pub fn auto_hide_edges(bounds: Rect) -> AutoHideEdges {
    let has_bar = |edge: u32| {
        let mut data =
            APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, uEdge: edge, rc: bounds.into(), ..Default::default() };
        // 回傳那一邊自動隱藏 appbar 的視窗，沒有則為 0。
        // SAFETY: 結構填好了大小、邊與範圍。
        unsafe { SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut data) != 0 }
    };
    AutoHideEdges {
        left: has_bar(ABE_LEFT),
        top: has_bar(ABE_TOP),
        right: has_bar(ABE_RIGHT),
        bottom: has_bar(ABE_BOTTOM),
    }
}

/// 無邊框的視窗最大化時該佔的範圍：所在螢幕的工作區，工作列自動隱藏時那一邊再留一點空隙。
/// 不限制的話會蓋住工作列。`WM_GETMINMAXINFO` 要的位置是相對於螢幕左上角，由呼叫端減去 [`Monitor::bounds`]。
pub fn maximized_area(monitor: &Monitor) -> Rect {
    reserve_auto_hide_taskbars(monitor.bounds, monitor.work_area, auto_hide_edges(monitor.bounds))
}

/// 工作區貼齊螢幕邊緣、而那一邊有自動隱藏的工作列時，那一邊內縮 `AUTO_HIDE_TASKBAR_RESERVE`。
/// 一般（不自動隱藏）的工作列已經從工作區扣掉，不必處理。
fn reserve_auto_hide_taskbars(monitor: Rect, mut work: Rect, edges: AutoHideEdges) -> Rect {
    if work.left == monitor.left && edges.left {
        work.left += AUTO_HIDE_TASKBAR_RESERVE;
    }
    if work.top == monitor.top && edges.top {
        work.top += AUTO_HIDE_TASKBAR_RESERVE;
    }
    if work.right == monitor.right && edges.right {
        work.right -= AUTO_HIDE_TASKBAR_RESERVE;
    }
    if work.bottom == monitor.bottom && edges.bottom {
        work.bottom -= AUTO_HIDE_TASKBAR_RESERVE;
    }
    work
}

/// 系統小圖示的邊長（系統匣圖示的大小）：100% 縮放 16、125% 20、150% 24。同 C# 的 `SystemInformation.SmallIconSize`，
/// 依系統 DPI。
pub fn tray_icon_size() -> i32 {
    // SAFETY: 沒有前提；這一項不會失敗。
    unsafe { GetSystemMetrics(SM_CXSMICON) }
}

/// 「設定 > 協助工具 > 視覺效果 > 動畫效果」（WPF 的 `SystemParameters.ClientAreaAnimation`）。問不到時當成開著（系統的預設）。
pub fn animations_enabled() -> bool {
    let mut enabled: BOOL = 1;
    // SAFETY: 這一項的輸出是一個 BOOL，指標指向有效的區域變數；失敗時不會寫入。
    unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0) };
    enabled != 0
}

/// 滾輪轉一格捲幾行（「設定 > 滑鼠」；WPF 的 `SystemParameters.WheelScrollLines`）；`None` 是一次捲一個畫面。
/// 問不到時用系統的預設。
pub fn wheel_scroll_lines() -> Option<u32> {
    /// Windows 的預設值。
    const DEFAULT: u32 = 3;
    /// `WHEEL_PAGESCROLL`（winuser.h）；windows-sys 沒有這個常數。
    const WHOLE_PAGE: u32 = u32::MAX;
    let mut lines = DEFAULT;
    // SAFETY: 這一項的輸出是一個 UINT，指標指向有效的區域變數；失敗時不會寫入。
    unsafe { SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, (&raw mut lines).cast(), 0) };
    (lines != WHOLE_PAGE).then_some(lines)
}

/// 兩下之間最多隔多久才算按兩下。
pub fn double_click_time() -> TimeSpan {
    // SAFETY: 沒有前提。
    TimeSpan::from_millis(i64::from(unsafe { GetDoubleClickTime() }))
}

#[cfg(test)]
mod tests;
