//! 視窗、系統匣與系統服務的擁有者：[`iigy_presenter::app_startup::Shell`] 的實作。
//!
//! 啟動到一半失敗時也要收得乾淨，所以每一樣都是 `Option`；`AppHost` 與 `AppErrors` 在 [`crate::app::App`]，
//! 啟動與收尾時由畫面邏輯傳進來。

use std::rc::Rc;
use std::sync::Arc;

use iigy_core::Result;
use iigy_core::time::TimeProvider;
use iigy_presenter::app_host::{AppHost, AppHostPlatform};
use iigy_presenter::app_startup::{APP_TITLE, Shell, Signal, SingleInstance};
use iigy_presenter::tray::TrayIconController;
use iigy_presenter::window_navigator::WindowNavigator;
use iigy_win::tray_image::{self, BadgePalette, Color, OwnedIcon};
use iigy_win::{HiddenWindow, SessionEvent, SessionMonitor, SingleInstanceGuard, TrayIcon, display};

use crate::events::{Event, Events};
use crate::outside::Outside;
use crate::platform;
use crate::runtime;
use crate::setup::Setup;
use crate::windows::{Confirm, ErrorWindow, Main, Notices, RepoManager, Settings, Toast};

/// 系統匣與提示標頭的圖示，和 exe 的圖示同一個檔案。
pub(crate) const APP_ICON: &[u8] = include_bytes!("../../../../src/IsItGreenYet.App/Assets/app.ico");

/// 角標的顏色：`Brush.Window.Background` 與 `Brush.Warning`（ui/theme.slint）。
const BADGE: BadgePalette = BadgePalette {
    background: Color { red: 0x12, green: 0x17, blue: 0x1C },
    mark: Color { red: 0xF3, green: 0xC9, blue: 0x69 },
};

pub struct Ui {
    pub events: Events,
    pub setup: Rc<Setup>,
    hidden_window: HiddenWindow,
    instance: Option<SingleInstanceGuard>,
    session: Option<SessionMonitor>,
    pub tray: Option<Tray>,
    pub navigator: WindowNavigator,

    // ── 視窗：沒開著時是 `None`。主視窗與提示的邏輯一直在，它們自己的視窗才是開了才有 ──
    pub main: Option<Main>,
    pub toast: Option<Toast>,
    pub settings: Option<Settings>,
    pub repo_manager: Option<RepoManager>,
    pub confirm: Option<Confirm>,
    pub error: Option<ErrorWindow>,
    pub notices: Option<Notices>,

    /// 等 App 放開才做的動作。
    pub outside: Vec<Outside>,
}

pub struct Tray {
    pub icon: TrayIcon,
    pub controller: TrayIconController,
}

impl Tray {
    fn image(badge: bool) -> Result<OwnedIcon> {
        tray_image::create(APP_ICON, badge, &BADGE, display::tray_icon_size())
    }

    /// 套用有變的部分。
    pub fn apply(&self, update: iigy_presenter::tray::TrayUpdate) -> Result<()> {
        if let Some(tooltip) = update.tooltip {
            self.icon.set_tooltip(&tooltip);
        }
        if let Some(badge) = update.badge {
            self.icon.set_icon(Self::image(badge)?);
        }
        Ok(())
    }
}

impl Ui {
    /// 在 UI 執行緒上、最先建立：其他執行緒要靠隱藏視窗才叫得醒 UI 執行緒。
    pub fn new(setup: Setup) -> Result<Self> {
        // 錯誤要排進佇列，佇列又要靠這個視窗叫醒：先留一格，視窗建好再接上。
        let slot: Rc<std::cell::OnceCell<Events>> = Rc::default();
        let failures = slot.clone();
        let hidden_window = HiddenWindow::new(move |error| {
            if let Some(events) = failures.get() {
                events.send(Event::Failed(error));
            }
        })?;
        let poster = hidden_window.poster();
        let events = Events::new(move || poster.post(runtime::pump_current));
        let _ = slot.set(events.clone());
        Ok(Self {
            events,
            setup: Rc::new(setup),
            hidden_window,
            instance: None,
            session: None,
            tray: None,
            navigator: WindowNavigator::new(),
            main: None,
            toast: None,
            settings: None,
            repo_manager: None,
            confirm: None,
            error: None,
            notices: None,
            outside: Vec::new(),
        })
    }

    pub fn hidden_window(&self) -> &HiddenWindow {
        &self.hidden_window
    }

    /// 主視窗要收掉了：在它上面的對話框先脫離，否則 Windows 會連帶關掉它們。
    pub fn detach_dialogs(&mut self) {
        if let Some(settings) = &mut self.settings {
            settings.window.detach_owner();
        }
        if let Some(repo_manager) = &mut self.repo_manager {
            repo_manager.window.detach_owner();
        }
        if let Some(confirm) = &mut self.confirm {
            confirm.window.detach_owner();
        }
        if let Some(error) = &mut self.error {
            error.window.detach_owner();
        }
    }

