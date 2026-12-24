//! 收系統訊息用的隱藏視窗：系統匣圖示、工作階段與電源的通知都要有一個視窗才收得到。
//!
//! 是一般的最上層視窗，不是 message-only 視窗：`TaskbarCreated`、`WM_POWERBROADCAST` 這類廣播只送給最上層視窗。
//! 從不顯示，也不管 UI 用哪個套件：只要建立它的執行緒有在跑訊息迴圈（`GetMessage`／`DispatchMessage`）就會動。

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::mem;
use std::ptr;
use std::rc::{Rc, Weak};
use std::sync::{Arc, LazyLock};

use iigy_core::error::attempt;
use iigy_core::{CoreError, Result};
use parking_lot::Mutex;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW, GetWindowThreadProcessId,
    ISMEX_NOSEND, InSendMessageEx, KillTimer, PostMessageW, RegisterClassExW, SendNotifyMessageW, SetTimer,
    SetWindowLongPtrW, USER_TIMER_MINIMUM, WM_APP, WM_CLOSE, WM_NCDESTROY, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW,
    WS_POPUP,
};

use crate::os_error;
use crate::wide::wide;
use crate::window_handle::WindowHandle;

/// 視窗類別只在這個行程裡有效，不會和別的程式（包括正在跑的 .NET 版）衝突。
const CLASS_NAME: &str = "IsItGreenYet.HiddenWindow";

/// 這個視窗自己的訊息。每個服務一個，集中在這裡才不會重複。
const WAKE_MESSAGE: u32 = WM_APP;
pub(crate) const TRAY_MESSAGE: u32 = WM_APP + 1;
pub(crate) const NETWORK_MESSAGE: u32 = WM_APP + 2;

/// 這個視窗的計時器編號。
const WAKE_TIMER: usize = 1;
pub(crate) const TRAY_TIMER: usize = 2;
pub(crate) const SESSION_TIMER: usize = 3;

/// 送到隱藏視窗的一則訊息。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: u32,
    pub wparam: usize,
    pub lparam: isize,
}

/// 回 `Some` 表示已經處理，內容是要給系統的回傳值；`None` 交給下一個，都不處理時用系統的預設處理。
type Handler = Rc<dyn Fn(&Message) -> Option<isize>>;

/// 可以複製，複製品是同一個視窗；最後一份丟掉時摧毀視窗。系統匣圖示這類服務各握一份，所以不會比視窗晚收掉。
/// 只能在建立它的執行緒上用（不是 `Send`）；別的執行緒用 [`HiddenWindow::poster`]。
#[derive(Clone)]
pub struct HiddenWindow(Rc<OwnedWindow>);

struct OwnedWindow {
    handle: WindowHandle,
    state: Rc<WindowState>,
}

/// 視窗程序用的狀態。視窗自己也握著一份（`GWLP_USERDATA`），到 `WM_NCDESTROY` 才放掉。
struct WindowState {
    handlers: RefCell<Vec<(u64, Handler)>>,
    next_handler: Cell<u64>,
    jobs: Arc<JobQueue>,
    on_error: Box<dyn Fn(CoreError)>,
}

