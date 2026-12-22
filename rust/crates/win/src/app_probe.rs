//! 命令列檢查 App 在不在、開啟 App 的刷新事件（CliEnvironment.cs；第二階段 spec §10.5 命令列端第 1、2 步）。
//! 「不存在」和「存在但開不了」要分得出來：前者是沒在執行或版本太舊，後者是 App 以系統管理員身分執行。

use std::os::windows::io::{AsRawHandle, OwnedHandle};

use iigy_core::Result;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_HANDLE, ERROR_INVALID_NAME, ERROR_PATH_NOT_FOUND, HANDLE,
};
use windows_sys::Win32::System::SystemServices::MAXIMUM_ALLOWED;
use windows_sys::Win32::System::Threading::{
    EVENT_MODIFY_STATE, MUTEX_MODIFY_STATE, OpenEventW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent,
};

use crate::os_error;
use crate::wide::wide;

/// App 是否在執行。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppProbe {
    Running,
    /// Mutex 不存在：App 沒在執行，或在別的登入工作階段（`Local\` 看不到）。
    NotRunning,
    /// Mutex 存在但開不了（例如 App 以系統管理員身分執行）。
    AccessDenied,
}

/// 開啟 App 的刷新事件的結果。
#[derive(Debug)]
pub enum SignalOpen {
    Opened(RefreshSignal),
    /// 事件不存在：App 是第一階段的版本。
    Missing,
    AccessDenied,
}

/// 開好的刷新事件，用完立刻丟掉。
#[derive(Debug)]
pub struct RefreshSignal(OwnedHandle);

impl RefreshSignal {
    /// 發出訊號。
    pub fn set(&self) -> Result<()> {
        // SAFETY: 控制代碼有效，而且有 EVENT_MODIFY_STATE 權限。
        if unsafe { SetEvent(self.0.as_raw_handle()) } == 0 { Err(os_error::last()) } else { Ok(()) }
    }
}

/// 只開啟、立刻關掉，不等待、也絕不建立（§10.5）：
/// 命令列握著 Mutex 的期間，重新啟動的 App 會以為自己是第二份而直接結束。
pub fn probe_app(mutex_name: &str) -> Result<AppProbe> {
    Ok(match open_existing(mutex_name, OpenMutexW, MUTEX_MODIFY_STATE)? {
        Existing::Opened(_) => AppProbe::Running,
        Existing::Missing => AppProbe::NotRunning,
        Existing::AccessDenied => AppProbe::AccessDenied,
    })
}

pub fn open_refresh_signal(event_name: &str) -> Result<SignalOpen> {
    Ok(match open_existing(event_name, OpenEventW, EVENT_MODIFY_STATE)? {
        Existing::Opened(handle) => SignalOpen::Opened(RefreshSignal(handle)),
        Existing::Missing => SignalOpen::Missing,
        Existing::AccessDenied => SignalOpen::AccessDenied,
    })
}

enum Existing {
    Opened(OwnedHandle),
    Missing,
    AccessDenied,
}

type OpenFunction = unsafe extern "system" fn(u32, i32, *const u16) -> HANDLE;

/// 分類方式同 .NET 的 `TryOpenExisting`。
fn open_existing(name: &str, open: OpenFunction, modify: u32) -> Result<Existing> {
    use std::os::windows::io::FromRawHandle;

    let name = wide(name);
    // SAFETY: `open` 是 OpenMutexW 或 OpenEventW，參數相同；`name` 以 0 結尾，不讓子行程繼承。
    let handle = unsafe { open(MAXIMUM_ALLOWED | SYNCHRONIZATION_SYNCHRONIZE | modify, 0, name.as_ptr()) };
    if !handle.is_null() {
        // SAFETY: 剛剛成功開啟，由這裡擁有，用 CloseHandle 關閉。
        return Ok(Existing::Opened(unsafe { OwnedHandle::from_raw_handle(handle) }));
    }
    match os_error::last_code() {
        // ERROR_INVALID_HANDLE：同名的是別種核心物件，等於沒有。
        ERROR_FILE_NOT_FOUND | ERROR_INVALID_NAME | ERROR_PATH_NOT_FOUND | ERROR_INVALID_HANDLE => {
            Ok(Existing::Missing)
        }
        ERROR_ACCESS_DENIED => Ok(Existing::AccessDenied),
        error => Err(os_error::from_code(error)),
    }
}
