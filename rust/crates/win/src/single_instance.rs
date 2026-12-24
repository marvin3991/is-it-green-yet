//! 確保同一個登入工作階段只跑一份（SingleInstanceGuard.cs，同 SAM）。重複啟動時，
//! 新行程會通知既有行程把視窗叫出來，然後自己結束。
//! 第一份另外建立命令列 `--refresh` 用的刷新事件（第二階段 spec §10.5），和喚回事件由同一條監聽執行緒等待。

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use iigy_core::{CoreError, Result};
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::SystemServices::MAXIMUM_ALLOWED;
use windows_sys::Win32::System::Threading::{
    CREATE_EVENT_MANUAL_RESET, CREATE_MUTEX_INITIAL_OWNER, CreateEventExW, CreateMutexExW, EVENT_MODIFY_STATE,
    INFINITE, MUTEX_MODIFY_STATE, ReleaseMutex, ResetEvent, SYNCHRONIZATION_SYNCHRONIZE, SetEvent,
    WaitForMultipleObjects, WaitForSingleObject,
};

use crate::instance_names::InstanceNames;
use crate::os_error;
use crate::wide::wide;

/// 同 SAM：關閉時最多等監聽執行緒這麼久。
const LISTENER_JOIN_TIMEOUT_MS: u32 = 1000;

/// 要在建立它的執行緒上丟掉（Mutex 屬於那條執行緒）；在別的執行緒丟掉時由系統在關閉控制代碼時收回。
pub struct SingleInstanceGuard {
    is_first_instance: bool,
    mutex: Option<OwnedHandle>,
    signals: Arc<Signals>,
    refresh_signal_error: Option<CoreError>,
    listener: Option<JoinHandle<()>>,
}

/// 監聽執行緒等待的事件。它自己握著一份：關閉時它若還沒結束，控制代碼也不會先被關掉。
struct Signals {
    stop: OwnedHandle,
    activate: Option<OwnedHandle>,
    refresh: Option<OwnedHandle>,
}

impl SingleInstanceGuard {
    /// 正式的名稱用 `InstanceNames::default()`。
    pub fn new(names: &InstanceNames) -> Result<Self> {
        let (mutex, is_first_instance) = match create_mutex(&names.mutex) {
            Ok((mutex, created_new)) => (Some(mutex), created_new),
            // 同名 Mutex 已經存在、但安全性不允許開啟（例如另一份以系統管理員身分執行）：
            // 代表已經有一份在跑，當成第二份處理，不要讓啟動流程失敗。
            Err(error) if is_access_denied(&error) => (None, false),
            Err(error) => return Err(error),
        };

        let activate = match create_event(Some(&names.activate), AUTO_RESET) {
            Ok(event) => Some(event),
            // 同上，打不開就沒辦法喚回既有視窗；第二份照樣直接結束。
            Err(error) if is_access_denied(&error) => None,
            Err(error) => return Err(error),
        };

        // 刷新事件只由第一份建立（spec §10.5「App 取得單一實例之後」）：第二份馬上就要結束，
        // 由它建立的話，命令列會在它結束前開到一個沒有人等待的事件，等到逾時才知道。
        // 在這裡（還沒開始監聽）就建立：啟動途中命令列送來的訊號會留在 AutoReset 事件上，開始監聽後照樣收到。
        // 打不開（同名物件的安全性不允許，或同名的是別種核心物件）時不支援 --refresh，不讓啟動流程失敗：
        // 命令列會回 refresh_unreachable 或 refresh_unsupported（spec §10.5）。
        let refresh = is_first_instance.then(|| create_event(Some(&names.refresh), AUTO_RESET)).transpose();
        let (refresh, refresh_signal_error) = match refresh {
            Ok(event) => (event, None),
            Err(error) => (None, Some(error)),
        };

        let stop = create_event(None, CREATE_EVENT_MANUAL_RESET)?;
        Ok(Self {
            is_first_instance,
            mutex,
            signals: Arc::new(Signals { stop, activate, refresh }),
            refresh_signal_error,
            listener: None,
        })
    }

    pub fn is_first_instance(&self) -> bool {
        self.is_first_instance
    }

    /// 第一份建立刷新事件失敗的原因；成功、或不是第一份時是 `None`。這時 error.log 還沒建立，由 App 建立之後寫一筆。
    pub fn refresh_signal_error(&self) -> Option<&CoreError> {
        self.refresh_signal_error.as_ref()
    }

    /// 通知既有行程顯示視窗。只有第二份行程會呼叫。
    pub fn signal_existing_instance(&self) {
        if let Some(activate) = &self.signals.activate {
            set(activate);
        }
    }

