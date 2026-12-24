//! 測試桌面功能用的輔助。
//!
//! 會顯示視窗、開選單、改前景視窗的測試都在自己建立的桌面（`CreateDesktopW`）上跑：那個桌面從來不會切換到螢幕上，
//! 使用電腦的人看不到、焦點不會被搶走，也碰不到正在跑的 App。上面沒有工作列，需要時由 [`FakeTaskbar`] 假裝。

#[cfg(feature = "test-desktop")]
pub mod ui_automation;

use std::cell::RefCell;
use std::ops::Deref;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows_sys::Win32::Foundation::{FILETIME, GENERIC_ALL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, CreateDesktopW, SetThreadDesktop};
use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows_sys::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources, GetProcessHandleCount, GetProcessTimes,
};
use windows_sys::Win32::UI::Input::Ime::{ImmAssociateContext, ImmCreateContext};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    IsWindowEnabled, MAPVK_VK_TO_VSC, MapVirtualKeyW, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_INSERT, VK_PRIOR, VK_RETURN,
};
use windows_sys::Win32::UI::Shell::{ABE_LEFT, ABM_GETAUTOHIDEBAREX, NIM_ADD, NIM_DELETE, NIN_SELECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, DispatchMessageW, FLASHW_STOP, FLASHWINFO,
    FindWindowW, FlashWindowEx, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GWLP_USERDATA, GetWindow, GetWindowLongPtrW, HMENU,
    HTCAPTION, MINMAXINFO, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostMessageW, QS_ALLINPUT,
    RegisterClassExW, SC_MOVE, SendMessageW, SetWindowLongPtrW, TranslateMessage, USER_DEFAULT_SCREEN_DPI,
    WINDOW_STYLE, WM_CLOSE, WM_COPYDATA, WM_DPICHANGED, WM_ENDSESSION, WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP,
    WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCACTIVATE, WM_NCHITTEST, WM_NCLBUTTONDBLCLK,
    WM_QUERYENDSESSION, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETFOCUS, WM_SYSCOMMAND, WNDCLASSEXW, WNDPROC, WS_EX_TOPMOST,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
};

use crate::custom_frame::FramePart;
use crate::hidden_window::HiddenWindow;
use crate::wide::{until_nul, wide};
use crate::window_control;
use crate::window_handle::WindowHandle;

/// 防止測試卡住的上限，遠大於實際需要的時間。
const GENEROUS: Duration = Duration::from_secs(20);

/// 測試最久可以跑多久。有兩種情形會停在 Windows 裡回不來（2026-12-24 都遇過）：螢幕保護程式在跑的時候 DWM 停止更新，
/// 縮到最小與最大化的 `ShowWindow` 要等到它結束；以及 [`on_private_desktop`] 寫的那一種。沒有上限的話，只看得到測試一直不結束。
/// 最久的測試（報讀軟體、記憶體不夠）自己的上限是兩分鐘，要比它長。
const STUCK: Duration = Duration::from_secs(300);

/// 多久看一次測試跑完了沒有。
const CHECK_INTERVAL: Duration = Duration::from_millis(5);

/// 在新的桌面上、新的執行緒裡跑 `test`；裡面的 panic 照樣讓測試失敗。同一個行程裡一次只跑一個，其他的排隊。
pub fn on_private_desktop(test: impl FnOnce() + Send + 'static) {
    on_private_desktop_for(STUCK, test);
}

