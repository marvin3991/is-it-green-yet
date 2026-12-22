//! Windows 的鎖定、解鎖、睡眠、喚醒、網路恢復、時間變更與登出（SessionMonitor.cs；spec §6.5、§6.4）。
//!
//! 只負責把系統通知變成 [`SessionEvent`]，要對引擎下什麼指令由畫面邏輯決定。C# 版靠 .NET 的 `SystemEvents` 與
//! `NetworkChange`，這裡直接用隱藏視窗收訊息，所以每個事件都在 UI 執行緒上，不必像 C# 版那樣檢查執行緒。

use std::cell::Cell;
use std::ffi::c_void;
use std::mem;
use std::ptr;
use std::rc::{Rc, Weak};

use iigy_core::{CoreError, Result};
use windows_sys::Win32::Foundation::{HANDLE, NO_ERROR, WIN32_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, PNETWORK_CONNECTIVITY_HINT_CHANGE_CALLBACK,
};
use windows_sys::Win32::Networking::WinSock::{
    NL_NETWORK_CONNECTIVITY_HINT, NL_NETWORK_CONNECTIVITY_LEVEL_HINT,
    NetworkConnectivityLevelHintConstrainedInternetAccess, NetworkConnectivityLevelHintHidden,
    NetworkConnectivityLevelHintInternetAccess, NetworkConnectivityLevelHintLocalAccess,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL, PBT_APMRESUMESTANDBY, PBT_APMRESUMESUSPEND, PBT_APMSTANDBY,
    PBT_APMSUSPEND, PostMessageW, WM_ENDSESSION, WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_TIMECHANGE, WM_TIMER,
    WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};
use windows_sys::core::s;

use crate::hidden_window::{HiddenWindow, Message, NETWORK_MESSAGE, SESSION_TIMER, Subscription};
use crate::os_error;
use crate::wide::wide;
use crate::window_handle::WindowHandle;

/// 設計選擇：訂閱鎖定通知失敗時每隔這麼久再試一次。登入時自動啟動，終端機服務可能還沒準備好（RPC_S_INVALID_BINDING）。
const RETRY_INTERVAL_MS: u32 = 2000;

/// 設計選擇：最多再試這麼多次（合計約 1 分鐘）。
const RETRIES: u32 = 30;

/// `WM_QUERYENDSESSION` 的回答：可以結束。
const MAY_END: isize = 1;

/// `WM_POWERBROADCAST` 的回答：收到了。
const POWER_HANDLED: isize = 1;

