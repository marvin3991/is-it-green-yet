//! App：擁有全部狀態的那個結構，一次處理一個事件。照 `iigy-presenter` 的 README 寫。
//!
//! 每個視窗的部分在 [`crate::windows`] 各自的 `impl App`；這裡是和特定視窗無關的：事件分到哪裡、引擎的事件、
//! 系統匣、錯誤、結束。

use std::sync::Arc;

use iigy_core::error::attempt;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::{CoreError, Result};
use iigy_presenter::app_host::{AppHost, HostEvent};
use iigy_presenter::app_startup;
use iigy_presenter::session_monitor::{SESSION_SUBSCRIPTION_FAILED_CONTEXT, SystemEvent};
use iigy_presenter::tray::{APPLY_FAILED_CONTEXT, TrayAction, TrayIconController};
use iigy_presenter::unhandled_error_reporter::{AppErrors, ErrorBox, ErrorEffect};
use iigy_presenter::window_navigator::DialogPlacement;
use iigy_win::session_monitor::SubscriptionKind;
use iigy_win::{SessionEvent, TrayEvent, clipboard, window_control};

use crate::app_window::{Placement, WindowId, WindowNotice};
use crate::events::{Event, Opener};
use crate::keys::KeyPress;
use crate::outside::Outside;
use crate::shell::Ui;

/// 重畫失敗時 error.log 的標題。
const REFRESH_FAILED_CONTEXT: &str = "更新畫面";

pub struct App {
    pub host: AppHost,
    pub errors: AppErrors,
    pub ui: Ui,
    /// 自己的錯誤對話框正在顯示的那一則，關掉後要交回 `errors`。
    pub(crate) showing_error: Option<ErrorBox>,
    /// 系統自己的訊息迴圈（選單、訊息框）開了幾層。
    native_loops: i32,
    /// 那段期間（以及移動、縮放視窗時）來的提示。
    waiting_toasts: Vec<HostEvent>,
    drawing_failures: DrawingFailures,
}

/// 最近畫圖失敗的次數。
#[derive(Default)]
struct DrawingFailures {
    since: Option<DateTimeOffset>,
    count: u32,
}

impl DrawingFailures {
    /// 設計選擇：一分鐘內畫圖失敗這麼多次，就當成畫面引擎壞了，結束程式。偶爾一次（例如某一格的資料有問題）照常繼續；
    /// 常駐好幾個星期的程式，不能把幾次不相干的失敗加在一起算。
    const LIMIT: u32 = 5;
    const WINDOW: TimeSpan = TimeSpan::from_mins(1);

    /// 又失敗一次；回 `true` 是該放棄了。
    fn add(&mut self, now: DateTimeOffset) -> bool {
        // 時鐘往回調時 `now - since` 是負的，一樣重新算。
        if self.since.is_none_or(|since| !(TimeSpan::ZERO..=Self::WINDOW).contains(&(now - since))) {
            *self = Self { since: Some(now), count: 0 };
        }
        self.count += 1;
        self.count >= Self::LIMIT
    }
}

impl App {
    pub fn new(host: AppHost, errors: AppErrors, ui: Ui) -> Self {
        Self {
            host,
            errors,
            ui,
            showing_error: None,
            native_loops: 0,
            waiting_toasts: Vec::new(),
            drawing_failures: DrawingFailures::default(),
        }
    }

    /// 處理一個事件，然後重畫有變的部分。回傳的動作要等 App 放開之後才做。
    ///
    /// 處理常式的錯誤（含 panic）都在這裡攔下：寫 error.log、跳一次對話框，程式繼續跑。重畫的錯誤不跳對話框。
    pub fn handle(&mut self, event: Event) -> Vec<Outside> {
        if let Err(error) = attempt(|| self.dispatch(event)) {
            self.report(error);
        }
        self.show_waiting_toasts();
        if let Err(error) = attempt(|| self.refresh()) {
            // 每個事件之後都會重畫，一直失敗時跳對話框的話，關掉又跳：只寫記錄，用橫幅提示一次。
            self.host.report_background_error(REFRESH_FAILED_CONTEXT, &error);
        }
        std::mem::take(&mut self.ui.outside)
    }

