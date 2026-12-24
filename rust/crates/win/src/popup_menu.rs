//! 系統畫的右鍵選單：UI 套件自己畫的選單不能用時的退路。

use std::ptr;

use iigy_core::{CoreError, Result};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, EndMenu, GetSystemMetrics, HMENU, MF_CHECKED, MF_GRAYED, MF_SEPARATOR,
    MF_STRING, PostMessageW, SM_MENUDROPALIGNMENT, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTALIGN, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_NULL,
};

use crate::display::Point;
use crate::hidden_window::HiddenWindow;
use crate::os_error;
use crate::wide::wide;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuItem {
    Command {
        /// 選到時回傳的編號；不能是 0（系統用 0 表示沒有選）。
        id: u16,
        /// 照原樣顯示：`&` 不當成快速鍵的記號。
        text: String,
        enabled: bool,
        checked: bool,
    },
    Separator,
}

/// 在 `anchor`（螢幕像素）上方開選單，等使用者選完才返回，期間訊息照常處理。沒有選（按 Esc、點別的地方）時是 `None`；
/// 系統開不了選單時的回傳值和沒有選一樣，分不出來。
pub fn show(window: &HiddenWindow, items: &[MenuItem], anchor: Point) -> Result<Option<u16>> {
    let menu = Menu::new(items)?;
    let window = window.handle().hwnd();
    // 慣用左手的設定（以及部分語言）選單向左展開。
    // SAFETY: 沒有前提。
    let align = if unsafe { GetSystemMetrics(SM_MENUDROPALIGNMENT) } == 0 { 0 } else { TPM_RIGHTALIGN };
    let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | align;
    // SAFETY: 視窗與選單在這段期間都有效；沒有要避開的範圍，傳 null。
    let chosen = unsafe {
        // 不先成為前景視窗的話，點選單以外的地方關不掉它；結束後送一則空訊息，下一次才開得起來
        // （TrackPopupMenuEx 的文件，Remarks）。
        SetForegroundWindow(window);
        let chosen = TrackPopupMenuEx(menu.0, flags, anchor.x, anchor.y, window, ptr::null());
        PostMessageW(window, WM_NULL, 0, 0);
        chosen
    };
    Ok(u16::try_from(chosen).ok().filter(|id| *id != 0))
}

/// 關掉這個執行緒開著的選單，沒有開著時不做事：[`show`] 接著返回，結果和沒有選一樣。
pub fn dismiss() {
    // SAFETY: 沒有前提。
    unsafe { EndMenu() };
}

/// 選單，丟掉時釋放。
struct Menu(HMENU);

impl Menu {
    fn new(items: &[MenuItem]) -> Result<Self> {
        // SAFETY: 沒有前提。
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return Err(os_error::last());
        }
        let menu = Self(menu);
        for item in items {
            menu.append(item)?;
        }
        Ok(menu)
    }

    fn append(&self, item: &MenuItem) -> Result<()> {
        let (flags, id, text) = match item {
            MenuItem::Separator => (MF_SEPARATOR, 0, Vec::new()),
            MenuItem::Command { id: 0, .. } => {
                return Err(CoreError::Argument("選單項目的編號不能是 0。".to_owned()));
            }
            MenuItem::Command { id, text, enabled, checked } => {
                let enabled = if *enabled { 0 } else { MF_GRAYED };
                let checked = if *checked { MF_CHECKED } else { 0 };
                (MF_STRING | enabled | checked, *id, wide(&text.replace('&', "&&")))
            }
        };
        let text = if text.is_empty() { ptr::null() } else { text.as_ptr() };
        // SAFETY: 選單由這裡擁有；文字以 0 結尾（系統會複製），分隔線不需要文字。
        if unsafe { AppendMenuW(self.0, flags, usize::from(id), text) } == 0 {
            return Err(os_error::last());
        }
        Ok(())
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        // SAFETY: 由這裡擁有，沒有接到任何視窗，只釋放這一次。
        unsafe { DestroyMenu(self.0) };
    }
}

#[cfg(test)]
mod tests;
