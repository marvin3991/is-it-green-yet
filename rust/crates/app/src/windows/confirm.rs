//! 寫入的確認對話框（ui/dialogs.slint 的 `ConfirmDialog`）。

use iigy_core::Result;
use iigy_presenter::dialogs::{ConfirmButton, ConfirmDialogView, ConfirmTone, DialogEffect};
use iigy_presenter::keyboard::KeyOutcome;
use iigy_win::custom_frame::FrameSpec;

use super::{BORDER, message};
use crate::app::App;
use crate::app_window::{AppWindow, Placement, WindowId, WindowNotice, WindowSpec};
use crate::events::{Event, Events};
use crate::keys::KeyPress;
use crate::ui;

pub struct Confirm {
    pub window: AppWindow<ui::ConfirmDialog>,
    view: ConfirmDialogView,
}

impl Confirm {
    /// 文字在按下選單項目的當下組好，開著時換語言也不更新，所以只設一次。
    pub fn new(events: &Events, placement: Placement, view: ConfirmDialogView) -> Result<Self> {
        let spec = WindowSpec {
            id: WindowId::Confirm,
            frame: FrameSpec::default(),
            border: Some(BORDER),
            owner: owner_of(&placement),
            placement,
            modal: true,
        };
        let window = AppWindow::new(events, spec, ui::ConfirmDialog::new)?;
        let ui = window.ui();
        ui.set_window_title((&view.title).into());
        ui.set_heading((&view.title).into());
        ui.set_message(message::text_of(&view.message));
        ui.set_message_name((&view.message_name).into());
        ui.set_cancel_label((&view.cancel_label).into());
        ui.set_confirm_label((&view.confirm_label).into());
        ui.set_danger(view.confirm_tone == ConfirmTone::Danger);
        let events = events.clone();
        ui.on_answered(move |confirmed| events.send(Event::Confirm(confirmed)));
        Ok(Self { window, view })
    }

    fn focused_button(&self) -> Option<ConfirmButton> {
        let ui = self.window.ui();
        if ui.get_cancel_focused() {
            Some(ConfirmButton::Cancel)
        } else if ui.get_confirm_focused() {
            Some(ConfirmButton::Confirm)
        } else {
            None
        }
    }
}

/// 擺在哪個視窗上面，就屬於哪個視窗。
pub(super) fn owner_of(placement: &Placement) -> Option<iigy_win::WindowHandle> {
    match placement {
        Placement::CenterOver(owner) => Some(*owner),
        _ => None,
    }
}

impl App {
    /// 開不起來也要回答「不要」，否則那筆 run 的寫入項目會一直停用。
    pub(crate) fn open_confirm(&mut self, view: ConfirmDialogView) {
        match Confirm::new(&self.ui.events, self.over_main_window(), view) {
            Ok(confirm) => self.ui.confirm = Some(confirm),
            Err(error) => {
                self.report(error);
                self.answer_confirm(false);
            }
        }
    }

    pub(crate) fn answer_confirm(&mut self, confirmed: bool) {
        self.ui.confirm = None;
        let effect = self.ui.main.as_mut().and_then(|main| main.logic.answer_confirm(confirmed));
        self.run_main(effect);
    }

    pub(crate) fn on_confirm_notice(&mut self, serial: u32, notice: &WindowNotice) -> Result<()> {
        let Some(confirm) = self.ui.confirm.as_mut().filter(|confirm| confirm.window.is(serial)) else {
            return Ok(());
        };
        if matches!(notice, WindowNotice::CloseRequested) {
            self.answer_confirm(false);
            return Ok(());
        }
        let shown = confirm.window.on_notice(notice);
        if shown.is_err() {
            self.answer_confirm(false);
        }
        shown
    }

    pub(crate) fn confirm_key_down(&mut self, press: KeyPress) -> bool {
        let Some(confirm) = &self.ui.confirm else { return false };
        let ui = confirm.window.ui();
        let state = message::state_of(ui.get_message_scrollable(), ui.get_message_has_selection());
        let KeyOutcome { handled, effect } =
            confirm.view.key_down(press.key, press.modifiers, confirm.focused_button(), state);
        self.ui.events.extend(effect.map(|effect| Event::DialogEffect(WindowId::Confirm, effect)));
        handled
    }

    pub(crate) fn run_confirm(&mut self, effect: DialogEffect) {
        if let (Some(confirm), Some(step)) = (&self.ui.confirm, message::scroll_of(&effect)) {
            confirm.window.ui().invoke_scroll_message(step);
        }
        match effect {
            DialogEffect::Copy(text) => self.copy_quietly(&text),
            DialogEffect::Close(confirmed) => self.answer_confirm(confirmed),
            DialogEffect::Scroll(_) => {}
        }
    }
}
