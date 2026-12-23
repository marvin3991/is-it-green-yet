//! 測試桌面功能用的輔助。
//!
//! 會顯示視窗、開選單、改前景視窗的測試都在自己建立的桌面（`CreateDesktopW`）上跑：那個桌面從來不會切換到螢幕上，
//! 使用電腦的人看不到、焦點不會被搶走，也碰不到正在跑的 App。上面沒有工作列，需要時由 [`FakeTaskbar`] 假裝。

use std::cell::RefCell;
use std::ops::Deref;
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{GENERIC_ALL, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, CreateDesktopW, SetThreadDesktop};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    IsWindowEnabled, MAPVK_VK_TO_VSC, MapVirtualKeyW, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_INSERT, VK_PRIOR, VK_RETURN,
};
use windows_sys::Win32::UI::Shell::{NIM_ADD, NIN_SELECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GWL_EXSTYLE, GWL_STYLE,
    GWLP_USERDATA, GetWindowLongPtrW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostMessageW,
    QS_ALLINPUT, RegisterClassExW, SetWindowLongPtrW, TranslateMessage, WINDOW_STYLE, WM_CLOSE, WM_COPYDATA,
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WNDCLASSEXW, WNDPROC, WS_EX_TOPMOST,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
};

use crate::hidden_window::HiddenWindow;
use crate::wide::{until_nul, wide};
use crate::window_handle::WindowHandle;

/// 防止測試卡住的上限，遠大於實際需要的時間。
const GENEROUS: Duration = Duration::from_secs(20);

/// 在新的桌面上、新的執行緒裡跑 `test`；裡面的 panic 照樣讓測試失敗。
pub fn on_private_desktop(test: impl FnOnce() + Send + 'static) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = format!("iigy-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let name = wide(&name);
    // SAFETY: 名稱以 0 結尾；其他參數是 null 或 0，表示用預設值。
    let desktop =
        unsafe { CreateDesktopW(name.as_ptr(), ptr::null(), ptr::null(), 0, GENERIC_ALL, ptr::null()) } as isize;
    assert_ne!(desktop, 0, "{}", crate::os_error::last());
    let outcome = thread::spawn(move || {
        // SAFETY: 這個執行緒還沒有建立任何視窗，控制代碼有效。
        assert_ne!(unsafe { SetThreadDesktop(desktop as _) }, 0, "{}", crate::os_error::last());
        test();
    })
    .join();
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
}

impl FakeTaskbar {
    /// `accept` 依訊息種類（NIM_ADD 等）決定成功或失敗。
    pub fn new(accept: impl Fn(u32) -> bool + 'static) -> Self {
        let window = TestWindow::with_procedure("Shell_TrayWnd", 0, Some(taskbar_procedure));
        let state = Box::new(TaskbarState { accept: Box::new(accept), calls: RefCell::default() });
        // SAFETY: 視窗屬於這個執行緒；`state` 和視窗一起丟掉，位址不會變。
        unsafe { SetWindowLongPtrW(window.0.hwnd(), GWLP_USERDATA, (&raw const *state) as isize) };
        Self { window, state }
    }

    pub fn take(&self) -> Vec<TrayCall> {
        self.state.calls.take()
    }
}

impl Drop for FakeTaskbar {
    fn drop(&mut self) {
        // SAFETY: 視窗屬於這個執行緒。
        unsafe { SetWindowLongPtrW(self.window.0.hwnd(), GWLP_USERDATA, 0) };
    }
}

unsafe extern "system" fn taskbar_procedure(window: HWND, id: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    /// COPYDATASTRUCT.dwData：這是 Shell_NotifyIcon 的資料。
    const TRAY_DATA: usize = 1;
    // SAFETY: 是 0，或 `FakeTaskbar` 還握著的 `TaskbarState`。
    let state = unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const TaskbarState).as_ref() };
    if let Some(state) = state
        && id == WM_COPYDATA
    {
        // SAFETY: WM_COPYDATA 的 `lParam` 一定指向這個結構，內容在處理期間有效。
        let copy = unsafe { &*(lparam as *const COPYDATASTRUCT) };
        if copy.dwData == TRAY_DATA {
            // SAFETY: 同上，長度由系統給。
            let data = unsafe { std::slice::from_raw_parts(copy.lpData.cast::<u8>(), copy.cbData as usize) };
            let call = parse_tray_call(data);
            let accepted = (state.accept)(call.message);
            state.calls.borrow_mut().push(call);
            return LRESULT::from(accepted);
        }
    }
    // SAFETY: 參數原樣轉給系統的預設處理。
    unsafe { DefWindowProcW(window, id, wparam, lparam) }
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
    const LEFT_BUTTON: usize = 1;
    let position = ((y << 16) | (x & 0xFFFF)) as isize;
    // SAFETY: 同上。
    unsafe {
        PostMessageW(window.hwnd(), WM_MOUSEMOVE, 0, position);
        PostMessageW(window.hwnd(), WM_LBUTTONDOWN, LEFT_BUTTON, position);
        PostMessageW(window.hwnd(), WM_LBUTTONUP, 0, position);
    }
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
