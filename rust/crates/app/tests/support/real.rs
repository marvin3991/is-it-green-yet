//! 真的 App 的視窗：找得到、看得到、用滑鼠點。給 `tests/real_*.rs` 與 `tests/end_to_end.rs` 用，在看不到的桌面上跑。

use std::cell::RefCell;
use std::rc::Rc;

use i_slint_backend_testing::ElementHandle;
use iigy_app::app::App;
use iigy_app::events::Event;
use iigy_app::runtime::Runtime;
use iigy_app::setup::Setup;
use iigy_app::{startup, ui};
use iigy_presenter::tray::TrayAction;
use iigy_presenter::window_navigator::DialogWindow;
use iigy_win::WindowHandle;
use iigy_win::display::{self, Rect};
use iigy_win::test_desktop::{is_cloaked, post_click};
use iigy_win::window_control;
use slint::ComponentHandle;

use super::headless;
use super::script::{Outcome, Script};
use super::stage::row_count;

/// 哪一個視窗；沒開著時是 `None`。
pub type Which = fn(&App) -> Option<WindowHandle>;

pub fn main_window(app: &App) -> Option<WindowHandle> {
    app.ui.main.as_ref()?.window.as_ref()?.window.handle()
}

pub fn settings(app: &App) -> Option<WindowHandle> {
    app.ui.settings.as_ref()?.window.handle()
}

pub fn repo_manager(app: &App) -> Option<WindowHandle> {
    app.ui.repo_manager.as_ref()?.window.handle()
}

pub fn confirm(app: &App) -> Option<WindowHandle> {
    app.ui.confirm.as_ref()?.window.handle()
}

pub fn error(app: &App) -> Option<WindowHandle> {
    app.ui.error.as_ref()?.window.handle()
}

pub fn notices(app: &App) -> Option<WindowHandle> {
    app.ui.notices.as_ref()?.window.handle()
}

pub fn toast(app: &App) -> Option<WindowHandle> {
    app.ui.toast.as_ref()?.window.as_ref()?.window.handle()
}

/// 主視窗的元件；收在系統匣時是 `None`。
pub fn main_ui(runtime: &Runtime) -> Option<ui::MainWindow> {
    let main = |app: &mut App| Some(app.ui.main.as_ref()?.window.as_ref()?.window.ui().clone_strong());
    runtime.with_app(main).flatten()
}

/// 清單有幾筆；主視窗沒開著時是 0。
pub fn rows(runtime: &Runtime) -> usize {
    main_ui(runtime).map_or(0, |ui| row_count(&ui))
}

pub fn handle(runtime: &Runtime, which: Which) -> Option<WindowHandle> {
    runtime.with_app(|app| which(app)).flatten()
}

pub fn open(runtime: &Runtime, which: Which) -> WindowHandle {
    handle(runtime, which).expect("an open window")
}

/// 已經露出來的視窗：顯示而且畫好了。
pub fn visible(runtime: &Runtime, which: Which) -> Option<WindowHandle> {
    handle(runtime, which).filter(|window| window_control::is_visible(*window) && !is_cloaked(*window))
}

pub fn shown(which: Which) -> impl Fn(&Runtime) -> bool {
    move |runtime| visible(runtime, which).is_some()
}

pub fn gone(which: Which) -> impl Fn(&Runtime) -> bool {
    move |runtime| handle(runtime, which).is_none()
}

pub fn bounds(window: WindowHandle) -> Rect {
    window_control::bounds(window).expect("an open window")
}

pub fn center(area: Rect) -> (i32, i32) {
    ((area.left + area.right) / 2, (area.top + area.bottom) / 2)
}

/// 邏輯像素換成這個視窗的實際像素。
pub fn pixels(window: WindowHandle, length: f64) -> i32 {
    (length * display::window_scale(window)).round() as i32
}

/// 用滑鼠點這個元件的中心。
pub fn click_element(window: WindowHandle, element: &ElementHandle) {
    let (x, y) = headless::center(element);
    post_click(window, pixels(window, x.into()), pixels(window, y.into()));
}

/// 用滑鼠點報讀名稱是 `label` 的元件。
pub fn click_label(window: WindowHandle, ui: &impl ComponentHandle, label: &str) {
    click_element(window, &headless::find(ui, label));
}

/// 像在系統匣的選單裡選的一樣。
pub fn tray(runtime: &Runtime, action: TrayAction) {
    runtime.send(Event::TrayMenuClosed(Some(action)));
}

pub fn open_dialog(runtime: &Runtime, window: DialogWindow) {
    tray(runtime, TrayAction::OpenDialog(window));
}

/// 從啟動跑到步驟全部做完、程式結束；有一步沒做到就失敗。回傳 error.log 的內容。
pub fn run(setup: Setup, script: impl FnOnce(&Rc<Runtime>) -> Script) -> String {
    let (time, error_log) = (setup.time.clone(), setup.paths.error_log_path());
    let outcome: Rc<RefCell<Outcome>> = Rc::default();
    let ended = outcome.clone();
    startup::run_with(setup, time.utc_now(), |runtime| script(runtime).start(runtime, ended));
    let log = std::fs::read_to_string(error_log).unwrap_or_default();
    let outcome = outcome.borrow();
    assert_eq!(outcome.problem, None, "error.log：{log}");
    assert!(outcome.finished, "還沒做完就結束了；error.log：{log}");
    log
}