/// 同 [`on_private_desktop`]，自己決定最久可以跑多久。
pub fn on_private_desktop_for(limit: Duration, test: impl FnOnce() + Send + 'static) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    /// 好幾個桌面同時關掉最後一個視窗時，Windows 的文字輸入服務（msctfmonitor）偶爾漏掉結束的通知：它的執行緒一直空轉，
    /// `DestroyWindow` 永遠不回來，整個測試就卡住。
    /// 2026-12-24 用八條執行緒反覆開關：約 8,000 個桌面卡住 1 次；一個一個來，6,400 個都沒有。
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _alone = ONE_AT_A_TIME.lock();
    let name = format!("iigy-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let name = wide(&name);
    // SAFETY: 名稱以 0 結尾；其他參數是 null 或 0，表示用預設值。
    let desktop =
        unsafe { CreateDesktopW(name.as_ptr(), ptr::null(), ptr::null(), 0, GENERIC_ALL, ptr::null()) } as isize;
    assert_ne!(desktop, 0, "{}", crate::os_error::last());
    let running = thread::spawn(move || {
        // SAFETY: 這個執行緒還沒有建立任何視窗，控制代碼有效。
        assert_ne!(unsafe { SetThreadDesktop(desktop as _) }, 0, "{}", crate::os_error::last());
        test();
    });
    let started = Instant::now();
    while !running.is_finished() {
        // 那條執行緒停在系統裡，沒有辦法叫它結束；桌面也不能關。行程結束時一起消失。
        assert!(started.elapsed() < limit, "停在 Windows 裡回不來：螢幕保護程式在跑嗎？不是的話重跑一次（見 `STUCK`）");
        thread::sleep(CHECK_INTERVAL);
    }
    let outcome = running.join();
    // SAFETY: 使用它的執行緒已經結束。
    unsafe { CloseDesktop(desktop as _) };
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

/// 處理常式與工作裡的錯誤（包括 `assert!` 失敗）都會讓測試失敗的隱藏視窗：panic 不會穿過視窗程序，所以記下來，丟掉時才檢查。
pub struct TestHiddenWindow {
    window: HiddenWindow,
    errors: Recorder,
}

pub fn hidden_window() -> TestHiddenWindow {
    let errors = Recorder::default();
    let recorded = errors.clone();
    let window = HiddenWindow::new(move |error| recorded.push(error.to_string())).unwrap();
    TestHiddenWindow { window, errors }
}

impl Deref for TestHiddenWindow {
    type Target = HiddenWindow;

    fn deref(&self) -> &HiddenWindow {
        &self.window
    }
}

impl Drop for TestHiddenWindow {
    fn drop(&mut self) {
        if !thread::panicking() {
            assert_eq!(self.errors.take(), [""; 0], "處理常式或工作裡的錯誤");
        }
    }
}

/// 處理一則排隊的訊息；沒有時回 `false`。
pub fn pump_one() -> bool {
    let mut message = MSG::default();
    // SAFETY: 指標指向有效的區域變數；null 表示這個執行緒的所有視窗。
    unsafe {
        if PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_REMOVE) == 0 {
            return false;
        }
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }
    true
}

/// 處理訊息直到 `done` 成立。
pub fn pump_until(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < GENEROUS, "等不到：{what}");
        if !pump_one() {
            /// 沒有訊息時最多睡這麼久（毫秒），再看一次條件。
            const STEP: u32 = 10;
            // SAFETY: 沒有要等的物件，數量是 0。
            unsafe { MsgWaitForMultipleObjects(0, ptr::null(), 0, STEP, QS_ALLINPUT) };
        }
    }
}

/// 記下回呼收到的東西。
#[derive(Clone, Default)]
pub struct Recorder(Rc<RefCell<Vec<String>>>);

impl Recorder {
    pub fn push(&self, text: impl Into<String>) {
        self.0.borrow_mut().push(text.into());
    }

    /// 取走目前為止的內容。
    pub fn take(&self) -> Vec<String> {
        self.0.take()
    }

    pub fn len(&self) -> usize {
        self.0.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.borrow().is_empty()
    }
}

/// 一般的視窗，丟掉時摧毀。
pub struct TestWindow(pub WindowHandle);

impl TestWindow {
    pub fn new(class: &str, style: WINDOW_STYLE) -> Self {
        Self::with_procedure(class, style, Some(DefWindowProcW))
    }

    fn with_procedure(class: &str, style: WINDOW_STYLE, procedure: WNDPROC) -> Self {
        const SIDE: i32 = 200;
        let class = wide(class);
        let description = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: procedure,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        // SAFETY: 結構與字串在呼叫期間有效；同名的類別已經登記過時只會失敗，用原本的。
        let window = unsafe {
            RegisterClassExW(&description);
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                style,
                0,
                0,
                SIDE,
                SIDE,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        Self(WindowHandle::from_hwnd(window).expect("a window"))
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        // SAFETY: 由這個執行緒建立。
        unsafe { DestroyWindow(self.0.hwnd()) };
    }
}

/// [`TrayCall::message`]：圖示從系統匣拿掉了。
pub const ICON_REMOVED: u32 = NIM_DELETE;

/// 收到的一次 `Shell_NotifyIcon`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayCall {
    pub message: u32,
    pub window: isize,
    pub id: u32,
    pub flags: u32,
    pub callback: u32,
    pub icon: u32,
    pub tooltip: String,
    pub version: u32,
}

