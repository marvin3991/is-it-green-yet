//! 啟動到結束的順序（`iigy-presenter` README 的「啟動與結束」）。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use iigy_core::Result;
use iigy_core::error::attempt;
use iigy_core::logging::SecretRedactor;
use iigy_core::time::{DateTimeOffset, TimeProvider};
use iigy_presenter::app_startup::{APP_TITLE, Launch, LaunchOutcome, Launched, launch, shut_down};
use iigy_presenter::dialogs::DialogEffect;
use iigy_presenter::unhandled_error_reporter::{AppErrors, ErrorBox, ErrorEffect};
use iigy_win::{HiddenWindow, SystemClock, clipboard, message_box, process_info};

use crate::app::App;
use crate::app_window::{Placement, WindowId, WindowNotice, platform_error};
use crate::events::{Event, Events};
use crate::platform;
use crate::runtime::{self, Pump, Runtime};
use crate::setup::Setup;
use crate::shell::Ui;
use crate::windows::ErrorWindow;

/// 執行檔的 `main`。
pub fn main() {
    // 通知的時間界線是程式啟動時間，在做任何耗時的事之前記下來。
    let started_at_utc = SystemClock.utc_now();
    // 要在建立任何視窗或連線之前。做不到時照常啟動，只是少一層保護。
    let _ = process_info::load_system_libraries_only();
    // 換不了目前的資料夾時照常啟動：程式裡的路徑都是絕對路徑。
    let _ = process_info::use_system_directory();
    process_info::suppress_critical_error_dialogs();
    process_info::install_failure_guard(|_| {});
    match Setup::for_this_user() {
        Ok(setup) => run(setup, started_at_utc),
        // 問不到使用者的資料夾：連 error.log 要寫在哪裡都不知道。
        Err(error) => message_box::show_error(None, APP_TITLE, &error.to_string()),
    }
}

/// 從啟動跑到結束。`main` 以外也給測試與 `examples/demo.rs` 用，環境由 `setup` 決定。
pub fn run(setup: Setup, started_at_utc: DateTimeOffset) {
    run_with(setup, started_at_utc, |_| {});
}

/// 同 [`run`]，訊息迴圈開始之前先呼叫 `ready`，測試用它安排之後要做的事。
pub fn run_with(setup: Setup, started_at_utc: DateTimeOffset, ready: impl FnOnce(&Rc<Runtime>)) {
    let mut errors = AppErrors::new(setup.paths.error_log_path(), Arc::new(SecretRedactor::new()));
    let start = Launch {
        paths: setup.paths.clone(),
        time: setup.time.clone(),
        started_at_utc,
        display_culture: setup.display_culture.clone(),
        arguments: setup.arguments.clone(),
    };
    let mut ui = match Ui::new(setup) {
        Ok(ui) => ui,
        // 連隱藏視窗都建不起來，自己的對話框也不可能開得了。
        Err(error) => return message_box::show_error(None, APP_TITLE, &errors.unexpected_message(&error)),
    };

    match launch(&mut ui, start, &mut errors) {
        Launched { host: Some(host), outcome: LaunchOutcome::Running } => {
            let runtime = Runtime::start(App::new(host, errors, ui));
            ready(&runtime);
            let finished = run_event_loop();
            if let Some(mut app) = runtime.finish() {
                if let Err(error) = finished {
                    // 訊息迴圈自己結束了：同一個行程開不了第二個，只能收尾之後通知使用者。
                    let _ = app.errors.report_unrecoverable(&error);
                }
                app.shut_down();
            }
        }
        Launched { host, outcome } => {
            if let LaunchOutcome::Failed(error_box) = outcome {
                show_startup_failure(&ui, &mut errors, error_box);
            }
            shut_down(&mut ui, host, &errors);
        }
    }
}

fn run_event_loop() -> Result<()> {
    attempt(|| slint::run_event_loop_until_quit().map_err(platform_error))
}

// ── 啟動失敗的錯誤對話框 ──────────────────────────────────────────────

/// 這時沒有 `AppHost`，所以沒有 [`App`]：只有一個對話框，關掉就返回。
fn show_startup_failure(ui: &Ui, errors: &mut AppErrors, error_box: ErrorBox) {
    let shown = attempt(|| {
        platform::select(&ui.events)?;
        let dialog = ErrorWindow::new(&ui.events, Placement::CenterOfScreen, error_box.dialog_view())?;
        let pump = Rc::new(FailurePump {
            events: ui.events.clone(),
            setup: ui.setup.clone(),
            window: ui.hidden_window().clone(),
            dialog: RefCell::new(Some(dialog)),
            failure: Cell::new(None),
        });
        runtime::set_current(&pump);
        let weak = Rc::downgrade(&pump);
        ui.events.set_key_handler(move |_, press| {
            let Some(pump) = weak.upgrade() else { return false };
            let Ok(dialog) = pump.dialog.try_borrow() else { return false };
            let Some(outcome) = dialog.as_ref().map(|dialog| dialog.key_down(press)) else { return false };
            pump.events.extend(outcome.effect.map(|effect| Event::DialogEffect(WindowId::Error, effect)));
            outcome.handled
        });
        pump.pump();
        run_event_loop()?;
        pump.failure.take().map_or(Ok(()), Err)
    });
    match shown {
        Ok(()) => errors.closed(error_box),
        Err(error) => {
            // 自己的對話框開不起來：改用系統訊息框，訊息不能消失。
            if let Some(ErrorEffect::Show(error_box)) = errors.failed(error_box, error) {
                (ui.setup.outside.show_message)(APP_TITLE, &error_box.message);
                errors.closed(error_box);
            }
        }
    }
}

struct FailurePump {
    events: Events,
    setup: Rc<Setup>,
    window: HiddenWindow,
    dialog: RefCell<Option<ErrorWindow>>,
    failure: Cell<Option<iigy_core::CoreError>>,
}

impl FailurePump {
    /// 回 `true` 時對話框該關了。
    fn handle(&self, event: &Event) -> Result<bool> {
        let mut dialog = self.dialog.borrow_mut();
        let Some(dialog) = dialog.as_mut() else { return Ok(false) };
        Ok(match event {
            Event::Window { notice: WindowNotice::CloseRequested, .. }
            | Event::ErrorClosed
            | Event::DialogEffect(_, DialogEffect::Close(_)) => true,
            Event::Window { notice, .. } => {
                dialog.window.on_notice(notice)?;
                // 音效與複製同平常的錯誤對話框（windows/error.rs）。
                if matches!(notice, WindowNotice::Painted) {
                    (self.setup.outside.play_error_sound)();
                }
                false
            }
            Event::DialogEffect(_, effect) => {
                dialog.scroll(effect);
                if let DialogEffect::Copy(text) = effect {
                    let _ = clipboard::set_text(&self.window, text);
                }
                false
            }
            _ => false,
        })
    }
}

impl Pump for FailurePump {
    fn pump(&self) {
        while let Some(event) = self.events.next() {
            match attempt(|| self.handle(&event)) {
                Ok(false) => {}
                closed => {
                    self.failure.set(closed.err());
                    self.dialog.take();
                    let _ = slint::quit_event_loop();
                }
            }
        }
    }

    fn events(&self) -> &Events {
        &self.events
    }

    fn end_session(&self) {
        // 還沒啟動完成，沒有東西要存。
        let _ = slint::quit_event_loop();
    }
}