    fn dispatch(&mut self, event: Event) -> Result<()> {
        match event {
            Event::HostEvents => {
                for event in self.host.take_events() {
                    // 一個事件出錯，後面的照樣處理。
                    if let Err(error) = attempt(|| self.on_host_event(event)) {
                        self.report(error);
                    }
                }
            }
            Event::OpenMainWindow => self.open_main_window()?,
            Event::Tick(window) => self.on_tick(window),
            Event::Window { window, serial, notice } => self.on_window_notice(window, serial, &notice)?,

            Event::Header(event) => self.on_header(event),
            Event::RunList(event) => self.on_run_list(event),
            Event::Settings(event) => self.on_settings(event),
            Event::RepoManager(event) => self.on_repo_manager(event),
            Event::Confirm(confirmed) => self.answer_confirm(confirmed),
            Event::ErrorClosed => self.close_error(),
            Event::Notices(event) => self.on_notices(event),
            Event::Toast(event) => self.on_toast(event),

            Event::MainEffect(effect) => self.run_main([effect]),
            Event::SettingsEffect(effect) => self.run_settings(effect),
            Event::RepoManagerEffect(effect) => self.run_repo_manager(effect),
            Event::DialogEffect(WindowId::Confirm, effect) => self.run_confirm(effect),
            Event::DialogEffect(WindowId::Notices, effect) => self.run_notices(effect),
            Event::DialogEffect(_, effect) => self.run_error_dialog(effect),

            Event::Tray(event) => self.on_tray(event)?,
            Event::TrayMenuClosed(action) => self.run_tray(action)?,
            Event::Session(event) => self.on_session(event),
            Event::QueuedError => {
                let effect = self.errors.run_queued(self.is_main_visible());
                self.run_error(effect);
            }
            Event::Failed(error) => self.report(error),
            Event::DrawingFailed(error) => self.on_drawing_failed(error),
            Event::SystemMessageClosed(error_box) => self.errors.closed(error_box),
            Event::LinkOpened(opener, result) => self.finish_open_link(opener, result),
            Event::FolderOpened(opener, result) => self.finish_open_folder(opener, result),
        }
        Ok(())
    }

    /// 重讀每個視窗的 `view()` 與 `next_tick()`，只設變了的部分。
    fn refresh(&mut self) -> Result<()> {
        // 主視窗更新不了時，其他視窗照樣更新。
        let main = match &mut self.ui.main {
            Some(main) => attempt(|| main.refresh(self.host.settings())),
            None => Ok(()),
        };
        if let Some(settings) = &mut self.ui.settings {
            settings.refresh();
        }
        if let Some(repo_manager) = &mut self.ui.repo_manager {
            repo_manager.refresh();
        }
        if let Some(toast) = &mut self.ui.toast
            && let Err(error) = attempt(|| toast.refresh(&self.host))
        {
            self.toast_failed(&error);
        }
        main
    }

    /// 按鍵先問那個視窗的畫面邏輯；回 `true` 是處理掉了。這裡在 Slint 送按鍵的途中，要做的動作一律排進佇列。
    pub fn key_down(&mut self, window: WindowId, press: KeyPress) -> bool {
        let handled = attempt(|| {
            Ok(match window {
                WindowId::Main => self.main_key_down(press),
                WindowId::Settings => self.settings_key_down(press),
                WindowId::RepoManager => self.repo_manager_key_down(press),
                WindowId::Confirm => self.confirm_key_down(press),
                WindowId::Error => self.error_key_down(press),
                WindowId::Notices => self.notices_key_down(press),
                // 提示拿不到焦點。
                WindowId::Toast => false,
            })
        });
        match handled {
            Ok(true) => {
                // 狀態可能變了而沒有動作（例如 Esc 清掉搜尋）：排一個空的，讓畫面重讀。
                self.ui.events.send(Event::Tick(window));
                true
            }
            Ok(false) => false,
            Err(error) => {
                self.ui.events.send(Event::Failed(error));
                true
            }
        }
    }

    // ── 引擎 ────────────────────────────────────────────────────────