/// 假的工作列：`Shell_NotifyIcon` 用視窗類別名稱找工作列，把內容用 WM_COPYDATA 送過去。
/// 沒有公開的規格，但替代 shell 的程式都靠它，多年沒變過；只有測試用到。
pub struct FakeTaskbar {
    window: TestWindow,
    state: Box<TaskbarState>,
}

struct TaskbarState {
    accept: Box<dyn Fn(u32) -> bool>,
    calls: RefCell<Vec<TrayCall>>,
    /// 假裝哪幾邊有自動隱藏的工作列（ABE_LEFT 等）。
    hidden_edges: RefCell<Vec<u32>>,
}

impl FakeTaskbar {
    /// `accept` 依訊息種類（NIM_ADD 等）決定成功或失敗。
    pub fn new(accept: impl Fn(u32) -> bool + 'static) -> Self {
        let window = TestWindow::with_procedure("Shell_TrayWnd", 0, Some(taskbar_procedure));
        let state = Box::new(TaskbarState {
            accept: Box::new(accept),
            calls: RefCell::default(),
            hidden_edges: RefCell::default(),
        });
        // SAFETY: 視窗屬於這個執行緒；`state` 和視窗一起丟掉，位址不會變。
        unsafe { SetWindowLongPtrW(window.0.hwnd(), GWLP_USERDATA, (&raw const *state) as isize) };
        Self { window, state }
    }

    pub fn take(&self) -> Vec<TrayCall> {
        self.state.calls.take()
    }

    /// 假裝工作列靠左，而且自動隱藏。
    pub fn hide_at_left(&self) {
        self.state.hidden_edges.borrow_mut().push(ABE_LEFT);
    }
}

impl Drop for FakeTaskbar {
    fn drop(&mut self) {
        // SAFETY: 視窗屬於這個執行緒。
        unsafe { SetWindowLongPtrW(self.window.0.hwnd(), GWLP_USERDATA, 0) };
    }
}

unsafe extern "system" fn taskbar_procedure(window: HWND, id: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    /// COPYDATASTRUCT.dwData：這是 SHAppBarMessage 或 Shell_NotifyIcon 的資料。
    const APP_BAR_DATA: usize = 0;
    const TRAY_DATA: usize = 1;
    // SAFETY: 是 0，或 `FakeTaskbar` 還握著的 `TaskbarState`。
    let state = unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const TaskbarState).as_ref() };
    if let Some(state) = state
        && id == WM_COPYDATA
    {
        // SAFETY: WM_COPYDATA 的 `lParam` 一定指向這個結構，內容在處理期間有效。
        let copy = unsafe { &*(lparam as *const COPYDATASTRUCT) };
        // SAFETY: 同上，長度由系統給。
        let data = unsafe { std::slice::from_raw_parts(copy.lpData.cast::<u8>(), copy.cbData as usize) };
        if copy.dwData == APP_BAR_DATA {
            // 有的話回那一邊的工作列是哪個視窗，沒有是 0。
            let edge = asked_auto_hide_edge(data);
            let hidden = edge.is_some_and(|edge| state.hidden_edges.borrow().contains(&edge));
            return if hidden { window as LRESULT } else { 0 };
        }
        if copy.dwData == TRAY_DATA {
            let call = parse_tray_call(data);
            let accepted = (state.accept)(call.message);
            state.calls.borrow_mut().push(call);
            return LRESULT::from(accepted);
        }
    }
    // SAFETY: 參數原樣轉給系統的預設處理。
    unsafe { DefWindowProcW(window, id, wparam, lparam) }
}