    /// 開始監聽其他行程的啟動通知與命令列的刷新訊號。只有第一份行程需要呼叫；重複呼叫沒有作用。
    /// 兩個動作都在監聽執行緒上呼叫：`activation_requested` 把主視窗叫回前景，
    /// `refresh_requested` 是命令列 `--refresh` 發出了刷新訊號（第二階段 spec §10.5）。
    pub fn start_listening(
        &mut self,
        activation_requested: impl Fn() + Send + 'static,
        refresh_requested: impl Fn() + Send + 'static,
    ) -> Result<()> {
        let nothing_to_wait = self.signals.activate.is_none() && self.signals.refresh.is_none();
        if !self.is_first_instance || nothing_to_wait || self.listener.is_some() {
            return Ok(());
        }
        let signals = self.signals.clone();
        let listener = thread::Builder::new()
            .name("SingleInstanceListener".to_owned())
            .spawn(move || signals.listen(&activation_requested, &refresh_requested))?;
        self.listener = Some(listener);
        Ok(())
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        // 先停監聽執行緒。沒在時限內結束（事件處理卡住）就不等了：它自己握著控制代碼，也不會讓行程繼續留著。
        set(&self.signals.stop);
        if let Some(listener) = &self.listener {
            // SAFETY: 執行緒的控制代碼在 `listener` 丟掉之前都有效。
            unsafe { WaitForSingleObject(listener.as_raw_handle(), LISTENER_JOIN_TIMEOUT_MS) };
        }
        if let Some(mutex) = self.mutex.as_ref().filter(|_| self.is_first_instance) {
            // SAFETY: 控制代碼有效。不是擁有者（在別的執行緒丟掉）時只會失敗，忽略。
            unsafe { ReleaseMutex(mutex.as_raw_handle()) };
        }
    }
}

impl Signals {
    fn listen(&self, activation_requested: &dyn Fn(), refresh_requested: &dyn Fn()) {
        // 停止訊號放第一個：同時有多個訊號時回最小的索引，關閉時不再處理其他訊號。
        // 每次只取走一個 AutoReset 事件，另一個同時發出的訊號留到下一圈。
        let events: Vec<&OwnedHandle> =
            [Some(&self.stop), self.activate.as_ref(), self.refresh.as_ref()].into_iter().flatten().collect();
        let handles: Vec<HANDLE> = events.iter().map(|event| event.as_raw_handle()).collect();
        loop {
            // SAFETY: `handles` 裡的控制代碼都由 `self` 擁有，等待期間不會被關掉；數量就是陣列的長度。
            let signaled = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE) };
            let Some(event) = events.get(signaled.wrapping_sub(WAIT_OBJECT_0) as usize) else {
                // WAIT_FAILED：控制代碼不對才會發生，再等也一樣。
                return;
            };
            if ptr::eq(*event, &self.stop) {
                return;
            }
            if self.activate.as_ref().is_some_and(|activate| ptr::eq(*event, activate)) {
                activation_requested();
            } else {
                // 同名事件可能被別的行程先建成 ManualReset（建立時沿用既有物件的模式）：等待不會清掉它的訊號，
                // 不清的話每一圈都成立、一直全量刷新。AutoReset 的訊號已經被取走，ResetEvent 沒有副作用；
                // 這中間命令列又送來的訊號被清掉也不會漏：接著觸發的這一次刷新在它讀完序號之後才開始，追得上它要等的序號。
                // SAFETY: 控制代碼有效。
                unsafe { ResetEvent(event.as_raw_handle()) };
                refresh_requested();
            }
        }
    }
}

/// CreateEventExW 的旗標：不是 ManualReset，一開始沒有訊號。
const AUTO_RESET: u32 = 0;

/// 已經存在時開啟既有的那一個，第二個值是 `false`。
fn create_mutex(name: &str) -> Result<(OwnedHandle, bool)> {
    let name = wide(name);
    let access = MAXIMUM_ALLOWED | SYNCHRONIZATION_SYNCHRONIZE | MUTEX_MODIFY_STATE;
    // SAFETY: 安全性是 null 表示預設；`name` 以 0 結尾。
    let handle = unsafe { CreateMutexExW(ptr::null(), name.as_ptr(), CREATE_MUTEX_INITIAL_OWNER, access) };
    // 成功時也要看：ERROR_ALREADY_EXISTS 表示開到既有的。
    let error = os_error::last_code();
    if handle.is_null() {
        return Err(os_error::from_code(error));
    }
    // SAFETY: 剛剛成功取得，由這裡擁有，用 CloseHandle 關閉。
    Ok((unsafe { OwnedHandle::from_raw_handle(handle) }, error != ERROR_ALREADY_EXISTS))
}

/// 已經存在時開啟既有的那一個，並沿用它的模式。
fn create_event(name: Option<&str>, flags: u32) -> Result<OwnedHandle> {
    let name = name.map(wide);
    let access = MAXIMUM_ALLOWED | SYNCHRONIZATION_SYNCHRONIZE | EVENT_MODIFY_STATE;
    // SAFETY: 安全性是 null 表示預設；名稱以 0 結尾，或是 null 表示沒有名稱。
    let handle =
        unsafe { CreateEventExW(ptr::null(), name.as_ref().map_or(ptr::null(), |name| name.as_ptr()), flags, access) };
    if handle.is_null() {
        return Err(os_error::last());
    }
    // SAFETY: 剛剛成功取得，由這裡擁有，用 CloseHandle 關閉。
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn set(event: &OwnedHandle) {
    // SAFETY: 控制代碼有效，而且有 EVENT_MODIFY_STATE 權限，不會失敗。
    unsafe { SetEvent(event.as_raw_handle()) };
}

fn is_access_denied(error: &CoreError) -> bool {
    matches!(error, CoreError::Os { code, .. } if code.cast_unsigned() == ERROR_ACCESS_DENIED)
}