    fn on_host_event(&mut self, event: HostEvent) -> Result<()> {
        match event {
            HostEvent::Snapshot(snapshot) => {
                // 一個視窗失敗不影響其他的：主視窗與兩個對話框自己攔，系統匣在這裡攔。
                if let Some(tray) = &mut self.ui.tray
                    && let Err(error) = attempt(|| {
                        let update = tray.controller.apply_snapshot(&snapshot);
                        tray.apply(update)
                    })
                {
                    self.host.report_background_error(APPLY_FAILED_CONTEXT, &error);
                }
                if let Some(repo_manager) = &mut self.ui.repo_manager {
                    repo_manager.logic.on_snapshot(&self.host, Arc::clone(&snapshot));
                }
                if let Some(settings) = &mut self.ui.settings {
                    settings.logic.on_snapshot(&self.host, &snapshot);
                }
                if let Some(main) = &mut self.ui.main {
                    main.logic.on_snapshot(&self.host, snapshot);
                }
            }
            // 先留著，否則提示還沒出現就開始倒數。
            HostEvent::Toast(content) if self.in_native_loop() => self.waiting_toasts.push(HostEvent::Toast(content)),
            HostEvent::Toast(content) => {
                if let Some(toast) = &mut self.ui.toast {
                    let shown = attempt(|| {
                        toast.logic.present(content);
                        toast.refresh(&self.host)
                    });
                    if let Err(error) = shown {
                        self.toast_failed(&error);
                    }
                }
            }
            HostEvent::BackgroundError(banner) => {
                if let Some(main) = &mut self.ui.main {
                    main.logic.show_background_error(banner);
                }
            }
            HostEvent::ActivationRequested => self.open_main_window()?,
            HostEvent::CopyFailedLogFinished(result) => {
                let effect =
                    self.ui.main.as_mut().and_then(|main| main.logic.finish_copy_failed_log(&self.host, result));
                self.run_main(effect);
            }
            HostEvent::SendWriteFinished { run_id, result } => {
                let effect =
                    self.ui.main.as_mut().and_then(|main| main.logic.finish_send_write(&self.host, run_id, result));
                self.run_main(effect);
            }
            HostEvent::VerifyTokenFinished { id, result } => {
                if let Some(settings) = &mut self.ui.settings {
                    let focused = settings.focused_control();
                    let is_active = settings.window.is_active();
                    let effect = settings.logic.finish_save(&mut self.host, id, result, focused, is_active);
                    self.run_settings(effect);
                }
            }
            HostEvent::CheckConnectionFinished { id, result } => {
                if let Some(settings) = &mut self.ui.settings {
                    settings.logic.finish_check_connection(&self.host, id, result);
                }
            }
        }
        Ok(())
    }

    fn on_tick(&mut self, window: WindowId) {
        match window {
            WindowId::Main => {
                let effects = self.ui.main.as_mut().map(|main| main.logic.tick()).unwrap_or_default();
                self.run_main(effects);
            }
            WindowId::Toast => {
                if let Some(toast) = &mut self.ui.toast {
                    toast.logic.tick(&self.host);
                }
            }
            _ => {}
        }
    }

    fn on_window_notice(&mut self, window: WindowId, serial: u32, notice: &WindowNotice) -> Result<()> {
        match window {
            WindowId::Main => self.on_main_window_notice(serial, notice)?,
            WindowId::Settings => self.on_settings_notice(serial, notice)?,
            WindowId::RepoManager => self.on_repo_manager_notice(serial, notice)?,
            WindowId::Confirm => self.on_confirm_notice(serial, notice)?,
            WindowId::Error => self.on_error_notice(serial, notice),
            WindowId::Notices => self.on_notices_notice(serial, notice),
            WindowId::Toast => self.on_toast_notice(serial, notice),
        }
        Ok(())
    }

    // ── 系統匣與系統事件 ─────────────────────────────────────────────

    fn on_tray(&mut self, event: TrayEvent) -> Result<()> {
        match event {
            TrayEvent::Activated { .. } => self.run_tray(Some(TrayAction::Open))?,
            // 第一下已經開了。
            TrayEvent::DoubleClicked { .. } => {}
            // 已經要結束了：選單有自己的訊息迴圈，打開的話要等使用者關掉它才結束得了。
            TrayEvent::MenuRequested { .. } if self.errors.lifetime.is_shutdown_requested() => {}
            TrayEvent::MenuRequested { anchor } => {
                let entries = TrayIconController::menu(self.host.settings()).to_vec();
                self.ui.outside.push(Outside::TrayMenu { entries, anchor });
            }
            TrayEvent::Added => {
                if let Some(main) = &mut self.ui.main {
                    main.logic.set_tray_available(true);
                }
            }
            TrayEvent::AddFailed(error) => {
                if self.ui.main.as_mut().is_some_and(|main| main.logic.tray_failed(&self.host, &error)) {
                    self.open_main_window()?;
                }
            }
        }
        Ok(())
    }