impl HiddenWindow {
    /// 在 UI 執行緒上呼叫。
    ///
    /// `on_error`：訊息的處理常式或排進來的工作 panic 時呼叫，也在 UI 執行緒上。panic 不能穿過系統的回呼
    /// （`extern "system"`），那會讓整個行程結束，所以一律在視窗程序裡攔下。
    pub fn new(on_error: impl Fn(CoreError) + 'static) -> Result<Self> {
        register_class()?;
        let class = wide(CLASS_NAME);
        // 工具視窗加上不顯示：不會出現在工作列與 Alt+Tab。
        // SAFETY: 類別已經登記；字串以 0 結尾；其他指標是 null，表示沒有標題、父視窗、選單與參數。
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        let Some(handle) = WindowHandle::from_hwnd(window) else {
            return Err(os_error::last());
        };
        let state = Rc::new(WindowState {
            handlers: RefCell::default(),
            next_handler: Cell::default(),
            jobs: Arc::new(JobQueue::new(handle)),
            on_error: Box::new(on_error),
        });
        // 建立途中的訊息用預設處理就好，所以建好才接上狀態。
        // SAFETY: 視窗剛建好、屬於這個執行緒。這一份 `Rc` 交給視窗，由 WM_NCDESTROY 收回。
        unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, Rc::into_raw(state.clone()) as isize) };
        Ok(Self(Rc::new(OwnedWindow { handle, state })))
    }

    pub fn handle(&self) -> WindowHandle {
        self.0.handle
    }

    /// 處理常式裡停計時器用的：處理常式由視窗擁有，再握著視窗的話誰都不會放掉。
    pub(crate) fn timer_target(&self) -> TimerTarget {
        TimerTarget(self.0.handle)
    }

    /// 從任何執行緒把工作排進 UI 執行緒用的把手。
    pub fn poster(&self) -> UiPoster {
        UiPoster { jobs: self.0.state.jobs.clone() }
    }

    /// 加一個訊息處理常式，丟掉回傳值就移除。在 UI 執行緒上呼叫。
    ///
    /// 處理常式可能重入：它自己（或別的程式碼）開了選單、訊息框這類有自己訊息迴圈的東西時，訊息照樣會進來，
    /// 所以呼叫時不要借著 `RefCell`。
    pub fn subscribe(&self, handler: impl Fn(&Message) -> Option<isize> + 'static) -> Subscription {
        let state = &self.0.state;
        let id = state.next_handler.get();
        state.next_handler.set(id + 1);
        state.handlers.borrow_mut().push((id, Rc::new(handler)));
        Subscription { state: Rc::downgrade(state), id }
    }

    /// 同一個編號再設一次會重新計時。失敗（系統的計時器用完）時回錯誤。
    pub(crate) fn set_timer(&self, timer: usize, milliseconds: u32) -> Result<()> {
        // SAFETY: 視窗屬於這個執行緒；沒有回呼函式，時間到時收到 WM_TIMER。
        match unsafe { SetTimer(self.handle().hwnd(), timer, milliseconds, None) } {
            0 => Err(os_error::last()),
            _ => Ok(()),
        }
    }

    pub(crate) fn kill_timer(&self, timer: usize) {
        // SAFETY: 視窗屬於這個執行緒；沒有這個計時器時只會失敗。
        unsafe { KillTimer(self.handle().hwnd(), timer) };
    }
}

/// 只用來停掉計時器的視窗；視窗已經摧毀時沒有作用。
pub(crate) struct TimerTarget(WindowHandle);

impl TimerTarget {
    pub(crate) fn kill_timer(&self, timer: usize) {
        // SAFETY: 在視窗的處理常式裡呼叫，視窗屬於這個執行緒；沒有這個計時器時只會失敗。
        unsafe { KillTimer(self.0.hwnd(), timer) };
    }
}

impl Drop for OwnedWindow {
    fn drop(&mut self) {
        // SAFETY: 視窗由這裡擁有。這個型別不是 `Send`，所以一定在建立它的執行緒上。
        unsafe { DestroyWindow(self.handle.hwnd()) };
    }
}

/// 訊息處理常式的登記；丟掉時移除。
#[must_use = "丟掉就會移除處理常式"]
pub struct Subscription {
    state: Weak<WindowState>,
    id: u64,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(state) = self.state.upgrade() {
            let removed = {
                let mut handlers = state.handlers.borrow_mut();
                handlers.iter().position(|(id, _)| *id == self.id).map(|index| handlers.remove(index))
            };
            // 處理常式擁有的東西丟掉時可能又動到清單，所以等借用結束才丟。
            drop(removed);
        }
    }
}

