//! README「UI 層」的可執行版本：一個沒有畫面的 UI 層，接上真的 `AppHost` 與所有視窗。真正的 UI 層照這個結構寫，
//! 這裡只是把「顯示視窗」「開瀏覽器」換成記下來。
//!
//! 會換介面語言，那是整個行程共用的值，所以自己一個測試執行檔。
#![allow(non_snake_case)]

#[path = "suite/shell_support.rs"]
mod shell_support;
#[path = "suite/snapshots.rs"]
mod snapshots;

use std::sync::Arc;

use iigy_core::error::attempt;
use iigy_core::http::HttpTransport;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::models::{AppSettings, AuthMode, ConnectionIssue, RefreshMode};
use iigy_core::notifications::{ToastContent, ToastTone};
use iigy_core::settings::SettingsService;
use iigy_core::time::TimeSpan;
use iigy_core::{CoreError, Result};
use iigy_presenter::app_host::{AppHost, AppHostParts, HostEvent};
use iigy_presenter::main_view_model::MainAction;
use iigy_presenter::main_window::{CloseDecision, MainEffect, MainWindow};
use iigy_presenter::repo_manager_view_model::RepoManagerWindow;
use iigy_presenter::settings_view_model::{PatText, SettingsControl, SettingsEffect, SettingsWindow};
use iigy_presenter::toast::{SHOW_FAILED_CONTEXT, ToastEffect, ToastWindow};
use iigy_presenter::tray::{APPLY_FAILED_CONTEXT, TrayAction, TrayIconController};
use iigy_presenter::unhandled_error_reporter::{AppErrors, ErrorBox, ErrorEffect};
use iigy_presenter::window_navigator::{DialogWindow, Navigation, WindowNavigator};
use iigy_presenter::window_placement::{DipRect, MainWindowPlacement, PixelRect, Screens, WindowState};
use iigy_test_support::{FakeHttp, ManualClock, Reply, TempWorkspace};
use parking_lot::{Mutex, MutexGuard};
use shell_support::{FakeUi, no_network, platform, start};
use snapshots::{snapshot, summary};

struct App {
    host: AppHost,
    errors: AppErrors,
    main: MainWindow,
    tray: TrayIconController,
    toast: ToastWindow,
    navigator: WindowNavigator,
    repo_manager: Option<RepoManagerWindow>,
    settings: Option<SettingsWindow>,

    /// 設定頁 PAT 輸入框的內容。
    pat_box: String,
    /// 訊息迴圈要結束了。
    has_quit: bool,
    /// 真正的 UI 層會顯示或開啟的東西。
    done: Vec<String>,
}

impl App {
    // ── 事件的入口：每一個都包在 attempt 裡 ────────────────────────────

    /// UI 執行緒被叫醒（`AppHostPlatform::wake_ui`）。
    fn pump(&mut self) {
        for event in self.host.take_events() {
            self.guard(|app| app.on_host_event(event));
        }
    }

    fn guard(&mut self, work: impl FnOnce(&mut Self)) {
        let result = attempt(|| {
            work(self);
            Ok(())
        });
        if let Err(error) = result {
            let effect = self.errors.report(error);
            self.run_error(effect);
        }
        // 真正的 UI 層在這裡重讀每個視窗的 view() 與 next_tick()。
    }

