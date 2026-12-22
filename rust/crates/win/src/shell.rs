//! 交給 Windows 開啟網址與資料夾（C# 的 `Process.Start(UseShellExecute = true)`）。
//!
//! 整段文字只當成「要開啟的對象」傳進去，不經過命令列、不另外帶參數，所以內容不會被解讀成別的指令。

use std::os::windows::ffi::OsStrExt;
use std::path::{MAIN_SEPARATOR, Path};
use std::ptr;

use iigy_core::uri::Uri;
use iigy_core::{CoreError, Result};
use windows_sys::Win32::Foundation::{S_FALSE, S_OK};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::os_error;
use crate::wide::wide;

/// 用預設瀏覽器開啟。只接受 https；是不是允許的網站由呼叫端先檢查（`web_links::is_allowed`，spec §10.7）。
/// 在 UI 執行緒上呼叫。
pub fn open_url(url: &Uri) -> Result<()> {
    execute(&url_target(url)?)
}

/// 用檔案總管開啟資料夾；要是存在的絕對路徑。在 UI 執行緒上呼叫。
pub fn open_folder(folder: &Path) -> Result<()> {
    execute(&folder_target(folder)?)
}

fn url_target(url: &Uri) -> Result<Vec<u16>> {
    let text = url.to_string();
    // `Uri` 已經保證格式正確；這裡擋的是別的協定（會啟動別的程式），以及不該出現在網址裡、可能被當成分隔的字元。
    if !url.is_https() || text.contains(|c: char| c.is_whitespace() || c.is_control() || c == '"') {
        return Err(CoreError::Argument(format!("不開啟不是 https 的網址：{text}")));
    }
    Ok(wide(&text))
}

fn folder_target(folder: &Path) -> Result<Vec<u16>> {
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(CoreError::Argument(format!("資料夾不存在：{}", folder.display())));
    }
    // 結尾加分隔符號才一定是資料夾：旁邊有同名的 .exe（例如 C:\a 與 C:\a.exe）時不會變成執行它。
    let mut target: Vec<u16> = folder.as_os_str().encode_wide().collect();
    let separator = MAIN_SEPARATOR as u16;
    if target.last() != Some(&separator) {
        target.push(separator);
    }
    target.push(0);
    Ok(target)
}

/// 旗標同 .NET：不跳系統的錯誤訊息（由 App 自己提示），也不提早返回（返回後這個執行緒可能就結束了）。
/// 動作是 null，表示用預設的動作。
fn request(target: &[u16]) -> SHELLEXECUTEINFOW {
    SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpFile: target.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    }
}

fn execute(target: &[u16]) -> Result<()> {
    let _com = ComApartment::enter();
    let mut request = request(target);
    // SAFETY: 結構填好了大小；`target` 以 0 結尾，在呼叫期間有效；其他指標是 null，表示沒有。
    if unsafe { ShellExecuteExW(&mut request) } == 0 { Err(os_error::last()) } else { Ok(()) }
}

/// ShellExecuteEx 可能交給 COM 做的擴充功能執行，文件要求先初始化成單一執行緒單元（STA）。
struct ComApartment {
    entered: bool,
}

impl ComApartment {
    fn enter() -> Self {
        // SAFETY: 第一個參數保留，要是 null。
        let result = unsafe { CoInitializeEx(ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32) };
        // S_FALSE 是這個執行緒已經初始化過，一樣要配對。RPC_E_CHANGED_MODE 是別人用另一種模式初始化過，
        // 不必也不能配對；其他失敗也照樣試著開，多數情況用不到 COM。
        Self { entered: matches!(result, S_OK | S_FALSE) }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.entered {
            // SAFETY: 和成功的 CoInitializeEx 在同一個執行緒上配對。
            unsafe { CoUninitialize() };
        }
    }
}

#[cfg(test)]
mod tests;