/// 問的是「這一邊有沒有自動隱藏的工作列」時，是哪一邊。內容是固定格式的 APPBARDATA（控制代碼 4、`lParam` 8 個位元組），
/// 後面接著訊息編號。
fn asked_auto_hide_edge(data: &[u8]) -> Option<u32> {
    const EDGE_AT: usize = 12;
    const MESSAGE_AT: usize = 40;
    let word = |at: usize| Some(u32::from_le_bytes(*data.get(at..)?.first_chunk()?));
    (word(MESSAGE_AT)? == ABM_GETAUTOHIDEBAREX).then(|| word(EDGE_AT)).flatten()
}

/// 開頭是識別碼與訊息種類，之後是 32 位元格式的 NOTIFYICONDATAW。
fn parse_tray_call(data: &[u8]) -> TrayCall {
    let word = |at: usize| u32::from_le_bytes(*data[at..].first_chunk().unwrap());
    const DATA: usize = 8;
    const TIP: usize = DATA + 24;
    const TIP_LENGTH: usize = 128;
    const INFO_LENGTH: usize = 256;
    const VERSION: usize = TIP + TIP_LENGTH * 2 + 8 + INFO_LENGTH * 2;
    let (tip, _) = data[TIP..TIP + TIP_LENGTH * 2].as_chunks();
    let tip: Vec<u16> = tip.iter().map(|unit| u16::from_le_bytes(*unit)).collect();
    TrayCall {
        message: word(4),
        window: word(DATA + 4).cast_signed() as isize,
        id: word(DATA + 8),
        flags: word(DATA + 12),
        callback: word(DATA + 16),
        icon: word(DATA + 20),
        tooltip: until_nul(&tip),
        version: word(VERSION),
    }
}

impl FakeTaskbar {
    /// 使用者按一下已經加入的圖示（第 4 版的通知）。
    pub fn click_icon(&self) {
        let added = self.state.calls.borrow().iter().find(|call| call.message == NIM_ADD).cloned().expect("an icon");
        let window = added.window as HWND;
        // 高 16 位元是圖示編號，低 16 位元是通知的種類。
        let notification = (added.id << 16) | NIN_SELECT;
        // SAFETY: 視窗屬於這個執行緒，訊息不帶指標。
        unsafe { PostMessageW(window, added.callback, 0, notification as isize) };
    }
}

/// 這個桌面上類別名稱是 `class` 的視窗。
pub fn find_window(class: &str) -> Option<WindowHandle> {
    let class = wide(class);
    // SAFETY: 字串以 0 結尾；null 表示不看標題。
    WindowHandle::from_hwnd(unsafe { FindWindowW(class.as_ptr(), ptr::null()) })
}

/// 使用者按 Alt+F4，或別的程式要關掉它。
pub fn post_close(window: WindowHandle) {
    // SAFETY: 訊息不帶指標；視窗不在時只會失敗。
    unsafe { PostMessageW(window.hwnd(), WM_CLOSE, 0, 0) };
}

/// 讓這個視窗有輸入法。測試桌面上沒有預設的那一個，所以另外建立一個；做不到時回 `false`。
pub fn attach_input_method(window: WindowHandle) -> bool {
    // SAFETY: 沒有前提；建立不了時是 null，交給視窗之後由它使用，行程結束時一起收掉。
    unsafe {
        let context = ImmCreateContext();
        if context.is_null() {
            return false;
        }
        ImmAssociateContext(window.hwnd(), context);
    }
    crate::input_method::is_enabled(window)
}

/// 按一下 Esc。
pub fn press_escape(window: WindowHandle) {
    press_key(window, VK_ESCAPE);
}

pub fn press_enter(window: WindowHandle) {
    press_key(window, VK_RETURN);
}

/// 按一下這個鍵（`VK_…`；數字與字母是大寫的 ASCII）。
pub fn press_key(window: WindowHandle, key: u16) {
    /// 掃描碼在訊息的位元 16 到 23；位元 24 是「延伸鍵」（方向鍵等，不是數字鍵盤上的那一個）；「放開」是最上面兩個位元。
    const SCAN_CODE_AT: u32 = 16;
    const EXTENDED: isize = 1 << 24;
    const RELEASED: isize = 0xC000_0000;
    // SAFETY: 沒有前提。
    let scan_code = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC) };
    let details = (scan_code as isize) << SCAN_CODE_AT | if is_extended(key) { EXTENDED } else { 0 } | 1;
    // SAFETY: 同上。
    unsafe {
        PostMessageW(window.hwnd(), WM_KEYDOWN, usize::from(key), details);
        PostMessageW(window.hwnd(), WM_KEYUP, usize::from(key), RELEASED | details);
    }
}

