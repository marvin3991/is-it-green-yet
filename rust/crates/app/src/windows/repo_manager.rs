//! repo 管理頁（ui/repo_manager.slint）。

use iigy_core::Result;
use iigy_presenter::keyboard::KeyOutcome;
use iigy_presenter::repo_manager_view_model::{
    RepoListMetrics, RepoManagerEffect, RepoManagerView, RepoManagerWindow, RepoRowView, column_labels,
};
use iigy_presenter::window_host::WindowHost;
use iigy_presenter::window_navigator::{DialogPlacement, DialogWindow};
use slint::{Global, ModelRc, SharedString, VecModel};

use super::confirm::owner_of;
use super::{BORDER, resizable_frame};
use crate::app::App;
use crate::app_window::{AppWindow, Placement, WindowId, WindowNotice, WindowSpec};
use crate::events::{Event, Events};
use crate::keys::KeyPress;
use crate::rows::KeyedRows;
use crate::ui;

/// 使用者在 repo 管理頁做的事。
#[derive(Debug, PartialEq)]
pub enum RepoManagerEvent {
    CloseClicked,
    SearchEdited(String),
    SkippedOnlyToggled,
    /// 靜音／取消靜音、強制納入／取消強制納入；值是 repo id。
    MuteClicked(i64),
    ForceClicked(i64),
    /// 清單或四欄的寬度變了（第一次排版、調整視窗、捲軸出現或消失、換語言）。
    MetricsChanged(RepoListMetrics),
}

pub struct RepoManager {
    pub window: AppWindow<ui::RepoManagerDialog>,
    pub logic: RepoManagerWindow,
    rows: KeyedRows<i64, RepoRowView, ui::RepoRow>,
    /// 搜尋框裡、已經交給畫面邏輯的文字。只有畫面邏輯自己改掉時（Esc）才寫回搜尋框：打得快時，框裡的字比這裡新，
    /// 寫回去會吃掉剛打的字。
    search_text: String,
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
        let rows = KeyedRows::new();
        connect(window.ui(), events);
        ui::RepoManagerData::get(window.ui()).set_rows(rows.model());
        Ok(Self { window, logic, rows, search_text: String::new(), shown: None })
    }

    pub fn refresh(&mut self) {
        let view = self.logic.view();
        let ui = self.window.ui();
        let data = ui::RepoManagerData::get(ui);
        let old = self.shown.as_ref();
        // 固定的文字只在換語言時變；標題每種語言都不同，用它認。
        if old.is_none_or(|old| old.title != view.title) {
            ui.set_window_title(view.title.into());
            data.set_title(view.title.into());
            data.set_close_label(view.close_label.into());
            data.set_search_name(view.search_accessible_name.into());
            data.set_skipped_only_text(view.skipped_only_text.into());
            data.set_list_name(view.list_accessible_name.into());
            data.set_column_labels(labels());
        }
        // 提示字一直設著：搜尋框自己決定要不要畫，打字的當下就會不見，不必等這裡。
        if let Some(placeholder) = view.search_placeholder {
            data.set_search_placeholder(placeholder.into());
        }
        if self.search_text != view.search_text {
            self.search_text.clone_from(&view.search_text);
            data.set_search_text((&view.search_text).into());
        }
        data.set_skipped_only(view.skipped_only);
        if old.is_none_or(|old| old.count_text != view.count_text) {
            data.set_count_text((&view.count_text).into());
        }
        data.set_compact(view.compact_rows);
        data.set_empty_text(view.empty_text.unwrap_or_default().into());

        self.rows.update(&view.rows, |row| row.repo_id, row_of);
        // 選取的那一列被篩掉就不再選取，之後再出現也不算（同 WPF 的清單）。
        if repo_id(&data.get_selected()).is_some_and(|id| self.rows.position(Some(id)) < 0) {
            data.set_selected(SharedString::new());
        }
        self.shown = Some(view);
    }

    /// 使用者做的事交給畫面邏輯；回傳還要 App 做的。
    pub fn on_event(&mut self, host: &dyn WindowHost, event: RepoManagerEvent) -> Option<RepoManagerEffect> {
        let logic = &mut self.logic;
        match event {
            RepoManagerEvent::CloseClicked => return Some(RepoManagerEffect::Close),
            RepoManagerEvent::SearchEdited(text) => {
                self.search_text.clone_from(&text);
                logic.set_search_text(text);
            }
            RepoManagerEvent::SkippedOnlyToggled => {
                let skipped_only = logic.view().skipped_only;
                logic.set_skipped_only(!skipped_only);
            }
            RepoManagerEvent::MuteClicked(repo_id) => logic.toggle_mute(host, repo_id),
            RepoManagerEvent::ForceClicked(repo_id) => logic.toggle_force(host, repo_id),
            RepoManagerEvent::MetricsChanged(metrics) => logic.set_list_metrics(&metrics),
        }
        None
    }

    pub fn key_down(&mut self, press: KeyPress) -> KeyOutcome<RepoManagerEffect> {
        let search_focused = self.window.ui().get_search_focused();
        self.logic.key_down(press.key, press.modifiers, search_focused)
    }

    pub fn focus_search(&self) {
        self.window.ui().invoke_focus_search();
    }
}

