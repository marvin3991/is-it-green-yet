//! 真的 `App`，沒有視窗也沒有引擎：滑鼠與鍵盤 → 事件 → `App::handle` → 畫面邏輯 → 畫面，走的都是正式的程式。
//!
//! 快照由測試給。要離開程式的動作（開瀏覽器、開資料夾）只記下來，不執行。

use std::cell::{Ref, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use iigy_app::app::App;
use iigy_app::events::{Event, Events};
use iigy_app::outside::Outside;
use iigy_app::shell::Ui;
use iigy_app::ui;
use iigy_app::windows::Main;
use iigy_core::engine::MonitorSnapshot;
use iigy_core::http::TransportError;
use iigy_core::localization::AppLanguage;
use iigy_core::models::AppSettings;
use iigy_presenter::app_startup::APP_TITLE;
use iigy_presenter::main_window::MainWindow;
use iigy_presenter::unhandled_error_reporter::AppErrors;
use iigy_test_support::{FakeHttp, ManualClock};
use slint::platform::Key;
use slint::private_unstable_api::re_exports::WindowInner;
use slint::{ComponentHandle, SharedString};

use super::headless;
use super::stage::{HostStage, fake_setup};

pub struct AppStage {
    app: Rc<RefCell<App>>,
    events: Events,
    pub clock: Arc<ManualClock>,
    /// 到目前為止要離開程式做的事。
    outside: RefCell<Vec<Outside>>,
    size: (f32, f32),
    // 最後才刪資料夾。
    _workspace: iigy_test_support::TempWorkspace,
}

impl AppStage {
    /// 主視窗已經開著，`width` × `height` 是邏輯像素；`snapshot` 在換好語言之後才呼叫。
    pub fn showing(
        language: AppLanguage,
        settings: impl FnOnce(&mut AppSettings),
        snapshot: impl FnOnce() -> Option<MonitorSnapshot>,
        width: f32,
        height: f32,
    ) -> Self {
        let HostStage { host, clock, workspace, .. } = HostStage::new(language, settings);
        let offline = FakeHttp::new(|_| Err(TransportError::new("offline")));
        let setup = fake_setup("app-stage", workspace.paths(), offline, clock.clone());
        let mut ui = Ui::new(setup).expect("a hidden window");
        let events = ui.events.clone();
        let mut main = Main::new(&host, ui.hidden_window(), &events, APP_TITLE);
        main.logic.set_tray_available(true);
        ui.main = Some(main);
        let errors = AppErrors::new(host.paths().error_log_path(), host.redactor().clone());
        let app = Rc::new(RefCell::new(App::new(host, errors, ui)));

        let weak = Rc::downgrade(&app);
        events.set_key_handler(move |window, press| {
            let app = weak.upgrade();
            app.is_some_and(|app| app.borrow_mut().key_down(window, press))
        });
        let stage =
            Self { app, events, clock, outside: RefCell::default(), size: (width, height), _workspace: workspace };
        if let Some(snapshot) = snapshot() {
            stage.publish(snapshot);
        }
        stage.open();
        stage
    }

    /// 叫出主視窗（系統匣、重複啟動）。
    pub fn open(&self) {
        self.events.send(Event::OpenMainWindow);
        self.settle();
        headless::show(&self.ui(), self.size.0, self.size.1);
        self.settle();
    }

    /// 排一個事件，像系統或視窗送來的一樣，然後處理完。
    pub fn send(&self, event: Event) {
        self.events.send(event);
        self.settle();
    }

    /// 按一下鍵盤，然後處理完。
    pub fn press_with(&self, modifiers: &[Key], text: impl Into<SharedString>) {
        let ui = self.ui();
        // 有焦點的元件不見了時，真的視窗會先把焦點放回視窗本身（`AppWindow` 裡接 winit 的那一段）。
        if WindowInner::from_pub(ui.window()).focus_item.borrow().upgrade().is_none() {
            ui.invoke_take_focus();
        }
        headless::press_with(&ui, modifiers, text);
        self.settle();
    }

    /// 還沒處理的事件；取走之後 App 就看不到了。
    pub fn take_events(&self) -> Vec<Event> {
        self.events.take()
    }

    /// 引擎給了新的快照。
    pub fn publish(&self, snapshot: MonitorSnapshot) {
        self.with(|app| {
            let main = app.ui.main.as_mut().expect("the main window");
            main.logic.on_snapshot(&app.host, Arc::new(snapshot));
        });
    }

    /// 處理到沒有事件、畫面也穩定了為止。
    pub fn settle(&self) {
        loop {
            headless::settle();
            let events = self.events.take();
            if events.is_empty() {
                return;
            }
            for event in events {
                let outside = self.app.borrow_mut().handle(event);
                self.outside.borrow_mut().extend(outside);
            }
        }
    }

    /// 直接改 App 的狀態，然後重畫。
    pub fn with<T>(&self, change: impl FnOnce(&mut App) -> T) -> T {
        let result = change(&mut self.app.borrow_mut());
        // 任何一個事件處理完都會重畫。
        self.events.send(Event::HostEvents);
        self.settle();
        result
    }

    pub fn app(&self) -> Ref<'_, App> {
        self.app.borrow()
    }

    pub fn logic(&self) -> Ref<'_, MainWindow> {
        Ref::map(self.app.borrow(), |app| &app.ui.main.as_ref().expect("the main window").logic)
    }

    pub fn is_open(&self) -> bool {
        self.app.borrow().ui.main.as_ref().is_some_and(|main| main.window.is_some())
    }

    /// 主視窗的元件；收到系統匣之後再打開時是另一個。
    pub fn ui(&self) -> ui::MainWindow {
        let app = self.app.borrow();
        let window = app.ui.main.as_ref().and_then(|main| main.window.as_ref()).expect("an open main window");
        window.window.ui().clone_strong()
    }

    /// `Event::Window` 要帶的：是哪一個視窗。
    pub fn window_serial(&self) -> u32 {
        let app = self.app.borrow();
        let window = app.ui.main.as_ref().and_then(|main| main.window.as_ref()).expect("an open main window");
        (0..).find(|serial| window.window.is(*serial)).expect("a serial")
    }

    pub fn settings(&self) -> AppSettings {
        self.app.borrow().host.settings().clone()
    }

    /// 取走到目前為止要離開程式做的事。
    pub fn take_outside(&self) -> Vec<Outside> {
        self.outside.take()
    }
}