    fn run_tray(&mut self, action: Option<TrayAction>) -> Result<()> {
        let Some(main) = &mut self.ui.main else { return Ok(()) };
        match action {
            None => {}
            Some(TrayAction::Open) => self.open_main_window()?,
            Some(TrayAction::Refresh) => main.logic.refresh_now(&self.host),
            Some(TrayAction::TogglePause) => main.logic.toggle_auto_refresh_paused(&mut self.host),
            Some(TrayAction::OpenDialog(window)) => self.open_dialog(window),
            Some(TrayAction::OpenDataFolder) => self.ui.outside.push(Outside::OpenDataFolder(Opener::Tray)),
            Some(TrayAction::Exit) => {
                main.logic.exit_application();
                self.close_main_window();
            }
        }
        Ok(())
    }

    fn on_session(&mut self, event: SessionEvent) {
        let event = match event {
            SessionEvent::Locked => SystemEvent::Locked,
            SessionEvent::Unlocked => SystemEvent::Unlocked,
            SessionEvent::Suspending => SystemEvent::Suspending,
            SessionEvent::Resumed => SystemEvent::Resumed,
            SessionEvent::TimeChanged => SystemEvent::TimeChanged,
            SessionEvent::NetworkAvailable => SystemEvent::NetworkAvailable,
            SessionEvent::SubscriptionFailed { kind, error } => {
                let context = match kind {
                    SubscriptionKind::Session => SESSION_SUBSCRIPTION_FAILED_CONTEXT,
                    SubscriptionKind::Network => iigy_presenter::session_monitor::NETWORK_SUBSCRIPTION_FAILED_CONTEXT,
                };
                return self.host.report_background_error(context, &error);
            }
            // 引擎自己看得出來（`ResumedAutomatically`），或另外處理（`runtime::end_session`）。
            SessionEvent::ResumedAutomatically
            | SessionEvent::EndSessionRequested
            | SessionEvent::EndSessionCancelled
            | SessionEvent::SessionEnding => return,
        };
        self.host.post(event.command());
    }

    // ── 系統自己的訊息迴圈與它們的結果 ────────────────────────────────

    pub(crate) fn native_loops_changed(&mut self, change: i32) {
        self.native_loops += change;
    }

    /// 系統的選單或訊息框開著，或使用者正抓著視窗：這時建不了新視窗，Slint 要回到自己的訊息迴圈。
    fn in_native_loop(&self) -> bool {
        self.native_loops > 0 || window_control::in_system_loop()
    }

    /// 上面那些結束之後才顯示。引擎每秒都有快照，所以最多晚一秒。
    fn show_waiting_toasts(&mut self) {
        if self.waiting_toasts.is_empty() || self.in_native_loop() {
            return;
        }
        for toast in std::mem::take(&mut self.waiting_toasts) {
            if let Err(error) = attempt(|| self.on_host_event(toast)) {
                self.report(error);
            }
        }
    }

    fn finish_open_link(&mut self, opener: Opener, result: Result<()>) {
        match opener {
            Opener::Main | Opener::Tray => {
                if let Some(main) = &mut self.ui.main {
                    main.logic.finish_open_link(&self.host, result);
                }
            }
            Opener::Settings => {
                if let Some(settings) = &mut self.ui.settings {
                    settings.logic.finish_open_link(&self.host, result);
                }
            }
            Opener::Toast => {
                if let Some(toast) = &mut self.ui.toast {
                    toast.logic.finish_open_link(&self.host, result);
                }
            }
        }
    }

    fn finish_open_folder(&mut self, opener: Opener, result: Result<()>) {
        match opener {
            Opener::Main | Opener::Toast => {
                if let Some(main) = &mut self.ui.main {
                    main.logic.finish_open_data_folder(&self.host, result);
                }
            }
            Opener::Settings => {
                if let Some(settings) = &mut self.ui.settings {
                    settings.logic.finish_open_data_folder(&self.host, result);
                }
            }
            Opener::Tray => {
                if let Some(error_box) = self.errors.finish_open_data_folder(result, self.is_main_visible()) {
                    self.show_error(error_box);
                }
            }
        }
    }