/// callback 只排事件：這時可能正在處理別的事，見 `events`。
fn connect(ui: &ui::RepoManagerDialog, events: &Events) {
    let data = ui::RepoManagerData::get(ui);
    let send = || {
        let events = events.clone();
        move |event| events.send(Event::RepoManager(event))
    };
    let close = send();
    data.on_close_clicked(move || close(RepoManagerEvent::CloseClicked));
    let search = send();
    data.on_search_edited(move |text| search(RepoManagerEvent::SearchEdited(text.into())));
    let skipped = send();
    data.on_skipped_only_toggled(move || skipped(RepoManagerEvent::SkippedOnlyToggled));
    let row_button = |event: fn(i64) -> RepoManagerEvent| {
        let send = send();
        move |id: SharedString| {
            if let Some(id) = repo_id(&id) {
                send(event(id));
            }
        }
    };
    data.on_mute_clicked(row_button(RepoManagerEvent::MuteClicked));
    data.on_force_clicked(row_button(RepoManagerEvent::ForceClicked));
    let metrics = send();
    data.on_metrics_changed(move |list, viewport, scroll_bar, row_insets, columns| {
        metrics(RepoManagerEvent::MetricsChanged(RepoListMetrics {
            list_width: list.into(),
            viewport_width: viewport.into(),
            // `.slint` 檔的清單已經扣掉 ListBox 自己的內距。
            list_padding: 0.0,
            scroll_bar_width: scroll_bar.into(),
            row_insets: row_insets.into(),
            columns_width: columns.into(),
        }));
    });
}

/// `.slint` 檔裡一列的 id；空字串（沒有選取）是 `None`。
fn repo_id(text: &str) -> Option<i64> {
    text.parse().ok()
}

fn labels() -> ui::RepoColumnLabels {
    let [category, status, mute, force] = column_labels().map(|texts| -> ModelRc<SharedString> {
        ModelRc::new(VecModel::from_iter(texts.into_iter().map(SharedString::from)))
    });
    ui::RepoColumnLabels { category, status, mute, force }
}

fn row_of(row: &RepoRowView) -> ui::RepoRow {
    ui::RepoRow {
        id: slint::format!("{}", row.repo_id),
        name: (&row.automation_name).into(),
        full_name: (&row.full_name).into(),
        monitored: row.is_monitored,
        reason: (&row.reason_text).into(),
        category: (&row.category_text).into(),
        status: (&row.status_text).into(),
        mute_text: (&row.mute_button_text).into(),
        mute_name: (&row.mute_automation_name).into(),
        force_text: (&row.force_button_text).into(),
        force_name: (&row.force_automation_name).into(),
        can_force: row.can_toggle_force,
        force_tip: row.force_tooltip.as_deref().unwrap_or_default().into(),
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
        let effect = self.ui.repo_manager.as_mut().and_then(|repo_manager| repo_manager.on_event(&self.host, event));
        if let Some(effect) = effect {
            self.run_repo_manager(effect);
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
        let KeyOutcome { handled, effect } = repo_manager.key_down(press);
        self.ui.events.extend(effect.map(Event::RepoManagerEffect));
        handled
    }

    pub(crate) fn run_repo_manager(&mut self, effect: RepoManagerEffect) {
        match effect {
            RepoManagerEffect::FocusSearch => {
                if let Some(repo_manager) = &self.ui.repo_manager {
                    repo_manager.focus_search();
                }
            }
            RepoManagerEffect::Close => self.close_repo_manager(),
        }
    }
}