/// 都在 UI 執行緒上觸發。系統只等處理常式很短的時間（睡眠約 2 秒），所以只能做快速的事。
#[derive(Debug)]
pub enum SessionEvent {
    Locked,
    Unlocked,
    /// 電腦要睡眠了。
    Suspending,
    /// 醒來，而且有使用者在（同 .NET 的 `PowerModes.Resume`）。一定排在 [`SessionEvent::ResumedAutomatically`] 之後。
    Resumed,
    /// 醒來，還不知道有沒有人在：每次喚醒都會先送這個，無人值守的喚醒（排程、網路）就只有這個。
    ///
    /// C# 版收不到這個，靠引擎比對 tick 的間隔補上（spec §6.5），所以不處理也行。要處理的話當成和 `Resumed`
    /// 一樣的指令：引擎的 Resume 重複收到沒有副作用，只是再排一次全量刷新。
    ResumedAutomatically,
    /// 系統時間或時區改了。時區每次都重新問系統（`SystemClock`），不必像 C# 那樣清快取。
    TimeChanged,
    /// 網路變得可用了，或從只有區域網路變成連得到網際網路。斷線不通知：由引擎依連線錯誤自己判定（spec §6.4）。
    NetworkAvailable,
    /// Windows 正在問能不能登出或關機；一律回答可以。C# 版（WPF）從這時開始結束程式，之後的未預期錯誤只寫記錄。
    EndSessionRequested,
    /// 真的要登出或關機：處理常式返回之後行程隨時會被結束，要存的東西在這裡存完。
    SessionEnding,
    /// 別的程式擋下了登出，繼續執行。
    EndSessionCancelled,
    /// 有一種通知收不到，其他的照常。鎖定偵測只用來省額度，不當作正確性依據，不擋啟動（spec §6.5）。
    SubscriptionFailed {
        kind: SubscriptionKind,
        error: CoreError,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubscriptionKind {
    /// 鎖定與解鎖；已經重試過了。
    Session,
    Network,
}

/// 丟掉時取消訂閱。
pub struct SessionMonitor {
    inner: Rc<Inner>,
    network: Option<NetworkNotification>,
    _subscription: Subscription,
}

struct Inner {
    window: HiddenWindow,
    session_registered: Cell<bool>,
    retries_left: Cell<u32>,
    network_reach: Cell<NetworkReach>,
    on_event: Box<dyn Fn(SessionEvent)>,
}

impl SessionMonitor {
    /// 開始收通知。網路通知訂閱不了時，在返回之前就會觸發 [`SessionEvent::SubscriptionFailed`]。
    pub fn start(window: &HiddenWindow, on_event: impl Fn(SessionEvent) + 'static) -> Self {
        let inner = Rc::new(Inner {
            window: window.clone(),
            session_registered: Cell::new(false),
            retries_left: Cell::new(RETRIES),
            network_reach: Cell::new(NetworkReach::None),
            on_event: Box::new(on_event),
        });
        let weak = Rc::downgrade(&inner);
        let subscription = window.subscribe(move |message| Inner::handle(&weak, message));
        inner.register_session();

        // 先訂閱再問目前的狀態：反過來的話，兩者之間變成可用就不會有人知道。
        // 訂閱之後的變化是排進佇列的訊息，這個函式返回之後才會處理。
        let network = match NetworkNotification::subscribe(window.handle()) {
            Ok((network, reach)) => {
                inner.network_reach.set(reach);
                Some(network)
            }
            Err(error) => {
                (inner.on_event)(SessionEvent::SubscriptionFailed { kind: SubscriptionKind::Network, error });
                None
            }
        };
        Self { inner, network, _subscription: subscription }
    }
}

impl Drop for SessionMonitor {
    fn drop(&mut self) {
        self.network = None;
        self.inner.window.kill_timer(SESSION_TIMER);
        if self.inner.session_registered.get() {
            // SAFETY: 視窗還在（`inner` 握著一份）。
            unsafe { WTSUnRegisterSessionNotification(self.inner.window.handle().hwnd()) };
        }
    }
}

impl Inner {
    fn handle(this: &Weak<Self>, message: &Message) -> Option<isize> {
        let this = this.upgrade()?;
        let reply = match message.id {
            WM_QUERYENDSESSION => MAY_END,
            WM_POWERBROADCAST => POWER_HANDLED,
            WM_WTSSESSION_CHANGE | WM_TIMECHANGE | WM_ENDSESSION | NETWORK_MESSAGE => 0,
            WM_TIMER if message.wparam == SESSION_TIMER => {
                this.retry();
                return Some(0);
            }
            _ => return None,
        };
        if let Some(event) = this.translate(message) {
            (this.on_event)(event);
        }
        Some(reply)
    }

    fn translate(&self, message: &Message) -> Option<SessionEvent> {
        match message.id {
            // 只處理鎖定與解鎖（spec §6.5）；登入、登出、遠端連線等其他原因不改變輪詢行為。
            WM_WTSSESSION_CHANGE => match message.wparam as u32 {
                WTS_SESSION_LOCK => Some(SessionEvent::Locked),
                WTS_SESSION_UNLOCK => Some(SessionEvent::Unlocked),
                _ => None,
            },
            // 種類的分法同 .NET 的 `SystemEvents`；電池、電源變化不處理。
            WM_POWERBROADCAST => match message.wparam as u32 {
                PBT_APMSUSPEND | PBT_APMSTANDBY => Some(SessionEvent::Suspending),
                PBT_APMRESUMESUSPEND | PBT_APMRESUMESTANDBY | PBT_APMRESUMECRITICAL => Some(SessionEvent::Resumed),
                PBT_APMRESUMEAUTOMATIC => Some(SessionEvent::ResumedAutomatically),
                _ => None,
            },
            WM_TIMECHANGE => Some(SessionEvent::TimeChanged),
            WM_QUERYENDSESSION => Some(SessionEvent::EndSessionRequested),
            WM_ENDSESSION if message.wparam != 0 => Some(SessionEvent::SessionEnding),
            WM_ENDSESSION => Some(SessionEvent::EndSessionCancelled),
            NETWORK_MESSAGE => {
                let reach = NetworkReach::from_hint(message.wparam as NL_NETWORK_CONNECTIVITY_LEVEL_HINT);
                let previous = self.network_reach.replace(reach);
                (reach > previous).then_some(SessionEvent::NetworkAvailable)
            }
            _ => None,
        }
    }

    fn register_session(&self) {
        let Err(error) = self.try_register_session() else {
            return;
        };
        if let Err(timer_error) = self.window.set_timer(SESSION_TIMER, RETRY_INTERVAL_MS) {
            let error = error.context(timer_error.to_string());
            (self.on_event)(SessionEvent::SubscriptionFailed { kind: SubscriptionKind::Session, error });
        }
    }

    fn retry(&self) {
        self.retries_left.set(self.retries_left.get().saturating_sub(1));
        let result = self.try_register_session();
        if result.is_ok() || self.retries_left.get() == 0 {
            self.window.kill_timer(SESSION_TIMER);
        }
        if let Err(error) = result
            && self.retries_left.get() == 0
        {
            (self.on_event)(SessionEvent::SubscriptionFailed { kind: SubscriptionKind::Session, error });
        }
    }

    fn try_register_session(&self) -> Result<()> {
        // SAFETY: 視窗有效，屬於這個行程。
        if unsafe { WTSRegisterSessionNotification(self.window.handle().hwnd(), NOTIFY_FOR_THIS_SESSION) } == 0 {
            return Err(os_error::last());
        }
        self.session_registered.set(true);
        Ok(())
    }
}

/// 連得到多遠；變遠才算「變得可用」。
///
/// C# 版看的是「有沒有任何一張不是回送、也不是通道的網路卡是通的」，只在有無之間變化時通知。Hyper-V、WSL 的虛擬網路卡
/// 一直是通的，裝了它們的電腦就永遠不會通知；這裡改用 Windows 自己判斷的連線程度。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum NetworkReach {
    None,
    Local,
    Internet,
}

impl NetworkReach {
    #[allow(non_upper_case_globals)]
    fn from_hint(level: NL_NETWORK_CONNECTIVITY_LEVEL_HINT) -> Self {
        match level {
            // 「受限」是要先登入的無線網路之類；「隱藏」是連得到但藏起來的網路。
            NetworkConnectivityLevelHintInternetAccess | NetworkConnectivityLevelHintConstrainedInternetAccess => {
                Self::Internet
            }
            NetworkConnectivityLevelHintLocalAccess | NetworkConnectivityLevelHintHidden => Self::Local,
            _ => Self::None,
        }
    }
}

/// `GetProcAddress` 給的函式，還不知道真正的簽章。
type AnyFunction = unsafe extern "system" fn() -> isize;
type NotifyHintChange = unsafe extern "system" fn(
    PNETWORK_CONNECTIVITY_HINT_CHANGE_CALLBACK,
    *const c_void,
    u8,
    *mut HANDLE,
) -> WIN32_ERROR;
type GetHint = unsafe extern "system" fn(*mut NL_NETWORK_CONNECTIVITY_HINT) -> WIN32_ERROR;

/// 網路連線程度變化的訂閱，丟掉時取消。不必自己開執行緒：系統用自己的執行緒呼叫回呼。
struct NetworkNotification(HANDLE);

impl NetworkNotification {
    /// 訂閱，並回報目前的程度。
    fn subscribe(window: WindowHandle) -> Result<(Self, NetworkReach)> {
        // 這兩個函式從 Windows 10 2004 開始才有，寫進匯入表的話更舊的 Windows 連程式都開不起來，所以執行時才找。
        // iphlpapi.dll 因為 `CancelMibChangeNotify2` 已經載入，不必再載入。
        let library = wide("iphlpapi.dll");
        // SAFETY: 名稱都以 0 結尾；找不到時是 null，`GetProcAddress` 只會失敗。
        let (notify, get) = unsafe {
            let library = GetModuleHandleW(library.as_ptr());
            let notify = GetProcAddress(library, s!("NotifyNetworkConnectivityHintChange"));
            (notify, GetProcAddress(library, s!("GetNetworkConnectivityHint")))
        };
        let (Some(notify), Some(get)) = (notify, get) else {
            return Err(os_error::last());
        };
        // SAFETY: 這兩個型別就是文件裡（與 windows-sys 裡）這兩個函式的簽章。
        let (notify, get) = unsafe {
            (mem::transmute::<AnyFunction, NotifyHintChange>(notify), mem::transmute::<AnyFunction, GetHint>(get))
        };

        let mut handle = ptr::null_mut();
        // SAFETY: 回呼的內容就是視窗的控制代碼，不是真的指標，沒有存活期間的問題；不要一開始就先通知一次。
        let result = unsafe { notify(Some(on_network_change), window.raw() as *const c_void, 0, &mut handle) };
        if result != NO_ERROR {
            return Err(os_error::from_code(result));
        }
        let notification = Self(handle);

        let mut hint = NL_NETWORK_CONNECTIVITY_HINT::default();
        // SAFETY: 指標指向有效的區域變數。問不到時維持「不知道」，之後變成可用就會通知。
        unsafe { get(&mut hint) };
        Ok((notification, NetworkReach::from_hint(hint.ConnectivityLevel)))
    }
}

impl Drop for NetworkNotification {
    fn drop(&mut self) {
        // 會等執行中的回呼結束；回呼只排訊息，不會等這個執行緒。
        // SAFETY: 來自成功的訂閱，只取消這一次，也不在回呼裡。
        unsafe { CancelMibChangeNotify2(self.0) };
    }
}

/// 在系統的執行緒上呼叫：只排一則訊息，不配置記憶體，也不會 panic。
unsafe extern "system" fn on_network_change(window: *const c_void, hint: NL_NETWORK_CONNECTIVITY_HINT) {
    // SAFETY: 視窗在取消訂閱之後才會摧毀（`SessionMonitor` 握著一份）；訊息不帶指標。
    unsafe { PostMessageW(window.cast_mut(), NETWORK_MESSAGE, hint.ConnectivityLevel as usize, 0) };
}

#[cfg(test)]
mod tests;
