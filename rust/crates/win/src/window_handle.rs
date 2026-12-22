//! 視窗的控制代碼：UI 套件或系統給的視窗，這裡只拿來呼叫系統函式。

use windows_sys::Win32::Foundation::HWND;

/// 用整數存，才能跨執行緒傳。視窗可能已經被摧毀：系統每次都會檢查，不對的控制代碼只會讓呼叫失敗。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowHandle(isize);

impl WindowHandle {
    /// 0 是「沒有視窗」。
    pub const fn from_raw(handle: isize) -> Option<Self> {
        if handle == 0 { None } else { Some(Self(handle)) }
    }

    pub const fn raw(self) -> isize {
        self.0
    }

    pub(crate) fn from_hwnd(window: HWND) -> Option<Self> {
        Self::from_raw(window as isize)
    }

    pub(crate) const fn hwnd(self) -> HWND {
        self.0 as HWND
    }
}
