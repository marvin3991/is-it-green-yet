//! 錯誤對話框（ui/dialogs.slint 的 `ErrorDialog`），以及開不起來時改用的系統訊息框。

use iigy_core::Result;
use iigy_presenter::dialogs::{DialogEffect, ErrorDialogView};
use iigy_presenter::keyboard::KeyOutcome;
use iigy_presenter::unhandled_error_reporter::{ErrorBox, ErrorBoxKind};
use iigy_presenter::window_navigator::DialogPlacement;
use iigy_win::custom_frame::FrameSpec;

use super::confirm::owner_of;
use super::{BORDER, message};
use crate::app::App;
use crate::app_window::{AppWindow, Placement, WindowId, WindowNotice, WindowSpec};
use crate::events::{Event, Events};
use crate::keys::KeyPress;
use crate::outside::Outside;
use crate::ui;

pub struct ErrorWindow {
    pub window: AppWindow<ui::ErrorDialog>,
    view: ErrorDialogView,
}

impl ErrorWindow {
    pub fn new(events: &Events, placement: Placement, view: ErrorDialogView) -> Result<Self> {
        let spec = WindowSpec {
            id: WindowId::Error,
            frame: FrameSpec::default(),
            border: Some(BORDER),
            owner: owner_of(&placement),
            placement,
            modal: true,
        };
        let window = AppWindow::new(events, spec, ui::ErrorDialog::new)?;
        let ui = window.ui();
        ui.set_window_title((&view.title).into());
        ui.set_heading((&view.title).into());
        ui.set_message(message::text_of(&view.message));
        let events = events.clone();
        ui.on_close_clicked(move || events.send(Event::ErrorClosed));
        let mut dialog = Self { window, view };
        dialog.show_labels();
        Ok(dialog)
    }

    /// 開著時換了語言：按鈕與報讀名稱換掉，訊息是當時的內容。
    pub fn refresh_language(&mut self) {
        self.view.refresh_language();
        self.show_labels();
    }

    fn show_labels(&mut self) {
        let ui = self.window.ui();
        ui.set_message_name((&self.view.message_name).into());
        ui.set_ok_label((&self.view.ok_label).into());
    }

    /// 按鍵的動作；第二個值是有沒有處理。
    pub(crate) fn key_down(&self, press: KeyPress) -> KeyOutcome<DialogEffect> {
        let ui = self.window.ui();
        let state = message::state_of(ui.get_message_scrollable(), ui.get_message_has_selection());
        self.view.key_down(press.key, press.modifiers, state)
    }

    pub(crate) fn scroll(&self, effect: &DialogEffect) {
        if let Some(step) = message::scroll_of(effect) {
            self.window.ui().invoke_scroll_message(step);
        }
    }
}

impl App {
    /// 顯示一則錯誤；`errors` 決定用哪一種框。
    pub(crate) fn show_error(&mut self, error_box: ErrorBox) {
        let placement = match error_box.kind {
            ErrorBoxKind::SystemMessageBox => {
                return self.ui.outside.push(Outside::SystemMessage(error_box));
            }
            ErrorBoxKind::Dialog(DialogPlacement::OverMainWindow) => self.over_main_window(),
            ErrorBoxKind::Dialog(DialogPlacement::CenterOfScreenInTaskbar) => Placement::CenterOfScreen,
        };
        match ErrorWindow::new(&self.ui.events, placement, error_box.dialog_view()) {
            Ok(dialog) => {
                self.ui.error = Some(dialog);
                self.showing_error = Some(error_box);
            }
            Err(error) => self.error_failed(error_box, error),
        }
    }

    fn error_failed(&mut self, error_box: ErrorBox, error: iigy_core::CoreError) {
        let effect = self.errors.failed(error_box, error);
        self.run_error(effect);
    }

    pub(crate) fn close_error(&mut self) {
        self.ui.error = None;
        if let Some(error_box) = self.showing_error.take() {
            self.errors.closed(error_box);
        }
    }

    pub(crate) fn on_error_notice(&mut self, serial: u32, notice: &WindowNotice) {
        let Some(dialog) = self.ui.error.as_mut().filter(|dialog| dialog.window.is(serial)) else { return };
        if matches!(notice, WindowNotice::CloseRequested) {
            return self.close_error();
        }
        if let Err(error) = dialog.window.on_notice(notice) {
            self.ui.error = None;
            if let Some(error_box) = self.showing_error.take() {
                self.error_failed(error_box, error);
            }
        } else if matches!(notice, WindowNotice::Painted) {
            // 同系統訊息框的錯誤圖示播的音效，看得到的時候才播。
            (self.ui.setup.outside.play_error_sound)();
        }
    }

    pub(crate) fn error_key_down(&mut self, press: KeyPress) -> bool {
        let Some(dialog) = &self.ui.error else { return false };
        let KeyOutcome { handled, effect } = dialog.key_down(press);
        self.ui.events.extend(effect.map(|effect| Event::DialogEffect(WindowId::Error, effect)));
        handled
    }

    pub(crate) fn run_error_dialog(&mut self, effect: DialogEffect) {
        if let Some(dialog) = &self.ui.error {
            dialog.scroll(&effect);
        }
        match effect {
            DialogEffect::Copy(text) => self.copy_quietly(&text),
            DialogEffect::Close(_) => self.close_error(),
            DialogEffect::Scroll(_) => {}
        }
    }
}