    fn on_host_event(&mut self, event: HostEvent) {
        match event {
            HostEvent::Snapshot(snapshot) => {
                // 一個視窗失敗不影響其他的：主視窗與兩個對話框自己攔，系統匣在這裡攔。
                let applied = attempt(|| {
                    let update = self.tray.apply_snapshot(&snapshot);
                    self.done.extend(update.tooltip.map(|text| format!("tooltip {}", text.replace('\n', " / "))));
                    Ok(())
                });
                if let Err(error) = applied {
                    self.host.report_background_error(APPLY_FAILED_CONTEXT, &error);
                }
                if let Some(window) = &mut self.repo_manager {
                    window.on_snapshot(&self.host, snapshot.clone());
                }
                if let Some(window) = &mut self.settings {
                    window.on_snapshot(&self.host, &snapshot);
                }
                self.main.on_snapshot(&self.host, snapshot);
            }
            HostEvent::Toast(content) => {
                let shown = attempt(|| {
                    self.toast.present(content);
                    Ok(())
                });
                if let Err(error) = shown {
                    self.host.report_background_error(SHOW_FAILED_CONTEXT, &error);
                }
            }
            HostEvent::BackgroundError(banner) => self.main.show_background_error(banner),
            HostEvent::ActivationRequested => self.bring_main_window_to_front(),
            HostEvent::CopyFailedLogFinished(result) => {
                let effect = self.main.finish_copy_failed_log(&self.host, result);
                self.run_main(effect);
            }
            HostEvent::SendWriteFinished { run_id, result } => {
                let effect = self.main.finish_send_write(&self.host, run_id, result);
                self.run_main(effect);
            }
            HostEvent::VerifyTokenFinished { id, result } => {
                if let Some(window) = &mut self.settings {
                    let effect = window.finish_save(&mut self.host, id, result, None, true);
                    self.run_settings(effect);
                }
            }
            HostEvent::CheckConnectionFinished { id, result } => {
                if let Some(window) = &mut self.settings {
                    window.finish_check_connection(&self.host, id, result);
                }
            }
        }
    }

    // ── 使用者的操作 ─────────────────────────────────────────────────

    fn main_action(&mut self, action: MainAction) {
        let effect = self.main.perform(&mut self.host, action);
        self.run_main(effect);
    }

    fn tray_action(&mut self, action: TrayAction) {
        match action {
            TrayAction::Open => self.bring_main_window_to_front(),
            TrayAction::Refresh => self.main.refresh_now(&self.host),
            TrayAction::TogglePause => self.main.toggle_auto_refresh_paused(&mut self.host),
            TrayAction::OpenDialog(window) => self.open_dialog(window),
            TrayAction::OpenDataFolder => {
                let refused = Err(CoreError::Os { code: 5, message: "存取被拒".to_owned() });
                let shown = self.errors.finish_open_data_folder(refused, self.main.is_visible());
                self.show_error(shown);
            }
            TrayAction::Exit => {
                self.main.exit_application();
                self.close_main_window();
            }
        }
    }

    fn press(&mut self, control: SettingsControl) {
        let effect = self.settings.as_mut().and_then(|window| window.press(control));
        self.run_settings(effect);
    }

    // ── 做完回傳的動作 ───────────────────────────────────────────────

    fn run_main(&mut self, effects: impl IntoIterator<Item = MainEffect>) {
        for effect in effects {
            match effect {
                MainEffect::OpenLink(uri) => {
                    self.done.push(format!("browser {uri}"));
                    self.main.finish_open_link(&self.host, Ok(()));
                }
                MainEffect::SetClipboard(write) => self.main.finish_clipboard(&self.host, write.id, Ok(())),
                MainEffect::CopyFailedLog(request) => self.host.copy_failed_log(request),
                MainEffect::ShowConfirm(view) => {
                    self.done.push(format!("confirm {}", view.title));
                    let effect = self.main.answer_confirm(false);
                    self.run_main(effect);
                }
                MainEffect::SendWrite(request) => self.host.send_write(request),
                MainEffect::ShowError(message) => {
                    let shown = self.errors.show(message, self.main.is_visible());
                    self.show_error(Some(shown));
                }
                MainEffect::OpenDialog(window) => self.open_dialog(window),
                MainEffect::OpenDataFolder => self.main.finish_open_data_folder(&self.host, Ok(())),
                MainEffect::FocusSearch => self.done.push("focus search".to_owned()),
            }
        }
    }