/// 鍵盤上另外有一組的導覽鍵：Page Up、Page Down、End、Home、四個方向鍵，以及 Insert、Delete。
fn is_extended(key: u16) -> bool {
    matches!(key, VK_PRIOR..=VK_DOWN | VK_INSERT | VK_DELETE)
}

/// 滑鼠移到這裡、按一下左鍵；座標是視窗裡的實際像素。
pub fn post_click(window: WindowHandle, x: i32, y: i32) {
    /// `MK_LBUTTON`。
    const HELD: usize = 1;
    post_button(window, x, y, [WM_LBUTTONDOWN, WM_LBUTTONUP], HELD);
}

/// 同上，右鍵。
pub fn post_right_click(window: WindowHandle, x: i32, y: i32) {
    /// `MK_RBUTTON`。
    const HELD: usize = 2;
    post_button(window, x, y, [WM_RBUTTONDOWN, WM_RBUTTONUP], HELD);
}

fn post_button(window: WindowHandle, x: i32, y: i32, [down, up]: [u32; 2], held: usize) {
    let position = ((y << 16) | (x & 0xFFFF)) as isize;
    // SAFETY: 同上。
    unsafe {
        PostMessageW(window.hwnd(), WM_MOUSEMOVE, 0, position);
        PostMessageW(window.hwnd(), down, held, position);
        PostMessageW(window.hwnd(), up, 0, position);
    }
}

/// 滑鼠在視窗的哪一部分（WM_NCHITTEST）；座標是看得到的範圍裡的實際像素。
pub fn part_at(window: WindowHandle, x: i32, y: i32) -> Option<FramePart> {
    let area = window_control::client_bounds(window)?;
    let position = (((area.top + y) << 16) | ((area.left + x) & 0xFFFF)) as isize;
    // SAFETY: 訊息不帶指標；視窗不在時回 0。
    let answer = unsafe { SendMessageW(window.hwnd(), WM_NCHITTEST, 0, position) } as u32;
    FramePart::ALL.into_iter().find(|part| part.hit_test() == answer)
}

/// 從邊緣縮放時最小能縮到多小（WM_GETMINMAXINFO）。
pub fn minimum_size(window: WindowHandle) -> (i32, i32) {
    let mut info = MINMAXINFO::default();
    // SAFETY: 這則訊息的 `lParam` 要指向 MINMAXINFO，處理完就返回。
    unsafe { SendMessageW(window.hwnd(), WM_GETMINMAXINFO, 0, (&raw mut info) as isize) };
    (info.ptMinTrackSize.x, info.ptMinTrackSize.y)
}

/// 在標題列按兩下。
pub fn post_caption_double_click(window: WindowHandle) {
    // SAFETY: 訊息不帶指標；視窗不在時只會失敗。
    unsafe { PostMessageW(window.hwnd(), WM_NCLBUTTONDBLCLK, HTCAPTION as usize, 0) };
}

/// 變成（或不再是）用中的視窗：看不到的桌面永遠不在前景，Windows 不會自己送這幾則。
pub fn post_activation(window: WindowHandle, active: bool) {
    let focus = if active { WM_SETFOCUS } else { WM_KILLFOCUS };
    // SAFETY: 訊息不帶指標；視窗不在時只會失敗。
    unsafe {
        PostMessageW(window.hwnd(), WM_NCACTIVATE, usize::from(active), 0);
        PostMessageW(window.hwnd(), focus, 0, 0);
    }
}

