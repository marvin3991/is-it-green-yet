//! 把文字放進剪貼簿（MainWindow.xaml.cs 的 `TrySetClipboardAsync`）。
//!
//! 只試一次、不等待：剪貼簿被佔用時由呼叫端隔 `tuning::CLIPBOARD_RETRY_DELAY` 再試，等待時畫面照常更新。
//! 在 UI 執行緒上睡著等的話會卡住畫面（C# 版 2026-10-26 實測 WPF 內建的重試卡 4.7 秒）。

use std::ptr;

use iigy_core::CoreError;
use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

use crate::hidden_window::HiddenWindow;
use crate::os_error;
use crate::wide::wide;

#[derive(Debug)]
pub enum ClipboardError {
    /// 別的程式正開著剪貼簿，稍後再試。
    Busy(CoreError),
    /// 其他原因（例如記憶體不足）。C# 版不分原因一律重試，所以重試也無妨。
    Other(CoreError),
}

impl ClipboardError {
    /// 原因，寫 error.log 用。
    pub fn into_cause(self) -> CoreError {
        match self {
            Self::Busy(error) | Self::Other(error) => error,
        }
    }
}

/// 剪貼簿裡有沒有文字；只看格式，不打開剪貼簿，也不讀內容。
pub fn has_text() -> bool {
    // SAFETY: 沒有前提。
    unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT)) != 0 }
}

/// 換掉剪貼簿的內容。文字留在剪貼簿裡，程式結束後還在。
pub fn set_text(owner: &HiddenWindow, text: &str) -> Result<(), ClipboardError> {
    // 先把內容準備好才打開剪貼簿：配置失敗時不會留下一個清空的剪貼簿，佔用的時間也最短。
    let text = GlobalText::new(text).map_err(ClipboardError::Other)?;
    // SAFETY: 視窗有效。一定要給視窗：沒有擁有者時清空之後放不進內容。
    if unsafe { OpenClipboard(owner.handle().hwnd()) } == 0 {
        return Err(ClipboardError::Busy(os_error::last()));
    }
    let _open = OpenedClipboard;
    // SAFETY: 剪貼簿由這個執行緒打開。
    if unsafe { EmptyClipboard() } == 0 {
        return Err(ClipboardError::Other(os_error::last()));
    }
    text.give_to_clipboard().map_err(ClipboardError::Other)
}

/// 丟掉時關閉剪貼簿，別的程式才用得到。
struct OpenedClipboard;

impl Drop for OpenedClipboard {
    fn drop(&mut self) {
        // SAFETY: 剪貼簿由這個執行緒打開，只關這一次。
        unsafe { CloseClipboard() };
    }
}

/// 剪貼簿要的全域記憶體區塊，內容是以 0 結尾的 UTF-16；還沒交出去就丟掉時釋放。
struct GlobalText(HGLOBAL);

impl GlobalText {
    fn new(text: &str) -> Result<Self, CoreError> {
        let text = wide(text);
        // SAFETY: 沒有前提；剪貼簿規定要可以移動的區塊。
        let block = unsafe { GlobalAlloc(GMEM_MOVEABLE, size_of_val(text.as_slice())) };
        if block.is_null() {
            return Err(os_error::last());
        }
        let block = Self(block);
        // SAFETY: 區塊剛配置好、大小就是文字的長度；鎖住期間位址不變，寫完就解鎖。
        unsafe {
            let target = GlobalLock(block.0);
            if target.is_null() {
                return Err(os_error::last());
            }
            ptr::copy_nonoverlapping(text.as_ptr(), target.cast(), text.len());
            GlobalUnlock(block.0);
        }
        Ok(block)
    }

    fn give_to_clipboard(self) -> Result<(), CoreError> {
        // SAFETY: 剪貼簿已經打開並清空，擁有者是我們的視窗；內容是以 0 結尾的 UTF-16。
        if unsafe { SetClipboardData(u32::from(CF_UNICODETEXT), self.0) }.is_null() {
            return Err(os_error::last());
        }
        // 成功之後區塊屬於系統，不能再釋放。
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for GlobalText {
    fn drop(&mut self) {
        // SAFETY: 還沒交給剪貼簿，由這裡擁有，也沒有鎖著。
        unsafe { GlobalFree(self.0) };
    }
}

#[cfg(test)]
mod tests;
