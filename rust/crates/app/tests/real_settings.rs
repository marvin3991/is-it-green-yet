//! 設定頁在真的視窗裡（看不到的桌面上）：打字、輸入法、模態、授權對話框，以及驗證 PAT 途中關掉。
//!
//! 引擎是真的，GitHub 是假的。winit 一個行程只能開一次訊息迴圈，所以寫在一個測試裡。

#[path = "support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use iigy_app::app::App;
use iigy_app::events::Event;
use iigy_app::runtime::Runtime;
use iigy_app::startup;
use iigy_app::ui::{self, SettingsItem};
use iigy_core::models::AuthMode;
use iigy_core::time::TimeProvider;
use iigy_presenter::tray::TrayAction;
use iigy_presenter::window_navigator::DialogWindow;
use iigy_test_support::{FakeGitHub, Hold, TempWorkspace};
use iigy_win::display;
use iigy_win::test_desktop::{self, FakeTaskbar, on_private_desktop, press_escape, press_key};
use iigy_win::window_control::{self, ShowState};
use iigy_win::{SystemClock, WindowHandle, input_method};
use slint::Global;
use support::script::{Outcome, Script};
use support::{stage, world};

const RUNS: usize = 5;

/// 虛擬鍵碼。
const TAB: u16 = 0x09;
const ENTER: u16 = 0x0D;

fn main_window(app: &App) -> Option<WindowHandle> {
    app.ui.main.as_ref()?.window.as_ref()?.window.handle()
}

fn settings(app: &App) -> Option<WindowHandle> {
    app.ui.settings.as_ref()?.window.handle()
}

fn notices(app: &App) -> Option<WindowHandle> {
    app.ui.notices.as_ref()?.window.handle()
}

fn handle(runtime: &Runtime, of: fn(&App) -> Option<WindowHandle>) -> Option<WindowHandle> {
    runtime.with_app(|app| of(app)).flatten()
}

/// 顯示出來，而且是用中的視窗。
fn is_ready(runtime: &Runtime, of: fn(&App) -> Option<WindowHandle>) -> bool {
    handle(runtime, of).is_some_and(|window| {
        window_control::is_visible(window) && !test_desktop::is_cloaked(window) && window_control::is_active(window)
    })
}

fn open_settings(runtime: &Runtime) {
    runtime.send(Event::TrayMenuClosed(Some(TrayAction::OpenDialog(DialogWindow::Settings))));
}

/// 讀或改設定頁的畫面。
fn with_page<T>(runtime: &Runtime, work: impl FnOnce(&ui::SettingsDialog) -> T) -> Option<T> {
    runtime.with_app(|app| app.ui.settings.as_ref().map(|settings| work(settings.window.ui()))).flatten()
}

fn focused(runtime: &Runtime) -> Option<SettingsItem> {
    with_page(runtime, ui::SettingsDialog::get_focused)
}

fn pat(runtime: &Runtime) -> String {
    with_page(runtime, |page| ui::SettingsData::get(page).get_pat().into()).unwrap_or_default()
}

fn error_text(runtime: &Runtime) -> String {
    with_page(runtime, |page| ui::SettingsData::get(page).get_state().error.into()).unwrap_or_default()
}

/// 測試桌面上沒有輸入法，先給這個視窗一個，才看得出有沒有關掉。
fn give_input_method(runtime: &Runtime) {
    if !test_desktop::attach_input_method(handle(runtime, settings).unwrap()) {
        println!("這台電腦沒有輸入法，下一步等於沒有測");
    }
}

/// 擋住下一個「驗證 PAT」的請求，回答是 401。
#[derive(Clone)]
struct Verification {
    github: Arc<FakeGitHub>,
    held: Rc<RefCell<Option<Hold>>>,
}

impl Verification {
    fn expect(&self) {
        *self.held.borrow_mut() = Some(self.github.hold_path("/user"));
    }

    fn is_sent(&self) -> bool {
        self.held.borrow().as_ref().is_some_and(Hold::is_seen)
    }

    fn answer(&self) {
        self.held.borrow().as_ref().expect("a request").release();
    }
}

