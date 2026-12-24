//! 授權與第三方聲明（ui/dialogs.slint 的 `NoticesDialog`），從設定頁打開。

use iigy_core::Result;
use iigy_presenter::dialogs::{DialogEffect, NoticesDialogView};
use iigy_presenter::keyboard::KeyOutcome;

use super::confirm::owner_of;
use super::{BORDER, message, resizable_frame};
use crate::app::App;
use crate::app_window::{AppWindow, Placement, WindowId, WindowNotice, WindowSpec};
use crate::events::{Event, Events};
use crate::keys::KeyPress;
use crate::ui;

#[derive(Debug)]
pub enum NoticesEvent {
    CloseClicked,
}

pub struct Notices {
    pub window: AppWindow<ui::NoticesDialog>,
    view: NoticesDialogView,
}

impl Notices {
    pub fn new(events: &Events, placement: Placement, view: NoticesDialogView) -> Result<Self> {
        let spec = WindowSpec {
            id: WindowId::Notices,
            frame: resizable_frame(1),
            border: Some(BORDER),
            owner: owner_of(&placement),
            placement,
            modal: true,
        };
        let window = AppWindow::new(events, spec, ui::NoticesDialog::new)?;
        window.ui().set_message((&view.message).into());
        if events.is_keyboard_used_last() {
            window.ui().invoke_show_focus();
        }
        let events = events.clone();
        window.ui().on_close_clicked(move || events.send(Event::Notices(NoticesEvent::CloseClicked)));
        let dialog = Self { window, view };
        dialog.show_labels();
        Ok(dialog)
    }

    pub fn refresh_language(&mut self) {
        self.view.refresh_language();
        self.show_labels();
    }

    fn show_labels(&self) {
        let ui = self.window.ui();
        ui.set_window_title((&self.view.title).into());
        ui.set_heading((&self.view.title).into());
        ui.set_message_name((&self.view.message_name).into());
        ui.set_close_label((&self.view.close_label).into());
    }

    pub fn key_down(&self, press: KeyPress) -> KeyOutcome<DialogEffect> {
        let state = message::state_of!(self.window.ui());
        self.view.key_down(press.key, press.modifiers, state)
    }

    pub fn scroll(&self, effect: &DialogEffect) {
        if let Some(step) = message::scroll_of(effect) {
            self.window.ui().invoke_scroll_message(step);
        }
    }
}

impl App {
    /// 擁有者是設定頁。
    pub(crate) fn open_notices(&mut self, view: NoticesDialogView) {
        let owner = self.ui.settings.as_ref().and_then(|settings| settings.window.handle());
        let placement = owner.map_or(Placement::CenterOfScreen, Placement::CenterOver);
        match Notices::new(&self.ui.events, placement, view) {
            Ok(notices) => self.ui.notices = Some(notices),
            Err(error) => self.finish_notices(Err(error)),
        }
    }

    fn finish_notices(&mut self, result: Result<()>) {
        self.ui.notices = None;
        if let Some(settings) = &mut self.ui.settings {
            settings.logic.finish_show_notices(&self.host, result);
        }
    }

    pub(crate) fn on_notices(&mut self, event: NoticesEvent) {
        match event {
            NoticesEvent::CloseClicked => self.finish_notices(Ok(())),
        }
    }

    pub(crate) fn on_notices_notice(&mut self, serial: u32, notice: &WindowNotice) {
        let Some(notices) = self.ui.notices.as_mut().filter(|notices| notices.window.is(serial)) else { return };
        if matches!(notice, WindowNotice::CloseRequested) {
            return self.finish_notices(Ok(()));
        }
        if let Err(error) = notices.window.on_notice(notice) {
            self.finish_notices(Err(error));
        }
    }

    pub(crate) fn notices_key_down(&mut self, press: KeyPress) -> bool {
        let Some(notices) = &self.ui.notices else { return false };
        let KeyOutcome { handled, effect } = notices.key_down(press);
        self.ui.events.extend(effect.map(|effect| Event::DialogEffect(WindowId::Notices, effect)));
        handled
    }

    pub(crate) fn run_notices(&mut self, effect: DialogEffect) {
        if let Some(notices) = &self.ui.notices {
            notices.scroll(&effect);
        }
        match effect {
            DialogEffect::Copy(text) => self.copy_quietly(&text),
            DialogEffect::Close(_) => self.finish_notices(Ok(())),
            DialogEffect::Scroll(_) => {}
        }
    }
}