    fn run_settings(&mut self, effect: Option<SettingsEffect>) {
        let (Some(effect), Some(window)) = (effect, &mut self.settings) else { return };
        match effect {
            SettingsEffect::ClearPatBox => self.pat_box.clear(),
            SettingsEffect::Save => {
                let pat = PatText::new(std::mem::take(&mut self.pat_box));
                let effect = window.save(&mut self.host, Some(SettingsControl::PatBox), pat);
                self.run_settings(effect);
            }
            SettingsEffect::VerifyToken(request) => self.host.verify_token(request),
            SettingsEffect::CheckConnection(request) => self.host.check_connection(request),
            SettingsEffect::OpenDataFolder => window.finish_open_data_folder(&self.host, Ok(())),
            SettingsEffect::OpenLink(uri) => {
                self.done.push(format!("browser {uri}"));
                window.finish_open_link(&self.host, Ok(()));
            }
            SettingsEffect::ShowNotices(view) => {
                self.done.push(format!("dialog {}", view.title));
                window.finish_show_notices(&self.host, Ok(()));
            }
            SettingsEffect::Focus(control) => self.done.push(format!("focus {control:?}")),
            SettingsEffect::Close => self.close_settings(),
        }
    }

    fn run_toast(&mut self, effect: Option<ToastEffect>) {
        match effect {
            Some(ToastEffect::OpenLink(uri)) => {
                self.done.push(format!("browser {uri}"));
                self.toast.finish_open_link(&self.host, Ok(()));
            }
            Some(ToastEffect::OpenMainWindow) => self.bring_main_window_to_front(),
            None => {}
        }
    }

    fn run_error(&mut self, effect: Option<ErrorEffect>) {
        match effect {
            // 真正的 UI 層要排到佇列的最後面，不可以在這裡直接做。
            Some(ErrorEffect::QueueDialog) => {
                let effect = self.errors.run_queued(self.main.is_visible());
                self.run_error(effect);
            }
            Some(ErrorEffect::Show(error_box)) => self.show_error(Some(error_box)),
            Some(ErrorEffect::Quit) => self.has_quit = true,
            None => {}
        }
    }

    fn show_error(&mut self, error_box: Option<ErrorBox>) {
        if let Some(error_box) = error_box {
            self.done.push(format!("error {}", error_box.message));
            self.errors.closed(error_box);
        }
    }

    // ── 視窗 ────────────────────────────────────────────────────────

    fn open_dialog(&mut self, window: DialogWindow) {
        match self.navigator.open(window, self.main.is_visible()) {
            Navigation::BringToFront(window) => self.done.push(format!("front {window:?}")),
            Navigation::Open(window, placement) => {
                self.done.push(format!("open {window:?} {placement:?}"));
                match window {
                    DialogWindow::RepoManager => self.repo_manager = Some(RepoManagerWindow::new(&self.host)),
                    DialogWindow::Settings => self.settings = Some(SettingsWindow::new(&self.host)),
                }
            }
        }
    }

    fn close_settings(&mut self) {
        self.pat_box.clear();
        self.navigator.closed(DialogWindow::Settings);
        let saved = self.settings.take().is_some_and(SettingsWindow::close);
        if saved && self.main.apply_saved_settings(self.host.settings()) {
            let update = self.tray.refresh_language();
            self.done.extend(update.tooltip.map(|text| format!("tooltip {}", text.replace('\n', " / "))));
            if let Some(window) = &mut self.repo_manager {
                window.refresh_language();
            }
        }
    }

    fn show_main_window(&mut self, visible: bool) {
        self.main.set_visible(&self.host, visible);
        self.done.push(format!("main visible {visible}"));
    }

    fn bring_main_window_to_front(&mut self) {
        let plan = self.main.bring_to_front(self.host.settings(), WindowState::Normal);
        self.show_main_window(true);
        self.done.push(format!("main topmost {}", plan.topmost_after));
    }

    fn close_main_window(&mut self) {
        let bounds = DipRect { left: 10.0, top: 20.0, width: 900.0, height: 600.0 };
        let decision = self.main.close_requested(&mut self.host, WindowState::Normal, Some(bounds));
        self.errors.lifetime.main_window_closing(decision == CloseDecision::HideToTray);
        if decision == CloseDecision::HideToTray {
            return self.show_main_window(false);
        }
        self.close_settings();
        self.main.closed();
        self.has_quit = self.errors.lifetime.main_window_closed();
    }
}

