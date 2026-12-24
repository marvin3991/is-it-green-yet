//! 整個 App，設定頁開著：滑鼠與鍵盤 → 事件 → `App::handle` → 畫面邏輯 → 畫面，走的都是正式的程式。
//!
//! 沒有 Windows 的視窗，引擎也沒有啟動；但「檢查連線」與「驗證 PAT」真的在引擎的執行緒上問假的 GitHub，
//! 什麼時候回答由測試決定。登錄檔與認證管理員是記憶體裡的，每一次讀寫都記下來。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Poll, Waker};
use std::time::Duration;

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use iigy_app::app::App;
use iigy_app::app_window::{WindowId, WindowNotice};
use iigy_app::events::{Event, Events};
use iigy_app::outside::Outside;
use iigy_app::shell::Ui;
use iigy_app::ui::{self, SettingsItem};
use iigy_app::windows::Main;
use iigy_core::auth::CredentialStore;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::models::AppSettings;
use iigy_core::settings::SettingsService;
use iigy_core::time::TimeSpan;
use iigy_core::{CoreError, Result};
use iigy_presenter::app_host::{AppHost, AppHostParts, AppHostPlatform, HostEvent, StartupEntry};
use iigy_presenter::app_startup::APP_TITLE;
use iigy_presenter::settings_view_model::SettingsView;
use iigy_presenter::tray::TrayAction;
use iigy_presenter::unhandled_error_reporter::AppErrors;
use iigy_presenter::window_navigator::DialogWindow;
use iigy_test_support::{FakeHttp, ManualClock, Reply, TempWorkspace};
use parking_lot::{Condvar, Mutex};
use slint::ComponentHandle;
use slint::platform::PointerEventButton;

use super::settings::access_denied;
use super::stage::{APP_VERSION, CREDENTIAL_TARGET, NoGh, fake_setup};
use super::{data, headless};

/// 記憶體裡的登錄檔與認證管理員。
#[derive(Default)]
pub struct FakeSystem(Mutex<SystemState>);

#[derive(Default)]
struct SystemState {
    starts_with_windows: bool,
    startup_fails: bool,
    stored_pat: Option<String>,
    calls: Vec<String>,
}

impl FakeSystem {
    pub fn store(&self, pat: &str) {
        self.0.lock().stored_pat = Some(pat.to_owned());
    }

    pub fn stored(&self) -> Option<String> {
        self.0.lock().stored_pat.clone()
    }

    pub fn break_startup(&self) {
        self.0.lock().startup_fails = true;
    }

    /// 取走到目前為止的寫入；PAT 的內容不在裡面。
    pub fn take_calls(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().calls)
    }

    fn note(&self, call: impl Into<String>) {
        self.0.lock().calls.push(call.into());
    }
}

impl CredentialStore for FakeSystem {
    fn read(&self, _: &str) -> Result<Option<String>> {
        Ok(self.stored())
    }

    fn write(&self, target: &str, secret: &str) -> Result<()> {
        assert_eq!(target, CREDENTIAL_TARGET);
        self.note("write");
        self.store(secret);
        Ok(())
    }

    fn delete(&self, target: &str) -> Result<()> {
        assert_eq!(target, CREDENTIAL_TARGET);
        self.note("delete");
        self.0.lock().stored_pat = None;
        Ok(())
    }
}

impl StartupEntry for FakeSystem {
    fn is_enabled(&self) -> bool {
        self.0.lock().starts_with_windows
    }

    fn needs_rewrite(&self) -> bool {
        false
    }

    fn set_enabled(&self, enabled: bool) -> Result<()> {
        self.note(format!("startup {enabled}"));
        let mut state = self.0.lock();
        if state.startup_fails {
            return Err(CoreError::InvalidOperation("登錄檔寫不進去".to_owned()));
        }
        state.starts_with_windows = enabled;
        Ok(())
    }
}

/// GitHub 的回答，測試給了才送出去。
#[derive(Default)]
struct Answer(Mutex<(Option<Reply>, Option<Waker>)>);

/// 從引擎的執行緒叫醒 UI 執行緒。
#[derive(Default)]
struct Wakes {
    waiting: Mutex<bool>,
    arrived: Condvar,
}

pub struct SettingsStage {
    app: Rc<RefCell<App>>,
    pub events: Events,
    pub github: Arc<FakeHttp>,
    pub system: Arc<FakeSystem>,
    answer: Arc<Answer>,
    wakes: Arc<Wakes>,
    outside: RefCell<Vec<Outside>>,
    /// 處理過的每一個事件的除錯輸出：PAT 不可以出現在裡面。
    pub seen: RefCell<Vec<String>>,
    // 最後才刪資料夾。
    pub workspace: TempWorkspace,
}

