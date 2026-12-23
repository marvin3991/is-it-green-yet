//! repo 管理頁（ui/repo_manager.slint）。

use iigy_core::Result;
use iigy_presenter::keyboard::KeyOutcome;
use iigy_presenter::repo_manager_view_model::{RepoManagerEffect, RepoManagerView, RepoManagerWindow};
use iigy_presenter::window_navigator::{DialogPlacement, DialogWindow};
use slint::Global;

use super::confirm::owner_of;
use super::{BORDER, resizable_frame};
use crate::app::App;
use crate::app_window::{AppWindow, Placement, WindowId, WindowNotice, WindowSpec};
use crate::events::{Event, Events};
use crate::keys::KeyPress;
use crate::ui;

/// 使用者在 repo 管理頁做的事。
#[derive(Debug)]
pub enum RepoManagerEvent {
    CloseClicked,
}

pub struct RepoManager {
    pub window: AppWindow<ui::RepoManagerDialog>,
    pub logic: RepoManagerWindow,
    /// 上一次畫的內容。
    shown: Option<RepoManagerView>,
}

impl RepoManager {
    pub fn new(events: &Events, placement: Placement, logic: RepoManagerWindow) -> Result<Self> {
        let spec = WindowSpec {
            id: WindowId::RepoManager,
            frame: resizable_frame(1),
            border: Some(BORDER),
            owner: owner_of(&placement),
            placement,
            modal: true,
        };
        let window = AppWindow::new(events, spec, ui::RepoManagerDialog::new)?;
        let events = events.clone();
        ui::RepoManagerData::get(window.ui())
            .on_close_clicked(move || events.send(Event::RepoManager(RepoManagerEvent::CloseClicked)));
        Ok(Self { window, logic, shown: None })
    }

    pub fn refresh(&mut self) {
        let view = self.logic.view();
        let ui = self.window.ui();
        let data = ui::RepoManagerData::get(ui);
        if self.shown.as_ref().map(|shown| shown.title) != Some(view.title) {
            ui.set_window_title(view.title.into());
            data.set_title(view.title.into());
            data.set_close_label(view.close_label.into());
        }
        self.shown = Some(view);
    }

    /// 焦點在不在搜尋框。
    fn is_search_focused(&self) -> bool {
        ui::RepoManagerData::get(self.window.ui()).get_search_focused()
    }
}

impl App {
    pub(crate) fn open_repo_manager(&mut self, placement: DialogPlacement) -> Result<()> {
        let placement = self.dialog_placement(placement);
        let logic = RepoManagerWindow::new(&self.host);
        self.ui.repo_manager = Some(RepoManager::new(&self.ui.events, placement, logic)?);
        Ok(())
    }

    pub(crate) fn close_repo_manager(&mut self) {
        if self.ui.repo_manager.take().is_some() {
            self.ui.navigator.closed(DialogWindow::RepoManager);
        }
    }

    pub(crate) fn on_repo_manager(&mut self, event: RepoManagerEvent) {
        match event {
            RepoManagerEvent::CloseClicked => self.close_repo_manager(),
        }
    }

    pub(crate) fn on_repo_manager_notice(&mut self, serial: u32, notice: &WindowNotice) -> Result<()> {
        let open = self.ui.repo_manager.as_mut();
        let Some(repo_manager) = open.filter(|repo_manager| repo_manager.window.is(serial)) else { return Ok(()) };
        if matches!(notice, WindowNotice::CloseRequested) {
            self.close_repo_manager();
            return Ok(());
        }
        let shown = repo_manager.window.on_notice(notice);
        if shown.is_err() {
            self.close_repo_manager();
        }
        shown
    }

    pub(crate) fn repo_manager_key_down(&mut self, press: KeyPress) -> bool {
        let Some(repo_manager) = &mut self.ui.repo_manager else { return false };
        let search_focused = repo_manager.is_search_focused();
        let KeyOutcome { handled, effect } = repo_manager.logic.key_down(press.key, press.modifiers, search_focused);
        self.ui.events.extend(effect.map(Event::RepoManagerEffect));
        handled
    }

    pub(crate) fn run_repo_manager(&mut self, effect: RepoManagerEffect) {
        match effect {
            RepoManagerEffect::FocusSearch => {
                if let Some(repo_manager) = &self.ui.repo_manager {
                    repo_manager.window.ui().invoke_focus_search();
                }
            }
            RepoManagerEffect::Close => self.close_repo_manager(),
        }
    }
}