// ── 測試 ──────────────────────────────────────────────────────────

struct World {
    app: App,
    ui: Arc<FakeUi>,
    workspace: TempWorkspace,
    _one_at_a_time: MutexGuard<'static, ()>,
}

impl World {
    /// 主視窗看得到、系統匣可用；引擎沒有啟動。
    fn new(transport: Arc<dyn HttpTransport>) -> Self {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let one_at_a_time = ONE_AT_A_TIME.lock();
        localization::set_current(AppLanguage::TraditionalChinese);

        let workspace = TempWorkspace::new();
        let clock = ManualClock::new(start());
        let redactor = Arc::new(SecretRedactor::new());
        let error_log = Arc::new(ErrorLog::new(workspace.root(), redactor.clone(), clock.clone()));
        let paths = workspace.paths().clone();
        let mut errors = AppErrors::new(paths.error_log_path(), redactor.clone());
        errors.set_error_log(error_log.clone());
        let parts = AppHostParts {
            settings_store: SettingsService::new(paths.settings_path(), clock.clone(), AppLanguage::TraditionalChinese),
            settings: AppSettings::default(),
            paths,
            error_log,
            redactor,
            started_at_utc: start(),
            startup_warning: None,
        };
        let ui: Arc<FakeUi> = Arc::default();
        let host = AppHost::new(parts, platform(&ui, clock.clone(), transport)).unwrap();

        let screen = PixelRect { left: 0, top: 0, right: 1920, bottom: 1040 };
        let screens = Screens { primary: screen, all: vec![screen] };
        let (placement, _) = MainWindowPlacement::restore(&host.settings().window, &screens, 1.0);
        let mut main = MainWindow::new(host.settings(), host.startup_warning(), placement, host.time().clone());
        main.set_tray_available(true);
        main.set_visible(&host, true);
        let app = App {
            errors,
            main,
            tray: TrayIconController::new(host.time().clone()),
            toast: ToastWindow::new(host.time().clone()),
            navigator: WindowNavigator::new(),
            repo_manager: None,
            settings: None,
            pat_box: String::new(),
            has_quit: false,
            done: Vec::new(),
            host,
        };
        Self { app, ui, workspace, _one_at_a_time: one_at_a_time }
    }

    fn take_done(&mut self) -> Vec<String> {
        std::mem::take(&mut self.app.done)
    }

    fn settings_json(&self) -> String {
        std::fs::read_to_string(self.workspace.paths().settings_path()).unwrap_or_default()
    }
}

#[test]
fn 從橫幅開設定頁換語言_存好之後每個視窗都換() {
    let mut world = World::new(no_network());
    let app = &mut world.app;
    app.guard(|app| {
        let offline = snapshot(summary(2, 1, ConnectionIssue::OFFLINE), Some("離線"));
        app.on_host_event(HostEvent::Snapshot(Arc::new(offline)));
        app.main_action(MainAction::OpenDialog(DialogWindow::RepoManager));
        app.main_action(MainAction::OpenDialog(DialogWindow::Settings));
        app.main_action(MainAction::OpenDialog(DialogWindow::Settings));
    });
    let settings = app.settings.as_mut().unwrap();
    assert!(settings.edit(|draft| draft.language = AppLanguage::English).is_none());

    app.press(SettingsControl::Save);

    assert!(app.settings.is_none());
    assert_eq!(app.main.view(app.host.settings()).title_bar.settings_label, "Settings");
    assert_eq!(app.repo_manager.as_ref().unwrap().view().title, "Repo manager");
    assert_eq!(
        world.take_done(),
        [
            "tooltip IsItGreenYet / 2 進行中 · 1 失敗 · 更新於 02:07 / 離線",
            "open RepoManager OverMainWindow",
            "open Settings OverMainWindow",
            "front Settings",
            "tooltip IsItGreenYet / 2 in progress · 1 failed · Updated 02:07 / 離線",
        ]
    );
    assert!(world.settings_json().contains("\"language\": \"en\""), "{}", world.settings_json());
}

