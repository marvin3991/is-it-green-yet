//! 行程層級的設定：啟動時最先做的事，以及記憶體不足時能做什麼。
//!
//! # 記憶體不足時會發生什麼
//!
//! C# 版配置失敗時丟 `OutOfMemoryException`，App 記錄、收尾、通知使用者後結束（UiFailureClassifier.cs、UnhandledErrorReporter.cs）。
//! Rust（穩定版）做不到同樣的事：
//!
//! - `Vec`、`String`、`Box` 等配置失敗時，標準函式庫呼叫 `handle_alloc_error`，在 stderr 印一行就直接中止行程
//!   （結束代碼 0xC0000409）。不是 panic：`catch_unwind` 攔不到，panic hook 與解構函式都不會執行，error.log 沒有紀錄，
//!   系統匣圖示會留到滑鼠經過才消失。2026-12-23 用 rustc 1.99.1 在 Windows 11 實測，事件檢視器（應用程式記錄）裡也沒有
//!   當機紀錄；攔截用的 `std::alloc::set_alloc_error_hook` 仍只有 nightly 有。
//! - 用 `try_reserve` 配置的會回錯誤，可以自己處理；大小由外部決定的緩衝區（例如下載的 log）應該用它。
//! - Windows 自己配置失敗時回錯誤碼，不會中止，用 [`is_out_of_memory`] 判斷。
//!
//! [`install_failure_guard`] 只保證一件事：panic 時先放掉一塊預留的記憶體，寫記錄才有空間可用。

use std::mem;

use iigy_core::{CoreError, Result};
use parking_lot::Mutex;
use windows_sys::Win32::Foundation::{
    E_OUTOFMEMORY, ERROR_COMMITMENT_LIMIT, ERROR_NO_SYSTEM_RESOURCES, ERROR_NOT_ENOUGH_MEMORY, ERROR_OUTOFMEMORY,
};
use windows_sys::Win32::System::Diagnostics::Debug::{GetErrorMode, SEM_FAILCRITICALERRORS, SetErrorMode};
use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_LIBRARY_SEARCH_USER_DIRS, SetDefaultDllDirectories,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

use crate::os_error;
use crate::wide::until_nul;

/// 設計選擇：預留 256 KiB，夠寫一筆記錄、開一個訊息框。再大的區塊堆積管理員會直接還給系統，放掉就不一定拿得回來。
const RESERVED_BYTES: usize = 256 * 1024;

static RESERVE: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// 之後載入的 DLL 只從 System32 找，不找 exe 所在的資料夾與 PATH：Windows 自己的元件也會只用名稱載入別的 DLL
/// （例如 windowscodecs.dll、winsta.dll），在「下載」裡執行時會拿到旁邊別人放的那一個。元件自己用 `AddDllDirectory`
/// 加的資料夾照樣有效。exe 匯入的 DLL 在這之前就載入了，由連結時的設定擋（iigy-app 的 build.rs）。
pub fn load_system_libraries_only() -> Result<()> {
    // SAFETY: 沒有前提。
    let set = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_USER_DIRS) };
    if set == 0 { Err(os_error::last()) } else { Ok(()) }
}

/// 把目前資料夾設成 System32（C# 的 `Environment.CurrentDirectory = Environment.SystemDirectory`）：
/// 從別的資料夾啟動時，不會佔住那個資料夾，也不會載入或執行到那裡的同名檔案。程式裡的路徑都是絕對路徑，不受影響。
pub fn use_system_directory() -> Result<()> {
    std::env::set_current_dir(system_directory()?)?;
    Ok(())
}

fn system_directory() -> Result<String> {
    // SAFETY: 長度是 0 時只回報需要的長度（含結尾的 0）。
    let needed = unsafe { GetSystemDirectoryW(std::ptr::null_mut(), 0) };
    let mut buffer = vec![0; needed as usize];
    // SAFETY: 指標與長度來自同一個緩衝區。
    let written = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), needed) };
    if written == 0 || written >= needed { Err(os_error::last()) } else { Ok(until_nul(&buffer)) }
}

/// 碰到沒有磁片、裝置沒準備好這類錯誤時不跳系統的對話框，直接把錯誤交給程式（.NET 啟動時也這樣設）。
/// 當機時的錯誤報告不受影響。執行 `gh` 時它會繼承這個設定，同 C# 版。
pub fn suppress_critical_error_dialogs() {
    // SAFETY: 沒有前提；保留原本的旗標，只多加一個。
    unsafe { SetErrorMode(GetErrorMode() | SEM_FAILCRITICALERRORS) };
}

/// Windows 回報記憶體或系統資源不足：繼續跑也只會一直失敗，App 應該收尾後結束。
pub fn is_out_of_memory(error: &CoreError) -> bool {
    const CODES: [u32; 5] = [
        ERROR_NOT_ENOUGH_MEMORY,
        ERROR_OUTOFMEMORY,
        ERROR_NO_SYSTEM_RESOURCES,
        ERROR_COMMITMENT_LIMIT,
        E_OUTOFMEMORY.cast_unsigned(),
    ];
    match error {
        CoreError::Os { code, .. } => CODES.contains(&code.cast_unsigned()),
        CoreError::Io(error) => {
            error.kind() == std::io::ErrorKind::OutOfMemory
                || error.raw_os_error().is_some_and(|code| CODES.contains(&code.cast_unsigned()))
        }
        _ => error.inner().is_some_and(is_out_of_memory),
    }
}

/// 啟動時呼叫一次：預留一小塊記憶體，並裝上 panic 的處理（`iigy_core::error::install_panic_hook`，參數相同）。
/// 發生 panic 時先放掉預留的記憶體再呼叫 `forward`，之後再補回來；補不回來（記憶體真的用完了）就算了。
/// 配置失敗時不會經過這裡，見這個模組的說明。
pub fn install_failure_guard(forward: impl Fn(&str) + Send + Sync + 'static) {
    refill_reserve();
    iigy_core::error::install_panic_hook(move |place| {
        // 別的執行緒正好也在 panic 時不等它：那一份已經放掉了。
        if let Some(mut reserve) = RESERVE.try_lock() {
            drop(mem::take(&mut *reserve));
        }
        forward(place);
        refill_reserve();
    });
}

fn refill_reserve() {
    let mut block = Vec::new();
    if block.try_reserve_exact(RESERVED_BYTES).is_ok()
        && let Some(mut reserve) = RESERVE.try_lock()
    {
        *reserve = block;
    }
}

#[cfg(test)]
mod tests;