impl WindowState {
    fn dispatch(&self, window: HWND, message: &Message) -> Option<isize> {
        match message.id {
            WAKE_MESSAGE => {
                self.wake(window);
                return Some(0);
            }
            WM_TIMER if message.wparam == WAKE_TIMER => {
                // SAFETY: 視窗屬於這個執行緒。
                unsafe { KillTimer(window, WAKE_TIMER) };
                self.run_next_job();
                return Some(0);
            }
            // 視窗由 App 自己收掉。別的程式（例如 taskkill）會對每個最上層視窗送 WM_CLOSE，預設處理會把視窗摧毀，
            // 系統匣圖示就沒有人回應了；要不要結束由主視窗決定。
            WM_CLOSE => return Some(0),
            _ => {}
        }

        // 先複製一份再呼叫：處理常式可能在執行中增減清單。已經移除的不再呼叫。
        let handlers = self.handlers.borrow().clone();
        handlers.iter().find_map(|(id, handler)| {
            let registered = self.handlers.borrow().iter().any(|(current, _)| current == id);
            if !registered {
                return None;
            }
            let mut result = None;
            self.guard(|| result = handler(message));
            result
        })
    }

    fn wake(&self, window: HWND) {
        // SAFETY: 參數保留，一定要是 null。
        if unsafe { InSendMessageEx(ptr::null()) } != ISMEX_NOSEND {
            // 別的執行緒因為佇列滿了改用送的（見 `JobQueue::wake`）：這時可能在任何一個系統呼叫裡面，
            // 用計時器回到訊息迴圈再執行。計時器也開不了就只好在這裡執行，總比不執行好。
            // SAFETY: 視窗屬於這個執行緒。
            if unsafe { SetTimer(window, WAKE_TIMER, USER_TIMER_MINIMUM, None) } != 0 {
                return;
            }
        }
        self.run_next_job();
    }

    fn run_next_job(&self) {
        if let Some(job) = self.jobs.take_next() {
            self.guard(job);
        }
    }

    /// 執行 `work`，panic 交給 `on_error`；`on_error` 自己也 panic 時沒有人可以通知了，只能放棄。
    fn guard(&self, work: impl FnOnce()) {
        let outcome = attempt(|| {
            work();
            Ok(())
        });
        if let Err(error) = outcome {
            let _ = attempt(|| {
                (self.on_error)(error);
                Ok(())
            });
        }
    }
}

fn register_class() -> Result<()> {
    /// 整個行程登記一次就好；失敗時記下錯誤碼。
    static REGISTERED: LazyLock<std::result::Result<(), u32>> = LazyLock::new(|| {
        let name = wide(CLASS_NAME);
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_procedure),
            // SAFETY: null 表示這個行程的 exe，不會失敗。
            hInstance: unsafe { GetModuleHandleW(ptr::null()) },
            lpszClassName: name.as_ptr(),
            ..Default::default()
        };
        // SAFETY: 結構填好了，類別名稱在呼叫期間有效（系統會複製一份）。
        if unsafe { RegisterClassExW(&class) } == 0 { Err(os_error::last_code()) } else { Ok(()) }
    });
    REGISTERED.map_err(os_error::from_code)
}

unsafe extern "system" fn window_procedure(window: HWND, id: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: 系統傳進來的視窗有效。
    let state = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const WindowState;
    if !state.is_null() {
        if id == WM_NCDESTROY {
            // 最後一則訊息：之後的訊息都用預設處理，收回視窗的那一份狀態。
            // SAFETY: 指標來自 `new` 的 `Rc::into_raw`，清掉之後不會再拿到，所以只收回這一次。
            let state = unsafe {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                Rc::from_raw(state)
            };
            // 丟掉還沒執行的工作時可能執行到它們的解構函式。
            state.guard(|| state.jobs.close());
        } else {
            // 處理途中視窗可能被摧毀（處理常式丟掉了最後一份 `HiddenWindow`），所以自己也握一份。
            // SAFETY: 指標來自 `Rc::into_raw`，視窗的那一份還在，計數至少是 1。
            let state = unsafe {
                Rc::increment_strong_count(state);
                Rc::from_raw(state)
            };
            if let Some(result) = state.dispatch(window, &Message { id, wparam, lparam }) {
                return result;
            }
        }
    }
    // SAFETY: 參數原樣轉給系統的預設處理。
    unsafe { DefWindowProcW(window, id, wparam, lparam) }
}

