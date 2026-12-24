//! 真的 `App`，沒有視窗也沒有引擎：滑鼠與鍵盤 → 事件 → `App::handle` → 畫面邏輯 → 畫面，走的都是正式的程式。
//! 快照由測試給。

use std::cell::Ref;
use std::ops::Deref;
use std::sync::Arc;

use iigy_app::app::App;
use iigy_app::events::Event;
use iigy_app::shell::Ui;
use iigy_app::ui;
use iigy_app::windows::Main;
use iigy_core::engine::MonitorSnapshot;
use iigy_core::http::TransportError;
use iigy_core::localization::AppLanguage;
use iigy_core::models::AppSettings;
use iigy_presenter::app_startup::APP_TITLE;
use iigy_presenter::main_window::MainWindow;
use iigy_test_support::{FakeHttp, ManualClock};
use slint::platform::Key;
use slint::private_unstable_api::re_exports::WindowInner;
use slint::{ComponentHandle, SharedString};

use super::driver::Driver;
use super::headless;
use super::stage::{HostStage, fake_setup};

pub struct AppStage {
    driver: Driver,
    pub clock: Arc<ManualClock>,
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
        let mut main = Main::new(&host, ui.hidden_window(), &ui.events, APP_TITLE);
        main.logic.set_tray_available(true);
        ui.main = Some(main);
        let stage = Self { driver: Driver::new(host, ui), clock, size: (width, height), _workspace: workspace };
        if let Some(snapshot) = snapshot() {
            stage.publish(snapshot);
        }
        stage.open();
        stage
    }

    /// 叫出主視窗（系統匣、重複啟動）。
    pub fn open(&self) {
        self.send(Event::OpenMainWindow);
        headless::show(&self.ui(), self.size.0, self.size.1);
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

    /// 直接改 App 的狀態，然後重畫。
    pub fn with<T>(&self, change: impl FnOnce(&mut App) -> T) -> T {
        let result = self.change(change);
        // 任何一個事件處理完都會重畫。
        self.send(Event::HostEvents);
        result
    }

    pub fn logic(&self) -> Ref<'_, MainWindow> {
        Ref::map(self.app(), |app| &app.ui.main.as_ref().expect("the main window").logic)
    }

    pub fn is_open(&self) -> bool {
        self.app().ui.main.as_ref().is_some_and(|main| main.window.is_some())
    }

    /// 主視窗的元件；收到系統匣之後再打開時是另一個。
    pub fn ui(&self) -> ui::MainWindow {
        let app = self.app();
        let window = app.ui.main.as_ref().and_then(|main| main.window.as_ref()).expect("an open main window");
        window.window.ui().clone_strong()
    }

    /// `Event::Window` 要帶的：是哪一個視窗。
    pub fn window_serial(&self) -> u32 {
        let app = self.app();
        let window = app.ui.main.as_ref().and_then(|main| main.window.as_ref()).expect("an open main window");
        (0..).find(|serial| window.window.is(*serial)).expect("a serial")
    }

    pub fn settings(&self) -> AppSettings {
        self.app().host.settings().clone()
    }
}

impl Deref for AppStage {
    type Target = Driver;

    fn deref(&self) -> &Driver {
        &self.driver
    }
}