/// 像移到縮放比例不同的螢幕（或使用者改了縮放）一樣：Windows 建議的大小是照比例放大的，左上角不變。
/// 只有這則訊息：`GetDpiForWindow` 還是真的螢幕的，所以滑鼠範圍的換算沒有測到。
/// `from` 是現在的比例（1.0 是 100%）。
pub fn change_dpi(window: WindowHandle, from: f64, dpi: u32) {
    /// 水平與垂直的 DPI 各占 16 位元。
    const AXIS_BITS: u32 = 16;
    let Some(bounds) = window_control::bounds(window) else { return };
    let ratio = f64::from(dpi) / f64::from(USER_DEFAULT_SCREEN_DPI) / from;
    let scaled = |length: i32| (f64::from(length) * ratio).round() as i32;
    let suggested = RECT {
        left: bounds.left,
        top: bounds.top,
        right: bounds.left + scaled(bounds.width()),
        bottom: bounds.top + scaled(bounds.height()),
    };
    let both = dpi as usize;
    // SAFETY: 這則訊息的 `lParam` 要指向建議的範圍，處理完就返回。
    unsafe { SendMessageW(window.hwnd(), WM_DPICHANGED, both << AXIS_BITS | both, (&raw const suggested) as isize) };
}

/// 看不到的桌面拿不到前景，Windows 改成讓視窗閃幾秒，用中的狀態跟著開開關關；停下來，之後用 [`post_activation`] 決定。
pub fn stop_flashing(window: WindowHandle) {
    let flash = FLASHWINFO {
        cbSize: size_of::<FLASHWINFO>() as u32,
        hwnd: window.hwnd(),
        dwFlags: FLASHW_STOP,
        uCount: 0,
        dwTimeout: 0,
    };
    // SAFETY: 結構在呼叫期間有效；視窗不在時只會失敗。
    unsafe { FlashWindowEx(&flash) };
}

/// Windows 正在登出：先問能不能結束，再說真的要結束。返回時收尾已經做完。
pub fn end_session(window: WindowHandle) {
    // SAFETY: 訊息不帶指標；視窗不在時回 0。
    unsafe {
        assert_eq!(SendMessageW(window.hwnd(), WM_QUERYENDSESSION, 0, 0), 1, "不擋登出");
        SendMessageW(window.hwnd(), WM_ENDSESSION, 1, 0);
    }
}

/// 使用者抓著標題列：在系統自己的移動迴圈裡，到 [`press_escape`] 為止。
///
/// 盡快放開：這段期間，使用者在自己桌面上的滑鼠訊息也送到這個視窗（2026-12-24 從訊息紀錄看到的），
/// 他點一下，移動就提早結束。
pub fn start_moving(window: WindowHandle) {
    // SAFETY: 訊息不帶指標；視窗不在時只會失敗。
    unsafe { PostMessageW(window.hwnd(), WM_SYSCOMMAND, SC_MOVE as usize, 0) };
}

/// 視窗被摧毀了，不管是誰的：之後用它的系統呼叫都會失敗。
pub fn destroy(window: WindowHandle) {
    // SAFETY: 視窗屬於這個執行緒；已經不在時只會失敗。
    unsafe { DestroyWindow(window.hwnd()) };
}

/// 把這個行程能用的 USER 物件（視窗、選單）用完，丟掉時還回去：這期間建不了任何視窗。
pub struct NoMoreWindows(Vec<HMENU>);

impl NoMoreWindows {
    pub fn begin() -> Self {
        // SAFETY: 沒有前提；用完了就是 null。
        let menus = std::iter::from_fn(|| Some(unsafe { CreateMenu() }).filter(|menu| !menu.is_null()));
        Self(menus.collect())
    }
}

impl Drop for NoMoreWindows {
    fn drop(&mut self) {
        for menu in &self.0 {
            // SAFETY: 由這裡建立，沒有接到任何視窗，只釋放這一次。
            unsafe { DestroyMenu(*menu) };
        }
    }
}

/// 這個行程只能再用一點點記憶體，丟掉時放開。沒有辦法離開 job，所以一個行程只用一次。
pub struct MemoryLimit(OwnedHandle);

impl MemoryLimit {
    /// 比現在再多 `extra` 位元組。
    pub fn begin(extra: usize) -> Self {
        // SAFETY: 兩個指標都可以是 null；剛剛成功取得的控制代碼由這裡擁有。目前行程的虛擬控制代碼一直有效。
        let limit = unsafe {
            let job = CreateJobObjectW(ptr::null(), ptr::null());
            assert!(!job.is_null(), "{}", crate::os_error::last());
            let job = OwnedHandle::from_raw_handle(job);
            assert_ne!(
                AssignProcessToJobObject(job.as_raw_handle(), GetCurrentProcess()),
                0,
                "{}",
                crate::os_error::last()
            );
            Self(job)
        };
        limit.set(JOB_OBJECT_LIMIT_PROCESS_MEMORY, resources().memory + extra);
        limit
    }