type Job = Box<dyn FnOnce() + Send>;

/// 把工作排進 UI 執行緒（C# 的 `Dispatcher.InvokeAsync`）。可以複製、可以從任何執行緒呼叫。
#[derive(Clone)]
pub struct UiPoster {
    jobs: Arc<JobQueue>,
}

impl UiPoster {
    /// 依呼叫的順序在 UI 執行緒上執行；就算已經在 UI 執行緒上也不會立刻執行。
    /// 視窗摧毀之後（程式正在結束）工作直接被丟掉，同 C#。
    pub fn post(&self, job: impl FnOnce() + Send + 'static) {
        self.jobs.push(Box::new(job));
    }
}

/// 排隊的工作。一次只有一則叫醒訊息在路上，每執行一件、還有剩才再送下一則：工作再多也不會塞滿訊息佇列；
/// 其中一件開了對話框（自己的訊息迴圈）時，後面的工作照樣會執行。
struct JobQueue {
    window: WindowHandle,
    waiting: Mutex<Waiting>,
}

#[derive(Default)]
struct Waiting {
    jobs: VecDeque<Job>,
    wake_sent: bool,
    closed: bool,
}

impl JobQueue {
    fn new(window: WindowHandle) -> Self {
        Self { window, waiting: Mutex::default() }
    }

    fn push(&self, job: Job) {
        let rejected = {
            let mut waiting = self.waiting.lock();
            if waiting.closed {
                Some(job)
            } else {
                waiting.jobs.push_back(job);
                if !waiting.wake_sent {
                    // 送不出去時留著工作，下一次 `push` 再試。
                    waiting.wake_sent = self.wake();
                }
                None
            }
        };
        // 丟掉工作可能執行任意程式碼（它擁有的東西），所以在鎖外面。
        drop(rejected);
    }

    /// 取下一件。還有剩就先送出下一則叫醒訊息再執行這一件。
    fn take_next(&self) -> Option<Job> {
        let mut waiting = self.waiting.lock();
        let job = waiting.jobs.pop_front();
        waiting.wake_sent = !waiting.jobs.is_empty() && self.wake();
        job
    }

    /// 視窗要摧毀了。
    fn close(&self) {
        let dropped = {
            let mut waiting = self.waiting.lock();
            waiting.closed = true;
            mem::take(&mut waiting.jobs)
        };
        drop(dropped);
    }

    /// 鎖著 `waiting` 時呼叫：`close` 之後不會再用到視窗，控制代碼不會指到後來別人建立的視窗。
    fn wake(&self) -> bool {
        let window = self.window.hwnd();
        // SAFETY: 視窗還在（見上）；訊息不帶指標。
        if unsafe { PostMessageW(window, WAKE_MESSAGE, 0, 0) } != 0 {
            return true;
        }
        // 佇列滿了（預設 10,000 則）：UI 執行緒卡住很久才會發生。計時器與「送」的訊息不佔佇列。
        // SAFETY: 同上；取執行緒編號沒有前提，行程編號不需要所以傳 null。
        unsafe {
            if GetWindowThreadProcessId(window, ptr::null_mut()) == GetCurrentThreadId() {
                SetTimer(window, WAKE_TIMER, USER_TIMER_MINIMUM, None) != 0
            } else {
                // 對別的執行緒的視窗不會等它處理完。
                SendNotifyMessageW(window, WAKE_MESSAGE, 0, 0) != 0
            }
        }
    }
}

#[cfg(test)]
mod tests;
