//! 設定頁（ui/settings.slint）。

use iigy_core::Result;
use iigy_presenter::keyboard::KeyOutcome;
use iigy_presenter::settings_view_model::{PatText, SettingsControl, SettingsEffect, SettingsView, SettingsWindow};
use iigy_presenter::window_navigator::{DialogPlacement, DialogWindow};
use slint::Global;

use super::confirm::owner_of;
use super::{BORDER, resizable_frame};
use crate::app::App;
use crate::app_window::{AppWindow, Placement, WindowId, WindowNotice, WindowSpec};
use crate::events::{Event, Events, Opener};
use crate::keys::KeyPress;
use crate::outside::Outside;
use crate::ui;

/// 使用者在設定頁做的事。
#[derive(Debug)]
pub enum SettingsEvent {
    /// 按了按鈕或連結。
    Pressed(SettingsControl),
}

pub struct Settings {
    pub window: AppWindow<ui::SettingsDialog>,
    pub logic: SettingsWindow,
    /// 上一次畫的內容。
    shown: Option<SettingsView>,
}

impl Settings {
    pub fn new(events: &Events, placement: Placement, logic: SettingsWindow) -> Result<Self> {
        let spec = WindowSpec {
            id: WindowId::Settings,
            frame: resizable_frame(1),
            border: Some(BORDER),
            owner: owner_of(&placement),
            placement,
            modal: true,
        };
        let window = AppWindow::new(events, spec, ui::SettingsDialog::new)?;
        let events = events.clone();
        ui::SettingsData::get(window.ui()).on_close_clicked(move || {
            events.send(Event::Settings(SettingsEvent::Pressed(SettingsControl::TitleClose)))
        });
        Ok(Self { window, logic, shown: None })
    }

    pub fn refresh(&mut self) {
        let view = self.logic.view();
        let ui = self.window.ui();
        let data = ui::SettingsData::get(ui);
        if self.shown.as_ref().map(|shown| shown.title) != Some(view.title) {
            ui.set_window_title(view.title.into());
            data.set_title(view.title.into());
            data.set_close_label((&SettingsControl::TitleClose.label()).into());
        }
        self.shown = Some(view);
    }

    /// 焦點在哪個元件；不在任何一個上面時是 `None`。
    pub fn focused_control(&self) -> Option<SettingsControl> {
        let index = ui::SettingsData::get(self.window.ui()).get_focused();
        SettingsControl::TAB_ORDER.get(usize::try_from(index).ok()?).copied()
    }

    /// 把焦點移到這個元件。
    fn focus(&self, control: SettingsControl) {
        let index = SettingsControl::TAB_ORDER.iter().position(|other| *other == control).expect("every control");
        self.window.ui().invoke_focus_control(i32::try_from(index).expect("a small index"));
    }

    /// 讀出 PAT 輸入框的內容並立刻清空。
    fn take_pat(&self) -> PatText {
        let data = ui::SettingsData::get(self.window.ui());
        let text = data.get_pat();
        self.clear_pat();
        PatText::new(text.into())
    }

    fn clear_pat(&self) {
        ui::SettingsData::get(self.window.ui()).set_pat(slint::SharedString::new());
    }
}

impl App {
    pub(crate) fn open_settings(&mut self, placement: DialogPlacement) -> Result<()> {
        let placement = self.dialog_placement(placement);
        let logic = SettingsWindow::new(&self.host);
        self.ui.settings = Some(Settings::new(&self.ui.events, placement, logic)?);
        Ok(())
    }

    /// 任何原因關閉都走這裡：清空 PAT，存過設定的話套用到其他視窗。
    pub(crate) fn close_settings(&mut self) {
        self.ui.notices = None;
        let Some(settings) = self.ui.settings.take() else { return };
        settings.clear_pat();
        self.ui.navigator.closed(DialogWindow::Settings);
        let Settings { window, logic, .. } = settings;
        drop(window);
        if logic.close()
            && self.ui.main.as_mut().is_some_and(|main| main.logic.apply_saved_settings(self.host.settings()))
        {
            self.refresh_language();
        }
    }

    pub(crate) fn on_settings(&mut self, event: SettingsEvent) {
        let Some(settings) = &mut self.ui.settings else { return };
        let effect = match event {
            SettingsEvent::Pressed(control) => settings.logic.press(control),
        };
        self.run_settings(effect);
    }

    pub(crate) fn on_settings_notice(&mut self, serial: u32, notice: &WindowNotice) -> Result<()> {
        let Some(settings) = self.ui.settings.as_mut().filter(|settings| settings.window.is(serial)) else {
            return Ok(());
        };
        if matches!(notice, WindowNotice::CloseRequested) {
            self.close_settings();
            return Ok(());
        }
        let shown = settings.window.on_notice(notice);
        if shown.is_err() {
            self.close_settings();
        }
        shown
    }

    pub(crate) fn settings_key_down(&mut self, press: KeyPress) -> bool {
        let Some(settings) = &mut self.ui.settings else { return false };
        let focused = settings.focused_control();
        let KeyOutcome { handled, effect } = settings.logic.key_down(press.key, press.modifiers, focused);
        self.ui.events.extend(effect.map(Event::SettingsEffect));
        handled
    }

    /// 設定頁的畫面邏輯要的動作。`finish_…` 可能再給下一個動作。
    pub(crate) fn run_settings(&mut self, effect: impl Into<Option<SettingsEffect>>) {
        let (Some(effect), Some(settings)) = (effect.into(), &mut self.ui.settings) else { return };
        match effect {
            SettingsEffect::ClearPatBox => settings.clear_pat(),
            SettingsEffect::Save => {
                let focused = settings.focused_control();
                let pat = settings.take_pat();
                let effect = settings.logic.save(&mut self.host, focused, pat);
                self.run_settings(effect);
            }
            SettingsEffect::VerifyToken(request) => self.host.verify_token(request),
            SettingsEffect::CheckConnection(request) => self.host.check_connection(request),
            SettingsEffect::OpenDataFolder => self.ui.outside.push(Outside::OpenDataFolder(Opener::Settings)),
            SettingsEffect::OpenLink(uri) => self.ui.outside.push(Outside::OpenLink(Opener::Settings, uri)),
            SettingsEffect::ShowNotices(view) => self.open_notices(view),
            SettingsEffect::Focus(control) => {
                // 先畫好：停用中的元件收不到焦點，而它可能剛剛才恢復。
                settings.refresh();
                settings.focus(control);
            }
            SettingsEffect::Close => self.close_settings(),
        }
    }
}