    /// 對話框裡的 Ctrl+C：剪貼簿被別的程式佔用時不提示，再按一次就好。
    pub(crate) fn copy_quietly(&self, text: &str) {
        let _ = clipboard::set_text(self.ui.hidden_window(), text);
    }

    // ── 視窗共用的 ──────────────────────────────────────────────────

    pub(crate) fn dialog_placement(&self, placement: DialogPlacement) -> Placement {
        match placement {
            DialogPlacement::OverMainWindow => self.over_main_window(),
            DialogPlacement::CenterOfScreenInTaskbar => Placement::CenterOfScreen,
        }
    }

    /// 主視窗正在建立、還沒有控制代碼時也擺在螢幕中間。
    pub(crate) fn over_main_window(&self) -> Placement {
        let window = self.ui.main.as_ref().and_then(|main| main.window.as_ref());
        window.and_then(|window| window.window.handle()).map_or(Placement::CenterOfScreen, Placement::CenterOver)
    }

    /// 換了語言：主視窗已經重算了，剩下系統匣與其他開著的視窗。
    pub(crate) fn refresh_language(&mut self) {
        if let Some(tray) = &mut self.ui.tray {
            let update = tray.controller.refresh_language();
            if let Err(error) = tray.apply(update) {
                self.host.report_background_error(APPLY_FAILED_CONTEXT, &error);
            }
        }
        if let Some(repo_manager) = &mut self.ui.repo_manager {
            repo_manager.logic.refresh_language();
        }
        if let Some(error) = &mut self.ui.error {
            error.refresh_language();
        }
        if let Some(notices) = &mut self.ui.notices {
            notices.refresh_language();
        }
    }

    // ── 錯誤與結束 ──────────────────────────────────────────────────

    /// 沒有人處理的錯誤：寫 error.log，跳一次對話框。
    pub(crate) fn report(&mut self, error: CoreError) {
        let effect = self.errors.report(error);
        self.run_error(effect);
    }

    fn on_drawing_failed(&mut self, error: CoreError) {
        let effect = if self.drawing_failures.add(self.host.time().utc_now()) {
            self.errors.report_unrecoverable(&error)
        } else {
            self.errors.report(error)
        };
        self.run_error(effect);
    }

    pub(crate) fn run_error(&mut self, effect: Option<ErrorEffect>) {
        match effect {
            // 排到最後面：等出錯的那件事與已經排好的（可能是結束程式）都處理完才開對話框。
            Some(ErrorEffect::QueueDialog) => self.ui.events.send(Event::QueuedError),
            Some(ErrorEffect::Show(error_box)) => self.show_error(error_box),
            Some(ErrorEffect::Quit) => self.quit(),
            None => {}
        }
    }

    /// 結束訊息迴圈；收尾在 [`crate::startup`]。
    pub(crate) fn quit(&self) {
        // 只有訊息迴圈還沒開始或已經結束時才會失敗，那就不必再結束一次。
        let _ = slint::quit_event_loop();
    }

    /// 照 `app_startup::shut_down` 的順序收尾。
    pub fn shut_down(self) {
        let Self { host, errors, mut ui, .. } = self;
        app_startup::shut_down(&mut ui, Some(host), &errors);
    }

    /// Windows 正在登出或關機：同 [`Self::shut_down`]，但之後不跳任何視窗。
    pub(crate) fn end_session(mut self) {
        self.errors.lifetime.mark_session_ending();
        self.shut_down();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 一分鐘內失敗五次才放棄() {
        let start = DateTimeOffset::from_unix_seconds(1_800_000_000).unwrap();
        let mut failures = DrawingFailures::default();
        let mut add = |seconds| failures.add(start + TimeSpan::from_secs(seconds));
        // 隔很久的不加在一起。
        assert_eq!([0, 70, 140, 210, 280].map(&mut add), [false; 5]);
        assert_eq!([281, 282, 283, 284].map(&mut add), [false, false, false, true]);
        // 時鐘往回調。
        assert!(!add(0));
    }
}