impl SettingsStage {
    /// 繁體中文，設定頁還沒打開。語言是整個行程共用的：同一個測試執行檔要用同一種。
    pub fn new(change: impl FnOnce(&mut AppSettings)) -> Self {
        let language = AppLanguage::TraditionalChinese;
        headless::install();
        localization::set_current(language);
        let workspace = TempWorkspace::new();
        let clock = ManualClock::with_offset(data::now(), TimeSpan::from_hours(8));
        let redactor = Arc::new(SecretRedactor::new());
        let paths = workspace.paths().clone();
        let mut settings = AppSettings { language, ..AppSettings::default() };
        change(&mut settings);

        let (answer, wakes): (Arc<Answer>, Arc<Wakes>) = Default::default();
        let waiting = answer.clone();
        let github = FakeHttp::with_async(move |_| {
            let waiting = waiting.clone();
            Box::pin(std::future::poll_fn(move |context| {
                let mut waiting = waiting.0.lock();
                match waiting.0.take() {
                    Some(reply) => Poll::Ready(Ok(reply.into_response())),
                    None => {
                        waiting.1 = Some(context.waker().clone());
                        Poll::Pending
                    }
                }
            }))
        });
        let system: Arc<FakeSystem> = Arc::default();
        let parts = AppHostParts {
            settings_store: SettingsService::new(paths.settings_path(), clock.clone(), language),
            settings,
            error_log: Arc::new(ErrorLog::new(workspace.root(), redactor.clone(), clock.clone())),
            paths: paths.clone(),
            redactor: redactor.clone(),
            started_at_utc: data::now(),
            startup_warning: None,
        };
        let woken = wakes.clone();
        let platform = AppHostPlatform {
            transport: github.clone(),
            credentials: system.clone(),
            credential_target: CREDENTIAL_TARGET.to_owned(),
            processes: Arc::new(NoGh),
            startup_entry: system.clone(),
            time: clock.clone(),
            app_version: APP_VERSION.to_owned(),
            wake_ui: Arc::new(move || {
                *woken.waiting.lock() = true;
                woken.arrived.notify_all();
            }),
        };
        let host = AppHost::new(parts, platform).expect("a host");
        let mut ui =
            Ui::new(fake_setup("settings", workspace.paths(), github.clone(), clock)).expect("a hidden window");
        let events = ui.events.clone();
        ui.main = Some(Main::new(&host, ui.hidden_window(), &events, APP_TITLE));
        let errors = AppErrors::new(paths.error_log_path(), redactor);
        let app = Rc::new(RefCell::new(App::new(host, errors, ui)));

        let weak = Rc::downgrade(&app);
        events.set_key_handler(move |window, press| {
            weak.upgrade().is_some_and(|app| app.borrow_mut().key_down(window, press))
        });
        Self {
            app,
            events,
            github,
            system,
            answer,
            wakes,
            outside: RefCell::default(),
            seen: RefCell::default(),
            workspace,
        }
    }

    /// 設定頁已經打開，一般的大小。
    pub fn opened(change: impl FnOnce(&mut AppSettings)) -> Self {
        let stage = Self::new(change);
        stage.open();
        stage
    }

    /// 從系統匣打開設定頁。
    pub fn open(&self) {
        self.send(Event::TrayMenuClosed(Some(TrayAction::OpenDialog(DialogWindow::Settings))));
        headless::show(&self.ui(), 720.0, 560.0);
        self.settle();
    }