/// 驗證在引擎的執行緒上跑，結果以事件送回來；設定頁關掉之後才來的結果沒有人要。
#[test]
fn 貼上的pat驗證失敗_焦點還給輸入框() {
    let refused = FakeHttp::new(|_| Ok(Reply::json(401, r#"{ "message": "Bad credentials" }"#)));
    let mut world = World::new(refused);
    let app = &mut world.app;
    app.open_dialog(DialogWindow::Settings);
    let settings = app.settings.as_mut().unwrap();
    assert!(settings.edit(|draft| draft.auth_mode = AuthMode::Pat).is_none());
    app.pat_box = "pat-one".to_owned();

    app.press(SettingsControl::Save);
    assert_eq!(app.pat_box, "");
    assert!(!app.settings.as_ref().unwrap().view().can_save);
    world.ui.wait();
    world.app.pump();

    let view = world.app.settings.as_ref().unwrap().view();
    assert_eq!(view.error_text, "PAT 無效或已過期（狀態碼 401），沒有儲存。");
    assert!(view.can_save);
    assert_eq!(world.take_done().last().map(String::as_str), Some("focus PatBox"));

    world.app.pat_box = "pat-two".to_owned();
    world.app.press(SettingsControl::Save);
    world.app.press(SettingsControl::Cancel);
    world.ui.wait();
    world.app.pump();
    assert!(world.take_done().is_empty());
    assert_eq!(world.app.host.settings().auth_mode, AuthMode::GhCli);
}

#[test]
fn 收到系統匣之後從提示叫出來_再從系統匣結束() {
    let mut world = World::new(no_network());
    let app = &mut world.app;
    app.close_main_window();
    assert!(!app.has_quit && !app.errors.lifetime.is_shutdown_requested());
    app.tray_action(TrayAction::OpenDialog(DialogWindow::Settings));
    app.tray_action(TrayAction::OpenDataFolder);

    let content = ToastContent {
        title: "7 筆執行有變化（7 失敗）".to_owned(),
        lines: Vec::new(),
        more_text: None,
        tone: ToastTone::Failure,
        duration: TimeSpan::from_secs(12),
        open_url: None,
    };
    app.guard(|app| app.on_host_event(HostEvent::Toast(content)));
    app.toast.frame_pressed();
    let effect = app.toast.frame_released(&app.host);
    app.run_toast(effect);
    assert_eq!(app.toast.view(), None);

    app.tray_action(TrayAction::TogglePause);
    app.tray_action(TrayAction::Exit);

    assert!(app.has_quit && app.settings.is_none());
    assert_eq!(app.main.next_tick(), None);
    assert_eq!(app.host.settings().refresh_mode, RefreshMode::Paused);
    assert_eq!(app.host.settings().window.width, 900.0);
    assert_eq!(
        world.take_done(),
        [
            "main visible false",
            "open Settings CenterOfScreenInTaskbar",
            "error 無法開啟資料夾，詳細內容已記錄到 error.log。",
            "main visible true",
            "main topmost false",
        ]
    );
}

/// 事件的處理常式出錯（含 panic）：寫記錄、跳一次對話框、程式繼續跑。
#[test]
fn 處理常式出錯時顯示一次_程式繼續跑() {
    let mut world = World::new(no_network());

    world.app.guard(|_| panic!("索引超出範圍"));

    let done = world.take_done();
    assert!(matches!(&done[..], [message] if message.contains("索引超出範圍")), "{done:?}");
    assert!(!world.app.has_quit);
    let log: Result<String> = std::fs::read_to_string(world.workspace.paths().error_log_path()).map_err(Into::into);
    assert!(log.unwrap().contains("未處理的例外"));
}