    /// 對話框全部關掉，由上面的往下關：擁有者後關，前景才會一路還回去。
    pub fn close_dialogs(&mut self) {
        self.notices = None;
        self.confirm = None;
        self.error = None;
        self.settings = None;
        self.repo_manager = None;
    }
}

impl Shell for Ui {
    // ── 啟動 ──────────────────────────────────────────────────────

    fn acquire_single_instance(&mut self) -> Result<SingleInstance> {
        let guard = SingleInstanceGuard::new(&self.setup.names)?;
        let answer = if guard.is_first_instance() {
            // `CoreError` 不能複製：原因用文字帶過去。
            let refresh_signal_error =
                guard.refresh_signal_error().map(|error| iigy_core::CoreError::InvalidOperation(error.to_string()));
            SingleInstance::First { refresh_signal_error }
        } else {
            SingleInstance::AlreadyRunning
        };
        self.instance = Some(guard);
        Ok(answer)
    }

    fn signal_existing_instance(&mut self) {
        if let Some(instance) = &self.instance {
            instance.signal_existing_instance();
        }
    }

    fn create_platform(&mut self, time: Arc<dyn TimeProvider>) -> Result<AppHostPlatform> {
        let poster = self.hidden_window.poster();
        let setup = &self.setup;
        Ok(AppHostPlatform {
            transport: (setup.transport)()?,
            credentials: setup.credentials.clone(),
            credential_target: setup.credential_target.clone(),
            processes: setup.processes.clone(),
            startup_entry: setup.startup_entry.clone(),
            time,
            app_version: setup.app_version.clone(),
            wake_ui: Arc::new(move || poster.post(runtime::pump_host_events)),
        })
    }

    /// 只建立畫面邏輯。視窗等到要顯示才建立：收在系統匣時不留著它，記憶體少一半；系統事件由隱藏視窗收。
    fn create_main_window(&mut self, host: &mut AppHost) -> Result<()> {
        platform::select(&self.events)?;
        self.main = Some(Main::new(host, &self.hidden_window, &self.events, &self.setup.title));
        Ok(())
    }

    fn create_tray_icon(&mut self, host: &mut AppHost) -> Result<()> {
        let controller = TrayIconController::new(host.time().clone());
        let events = self.events.clone();
        let icon =
            TrayIcon::new(&self.hidden_window, Tray::image(controller.badge())?, controller.tooltip(), move |event| {
                events.send(Event::Tray(event))
            });
        self.tray = Some(Tray { icon, controller });
        Ok(())
    }

    fn set_tray_available(&mut self, available: bool) {
        if let Some(main) = &mut self.main {
            main.logic.set_tray_available(available);
        }
    }

    fn create_toast(&mut self, host: &mut AppHost) -> Result<()> {
        self.toast = Some(Toast::new(host, &self.hidden_window, &self.events));
        Ok(())
    }

    fn listen_to_other_instances(&mut self, activation: Signal, refresh: Signal) -> Result<()> {
        match &mut self.instance {
            Some(instance) => instance.start_listening(activation, refresh),
            None => Ok(()),
        }
    }

    fn subscribe_system_events(&mut self, _: &mut AppHost) -> Result<()> {
        let events = self.events.clone();
        self.session = Some(SessionMonitor::start(&self.hidden_window, move |event| match event {
            // 返回之後行程隨時會被結束，不能排隊。
            SessionEvent::SessionEnding => runtime::end_session(),
            event => events.send(Event::Session(event)),
        }));
        Ok(())
    }

    fn show_main_window(&mut self) -> Result<()> {
        // 視窗要訊息迴圈開始之後才建得起來。
        self.events.send(Event::OpenMainWindow);
        Ok(())
    }

    // ── 結束 ──────────────────────────────────────────────────────

    fn close_windows(&mut self, host: Option<&mut AppHost>) {
        self.close_dialogs();
        if let (Some(main), Some(host)) = (&mut self.main, host) {
            main.shut_down(host);
        }
        self.main = None;
    }

    fn close_toast(&mut self) {
        if let Some(mut toast) = self.toast.take() {
            toast.logic.shut_down();
        }
    }

    fn remove_tray_icon(&mut self) {
        self.tray = None;
    }

    fn unsubscribe_system_events(&mut self) -> Result<()> {
        self.session = None;
        Ok(())
    }

    fn release_single_instance(&mut self) {
        self.instance = None;
    }

    fn show_system_message_box(&mut self, message: &str) {
        (self.setup.outside.show_message)(APP_TITLE, message);
    }
}