    pub fn send(&self, event: Event) {
        self.events.send(event);
        self.settle();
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
                self.seen.borrow_mut().push(format!("{event:?}"));
                let outside = self.app.borrow_mut().handle(event);
                self.outside.borrow_mut().extend(outside);
            }
        }
    }

    /// GitHub 回答，並等結果回到畫面上。
    pub fn answer(&self, reply: Reply) {
        {
            let mut answer = self.answer.0.lock();
            answer.0 = Some(reply);
            if let Some(waker) = answer.1.take() {
                waker.wake();
            }
        }
        self.wait_for_host();
    }

    /// 等引擎的執行緒送事件回來，然後處理掉。
    pub fn wait_for_host(&self) {
        /// 只有程式真的寫錯時才會等滿。
        const LIMIT: Duration = Duration::from_secs(120);
        {
            let mut waiting = self.wakes.waiting.lock();
            let waited = self.wakes.arrived.wait_while_for(&mut waiting, |waiting| !*waiting, LIMIT);
            assert!(!waited.timed_out(), "引擎的執行緒沒有回來");
            *waiting = false;
        }
        self.send(Event::HostEvents);
    }

    pub fn with<T>(&self, work: impl FnOnce(&mut App) -> T) -> T {
        work(&mut self.app.borrow_mut())
    }

    /// 引擎的事件，像 `take_events` 拿到的一樣。
    pub fn snapshot(&self, snapshot: iigy_core::engine::MonitorSnapshot) {
        self.with(|app| {
            let settings = app.ui.settings.as_mut().expect("open");
            settings.logic.on_snapshot(&app.host, &snapshot);
        });
        self.send(Event::HostEvents);
    }

    pub fn is_open(&self) -> bool {
        self.with(|app| app.ui.settings.is_some())
    }

    pub fn ui(&self) -> ui::SettingsDialog {
        self.with(|app| app.ui.settings.as_ref().expect("the settings window").window.ui().clone_strong())
    }

    pub fn view(&self) -> SettingsView {
        self.with(|app| app.ui.settings.as_ref().expect("the settings window").logic.view())
    }

    /// 目前生效的設定（已經儲存的）。
    pub fn saved(&self) -> AppSettings {
        self.with(|app| app.host.settings().clone())
    }

    pub fn error_log(&self) -> String {
        std::fs::read_to_string(self.workspace.paths().error_log_path()).unwrap_or_default()
    }

    /// 取走到目前為止要離開程式做的事。
    pub fn take_outside(&self) -> Vec<Outside> {
        self.outside.take()
    }

    /// 視窗變成（或不再是）用中的：Windows 的通知加上 Slint 自己的。
    pub fn set_active(&self, active: bool) {
        let ui = self.ui();
        ui.window().dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(active));
        let serial = self.with(|app| {
            let window = &app.ui.settings.as_ref().expect("open").window;
            (0..).find(|serial| window.is(*serial)).expect("a small number")
        });
        self.send(Event::Window { window: WindowId::Settings, serial, notice: WindowNotice::ActiveChanged(active) });
    }

    // ── 使用者的操作 ─────────────────────────────────────────────────

    pub fn press(&self, text: impl Into<slint::SharedString>) {
        headless::press(&self.ui(), text);
        self.settle();
    }

    pub fn press_with(&self, modifiers: &[slint::platform::Key], text: impl Into<slint::SharedString>) {
        headless::press_with(&self.ui(), modifiers, text);
        self.settle();
    }

    pub fn type_text(&self, text: &str) {
        for character in text.chars() {
            self.press(character);
        }
    }

    /// 這個名稱、這個角色的元件（「PAT」同時是選項、輸入框與它上面的文字）。
    pub fn try_find(&self, role: AccessibleRole, label: &str) -> Option<ElementHandle> {
        let ui = self.ui();
        let mut found = ElementHandle::find_by_accessible_label(&ui, label);
        found.find(|element| element.accessible_role() == Some(role))
    }

    /// 同上；捲到外面的（Slint 不讓人找到，也不交給報讀軟體）一段一段捲過去找。
    pub fn find(&self, role: AccessibleRole, label: &str) -> ElementHandle {
        /// 比看得見的高度少，不會跳過任何一個。
        const STEP: f32 = 300.0;
        const STEPS: usize = 6;
        if let Some(element) = self.try_find(role, label) {
            return element;
        }
        for step in 0..STEPS {
            self.ui().invoke_scroll_to(step as f32 * STEP);
            headless::settle();
            if let Some(element) = self.try_find(role, label) {
                return element;
            }
        }
        panic!("no {role:?} is called {label}")
    }

    /// 用滑鼠點；內容裡的元件先捲到中間。
    pub fn click(&self, role: AccessibleRole, label: &str) {
        /// 內容看得見的範圍的中間（視窗 560 高）。
        const MIDDLE: f32 = 275.0;
        /// 標題列與底部的按鈕不會跟著捲。
        const FIXED: [&str; 3] = ["關閉", "取消", "儲存"];
        let ui = self.ui();
        if !FIXED.contains(&label) {
            let (_, y) = headless::center(&self.find(role, label));
            ui.invoke_scroll_to(ui.get_scrolled() + y - MIDDLE);
            headless::settle();
        }
        // 核取方塊的點擊範圍是整列，點文字的開頭就好。
        let element = self.find(role, label);
        let (_, y) = headless::center(&element);
        headless::click(&ui, element.absolute_position().x + 15.0, y, PointerEventButton::Left);
        self.settle();
    }

    pub fn focus(&self, item: SettingsItem) {
        self.ui().invoke_focus_item(item, false);
        self.settle();
    }

    pub fn focused(&self) -> SettingsItem {
        self.ui().get_focused()
    }

    /// 底部的紅字，以及進行中的說明。
    pub fn messages(&self) -> (String, String) {
        let view = self.view();
        let ui = self.ui();
        for text in [&view.error_text, &view.status_text] {
            assert!(text.is_empty() || headless::exists(&ui, text), "畫面上沒有「{text}」");
        }
        (view.error_text, view.status_text)
    }

    /// 引擎還有沒有事件在等（例如已經關掉的設定頁的結果）。
    pub fn take_host_events(&self) -> Vec<HostEvent> {
        self.with(|app| app.host.take_events())
    }
}

/// GitHub 的 `GET /user`。
pub fn account_reply() -> Reply {
    Reply::json(200, r#"{ "id": 1, "login": "octocat" }"#)
}

/// 打不開瀏覽器或檔案總管。
pub fn refused() -> Result<()> {
    Err(access_denied())
}