    fn set(&self, flags: JOB_OBJECT_LIMIT, memory: usize) {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION { ProcessMemoryLimit: memory, ..Default::default() };
        limits.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: `limits` 是這個資訊類別要的結構，長度就是它的大小。
        let set = unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        };
        assert_ne!(set, 0, "{}", crate::os_error::last());
    }
}

impl Drop for MemoryLimit {
    fn drop(&mut self) {
        self.set(0, 0);
    }
}

/// 這個行程目前用掉的東西，看有沒有越來越多。
#[derive(Clone, Copy, Debug)]
pub struct Resources {
    pub gdi: u32,
    pub user: u32,
    /// 核心物件的控制代碼。
    pub handles: u32,
    /// 私有位元組。
    pub memory: usize,
}

pub fn resources() -> Resources {
    let mut handles = 0;
    let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: 目前行程的虛擬控制代碼一直有效；指標指向有效的區域變數，大小就是它的大小（EX 版開頭和一般版相同）。
    unsafe {
        let process = GetCurrentProcess();
        assert_ne!(GetProcessHandleCount(process, &mut handles), 0);
        assert_ne!(K32GetProcessMemoryInfo(process, (&raw mut memory).cast(), size), 0);
        let [gdi, user] = [GR_GDIOBJECTS, GR_USEROBJECTS].map(|kind| GetGuiResources(process, kind));
        Resources { gdi, user, handles, memory: memory.PrivateUsage }
    }
}

/// 這個行程建立到現在過了多久，含載入 exe 的時間。
pub fn process_age() -> Duration {
    /// FILETIME 的單位是 100 奈秒。
    const NANOSECONDS_PER_TICK: u64 = 100;
    let [mut created, mut exited, mut kernel, mut user, mut now] = [FILETIME::default(); 5];
    // SAFETY: 目前行程的虛擬控制代碼一直有效；指標指向有效的區域變數。
    unsafe {
        assert_ne!(GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user), 0);
        GetSystemTimePreciseAsFileTime(&mut now);
    }
    let ticks = |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
    Duration::from_nanos(ticks(now).saturating_sub(ticks(created)) * NANOSECONDS_PER_TICK)
}

/// 能不能從工作列縮到最小、最大化、從邊緣縮放，以及有沒有系統選單（Alt+空白鍵）。
pub fn has_window_commands(window: WindowHandle) -> bool {
    const COMMANDS: u32 = WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_THICKFRAME | WS_SYSMENU;
    // SAFETY: 只查詢。
    unsafe { GetWindowLongPtrW(window.hwnd(), GWL_STYLE) as u32 & COMMANDS == COMMANDS }
}

/// 在其他視窗上面（提示視窗）。
pub fn is_topmost(window: WindowHandle) -> bool {
    // SAFETY: 只查詢。
    unsafe { GetWindowLongPtrW(window.hwnd(), GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0 }
}

/// 永遠在哪個視窗上面、跟著它縮小。
pub fn owner_of(window: WindowHandle) -> Option<WindowHandle> {
    // SAFETY: 只查詢。
    WindowHandle::from_hwnd(unsafe { GetWindow(window.hwnd(), GW_OWNER) })
}

pub fn is_enabled(window: WindowHandle) -> bool {
    // SAFETY: 只查詢。
    unsafe { IsWindowEnabled(window.hwnd()) != 0 }
}

/// 藏著（`window_control::set_cloaked`）；問不到時當成沒有。
pub fn is_cloaked(window: WindowHandle) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: 指標指向有效的區域變數，大小就是它的大小。
    unsafe {
        DwmGetWindowAttribute(
            window.hwnd(),
            DWMWA_CLOAKED.cast_unsigned(),
            (&raw mut cloaked).cast(),
            size_of_val(&cloaked) as u32,
        )
    };
    cloaked != 0
}