fn script(github: Arc<FakeGitHub>) -> Script {
    let first = Verification { github, held: Rc::default() };
    let (sent, answered, second, second_sent) = (first.clone(), first.clone(), first.clone(), first.clone());
    Script::default()
        .step("主視窗", |runtime| is_ready(runtime, main_window), open_settings)
        .step(
            "設定頁：預設的大小，焦點在視窗本身",
            |runtime| is_ready(runtime, settings),
            |runtime| {
                let window = handle(runtime, settings).unwrap();
                let bounds = window_control::bounds(window).unwrap();
                let scale = display::window_scale(window);
                let size = (f64::from(bounds.width()) / scale, f64::from(bounds.height()) / scale);
                assert_eq!(size, (720.0, 560.0));
                assert_eq!(focused(runtime), Some(SettingsItem::None));
                assert!(!test_desktop::is_enabled(handle(runtime, main_window).unwrap()));
                press_key(window, TAB);
                press_key(window, TAB);
            },
        )
        .step(
            "Tab 走到第一個選項；焦點捲動直接到位",
            |runtime| focused(runtime) == Some(SettingsItem::GhCli),
            |runtime| {
                with_page(runtime, |page| {
                    page.invoke_focus_item(SettingsItem::Notices, false);
                    // Slint 每次變成用中的視窗都重讀 Windows 的動畫設定；這裡還是不做動畫。
                    assert_eq!(page.get_scrolled(), 983.0);
                    page.invoke_focus_item(SettingsItem::Pat, false);
                });
                press_key(handle(runtime, settings).unwrap(), u16::from(b' '));
            },
        )
        .step(
            "空白鍵選了 PAT",
            |runtime| with_page(runtime, |page| ui::SettingsData::get(page).get_state().can_enter_pat) == Some(true),
            |runtime| {
                give_input_method(runtime);
                with_page(runtime, |page| page.invoke_focus_item(SettingsItem::PatBox, false));
            },
        )
        .step(
            "焦點進了 PAT 輸入框，輸入法就關掉",
            |runtime| !input_method::is_enabled(handle(runtime, settings).unwrap()),
            |runtime| {
                assert_eq!(focused(runtime), Some(SettingsItem::PatBox));
                give_input_method(runtime);
                // 輸入框的中間；沒有捲動時在 (300, 277)（邏輯像素）。
                let window = handle(runtime, settings).unwrap();
                let scale = display::window_scale(window);
                let y = 277.0 - f64::from(with_page(runtime, ui::SettingsDialog::get_scrolled).unwrap());
                test_desktop::post_click(window, (300.0 * scale) as i32, (y * scale) as i32);
            },
        )
        .step(
            "在同一個輸入框裡再點一下，輸入法還是關著",
            |runtime| !input_method::is_enabled(handle(runtime, settings).unwrap()),
            move |runtime| {
                first.github.override_error("/user", 401, "Bad credentials");
                first.expect();
                let window = handle(runtime, settings).unwrap();
                for key in b"1234" {
                    press_key(window, u16::from(*key));
                }
                press_key(window, ENTER);
            },
        )
        .step(
            "打字之後按 Enter：送出驗證，輸入框清空，焦點離開停用的輸入框",
            move |runtime| sent.is_sent() && focused(runtime) == Some(SettingsItem::None),
            move |runtime| {
                assert_eq!(pat(runtime), "");
                answered.answer();
            },
        )
        .step(
            "被拒之後焦點回到輸入框",
            |runtime| !error_text(runtime).is_empty(),
            |runtime| {
                assert_eq!(error_text(runtime), "PAT 無效或已過期（狀態碼 401），沒有儲存。");
                assert_eq!(focused(runtime), Some(SettingsItem::PatBox));
                with_page(runtime, |page| page.invoke_focus_item(SettingsItem::Notices, false));
                press_key(handle(runtime, settings).unwrap(), ENTER);
            },
        )
        .step(
            "授權對話框在設定頁上面，設定頁停用",
            |runtime| is_ready(runtime, notices),
            |runtime| {
                assert!(!test_desktop::is_enabled(handle(runtime, settings).unwrap()));
                press_escape(handle(runtime, notices).unwrap());
            },
        )
        .step(
            "關掉授權：回到設定頁，主視窗仍然停用",
            |runtime| handle(runtime, notices).is_none() && is_ready(runtime, settings),
            |runtime| {
                let window = handle(runtime, settings).unwrap();
                assert!(test_desktop::is_enabled(window));
                assert!(!test_desktop::is_enabled(handle(runtime, main_window).unwrap()));
                assert_eq!(focused(runtime), Some(SettingsItem::Notices));
                window_control::set_show_state(window, ShowState::Maximized);
                let monitor = display::monitor_of_window(window).unwrap();
                assert_eq!(window_control::client_bounds(window), Some(display::maximized_area(&monitor)));
            },
        )
        .step(
            "最大化之後再驗證一次，途中關掉視窗",
            |runtime| with_page(runtime, |page| ui::Chrome::get(page).get_maximized()) == Some(true),
            move |runtime| {
                second.expect();
                with_page(runtime, |page| page.invoke_focus_item(SettingsItem::PatBox, false));
                let window = handle(runtime, settings).unwrap();
                press_key(window, u16::from(b'5'));
                press_key(window, ENTER);
            },
        )
        .step(
            "還沒有回答就按 Alt+F4",
            move |_| second_sent.is_sent(),
            |runtime| test_desktop::post_close(handle(runtime, settings).unwrap()),
        )
        .step(
            "關掉了：什麼都沒存，主視窗恢復而且拿回焦點",
            |runtime| handle(runtime, settings).is_none() && is_ready(runtime, main_window),
            |runtime| {
                assert!(test_desktop::is_enabled(handle(runtime, main_window).unwrap()));
                let mode = runtime.with_app(|app| app.host.settings().auth_mode);
                assert_eq!(mode, Some(AuthMode::GhCli));
            },
        )
}

#[test]
fn 真的視窗裡的設定頁() {
    on_private_desktop(|| {
        let workspace = TempWorkspace::new();
        let time = Arc::new(SystemClock);
        let github = world::github(time.clone(), RUNS);
        let mut setup = stage::fake_setup("real-settings", &workspace, github.clone(), time.clone());
        setup.processes = Arc::new(world::SignedInGh);
        let _taskbar = FakeTaskbar::new(|_| true);
        let outcome: Rc<RefCell<Outcome>> = Rc::default();
        let ended = outcome.clone();
        startup::run_with(setup, time.utc_now(), |runtime| script(github).start(runtime, ended));

        let log = std::fs::read_to_string(workspace.paths().error_log_path()).unwrap_or_default();
        let outcome = outcome.borrow();
        assert_eq!(outcome.problem, None, "error.log：{log}");
        assert!(outcome.finished, "還沒做完就結束了；error.log：{log}");
        assert_eq!(log, "", "沒有任何錯誤");
    });
}
