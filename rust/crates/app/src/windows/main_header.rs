//! 主視窗清單以外的部分：標題列、橫幅、摘要與自動更新、篩選列、空狀態、訊息條，以及它們的下拉（ui/main/header.slint）。

use std::cell::RefCell;
use std::rc::Rc;

use iigy_presenter::filter_view_model::FilterField;
use iigy_presenter::main_view_model::{ActionButton, BannerTone, BannerView, EmptyStateView, MainAction, SummaryView};
use iigy_presenter::main_window::keyboard::FocusTarget;
use iigy_presenter::main_window::view::{
    Dropdown, DropdownChoice, DropdownItem, DropdownView, FilterBarView, FilterButtonView, MainView, TitleBarView,
};
use iigy_presenter::window_navigator::DialogWindow;
use slint::{Global, Model, VecModel};

use super::on_one_line;
use crate::app::App;
use crate::events::{Event, Events};
use crate::ui;

/// 使用者在這一區做的事。
#[derive(Debug)]
pub enum HeaderEvent {
    CloseClicked,
    PinClicked,
    /// 標題列的 repo 管理與設定，以及橫幅、空狀態、「清除篩選」的按鈕。
    ActionClicked(MainAction),
    /// 橫幅的 ✕。
    BannerDismissed,
    /// 篩選或「自動更新」的按鈕。
    DropdownToggled(Dropdown),
    /// 點了下拉的外面。
    DropdownDismissed,
    OptionChosen(DropdownChoice),
    /// 搜尋框現在的文字。
    SearchEdited(String),
    AttentionToggled,
}

/// 主視窗收到系統匣之後還要記得的（篩選與搜尋文字在畫面邏輯裡，不必記）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HeaderState {
    /// 有鍵盤焦點的控制項。
    pub focused: ui::HeaderControl,
    /// 搜尋框裡選取的範圍，從這裡到插入點（位元組）。
    pub search_anchor: i32,
    pub search_cursor: i32,
}

/// 接到 `.slint` 檔的模型，以及上一次畫的內容。
pub struct Header {
    banner_buttons: Rc<VecModel<ui::HeaderButton>>,
    summary_parts: Rc<VecModel<slint::SharedString>>,
    filters: Rc<VecModel<ui::FilterButton>>,
    empty_buttons: Rc<VecModel<ui::HeaderButton>>,
    options: Rc<VecModel<ui::MenuEntry>>,
    /// 畫在下拉裡的每一項按下去的意思。按下的當下就換好：事件排隊的期間選項可能增減，「第幾項」會變成別的。
    choices: Rc<RefCell<Vec<DropdownChoice>>>,
    shown: Option<Shown>,
    /// 搜尋框裡的文字，就目前處理完的事件來說。畫面邏輯的文字和它不同時才改搜尋框：
    /// 使用者打字比事件快，每次都設回去會吃掉後面打的字。
    search_text: String,
}

/// 上一次畫的內容；`filter_bar` 的搜尋文字另外看（[`Header::search_text`]）。
struct Shown {
    title_bar: TitleBarView,
    topmost: bool,
    banner: Option<BannerView>,
    summary: Rc<SummaryView>,
    refresh_mode_text: String,
    filter_bar: FilterBarView,
    empty_state: Option<EmptyStateView>,
    dropdown: Option<DropdownView>,
    snackbar: Option<String>,
}

impl Header {
    /// `title` 是視窗的標題（試用版會標出來）。
    pub fn connect(ui: &ui::MainWindow, events: &Events, title: &str) -> Self {
        let header = Self {
            banner_buttons: Rc::default(),
            summary_parts: Rc::default(),
            filters: Rc::default(),
            empty_buttons: Rc::default(),
            options: Rc::default(),
            choices: Rc::default(),
            shown: None,
            search_text: String::new(),
        };
        let data = ui::HeaderData::get(ui);
        data.set_title(title.into());
        data.set_banner_buttons(header.banner_buttons.clone().into());
        data.set_summary_parts(header.summary_parts.clone().into());
        data.set_filters(header.filters.clone().into());
        data.set_empty_buttons(header.empty_buttons.clone().into());
        data.set_options(header.options.clone().into());

        let send = {
            let events = events.clone();
            move |event| events.send(Event::Header(event))
        };
        let (close, pin, dismiss) = (send.clone(), send.clone(), send.clone());
        data.on_close_clicked(move || close(HeaderEvent::CloseClicked));
        data.on_pin_clicked(move || pin(HeaderEvent::PinClicked));
        data.on_banner_dismissed(move || dismiss(HeaderEvent::BannerDismissed));
        let act = send.clone();
        data.on_action_clicked(move |action| act(HeaderEvent::ActionClicked(action_of(action))));
        let toggle = send.clone();
        data.on_dropdown_toggled(move |dropdown| {
            if let Some(dropdown) = dropdown_of(dropdown) {
                toggle(HeaderEvent::DropdownToggled(dropdown));
            }
        });
        let dismiss = send.clone();
        data.on_dropdown_dismissed(move || dismiss(HeaderEvent::DropdownDismissed));
        let (choose, choices) = (send.clone(), header.choices.clone());
        data.on_option_chosen(move |index| {
            let choice = usize::try_from(index).ok().and_then(|index| choices.borrow().get(index).cloned());
            if let Some(choice) = choice {
                choose(HeaderEvent::OptionChosen(choice));
            }
        });
        let edit = send.clone();
        data.on_search_edited(move |text| edit(HeaderEvent::SearchEdited(text.into())));
        data.on_attention_toggled(move || send(HeaderEvent::AttentionToggled));
        header
    }

    pub fn refresh(&mut self, ui: &ui::MainWindow, view: &MainView) {
        let data = ui::HeaderData::get(ui);
        let shown = self.shown.take();
        // 上一次畫的和現在一樣就不碰。
        let changed = |same: fn(&Shown, &MainView) -> bool| !shown.as_ref().is_some_and(|shown| same(shown, view));

        if changed(|shown, view| shown.title_bar == view.title_bar && shown.topmost == view.topmost) {
            data.set_pin_label(view.title_bar.pin_label.into());
            data.set_pinned(view.topmost);
            data.set_repo_manager_label(view.title_bar.repo_manager_label.into());
            data.set_settings_label(view.title_bar.settings_label.into());
            data.set_close_label(view.title_bar.close_label.into());
        }
        if changed(|shown, view| shown.banner == view.banner) {
            self.draw_banner(&data, view.banner.as_ref());
        }
        if changed(|shown, view| shown.summary == view.summary) {
            data.set_summary((&view.summary.text).into());
            sync(&self.summary_parts, view.summary.parts.iter().map(Into::into));
        }
        if changed(|shown, view| shown.refresh_mode_text == view.refresh_mode_text) {
            data.set_refresh_mode_text((&view.refresh_mode_text).into());
        }
        if changed(|shown, view| shown.filter_bar == view.filter_bar) {
            self.draw_filter_bar(&data, &view.filter_bar);
        }
        if changed(|shown, view| shown.empty_state == view.empty_state) {
            self.draw_empty_state(&data, view.empty_state.as_ref());
        }
        if changed(|shown, view| shown.dropdown == view.dropdown) {
            self.draw_dropdown(&data, view.dropdown.as_ref());
        }
        if changed(|shown, view| shown.snackbar == view.snackbar) {
            data.set_message(view.snackbar.as_deref().unwrap_or_default().into());
        }

        self.shown = Some(Shown {
            title_bar: view.title_bar.clone(),
            topmost: view.topmost,
            banner: view.banner.clone(),
            summary: view.summary.clone(),
            refresh_mode_text: view.refresh_mode_text.clone(),
            filter_bar: view.filter_bar.clone(),
            empty_state: view.empty_state.clone(),
            dropdown: view.dropdown.clone(),
            snackbar: view.snackbar.clone(),
        });
    }

    fn draw_banner(&self, data: &ui::HeaderData<'_>, banner: Option<&BannerView>) {
        let Some(banner) = banner else {
            data.set_banner_text("".into());
            return sync(&self.banner_buttons, []);
        };
        data.set_banner_text((&banner.text).into());
        data.set_banner_tone(match banner.tone {
            BannerTone::Warning => ui::BannerTone::Warning,
            BannerTone::Danger => ui::BannerTone::Danger,
        });
        data.set_banner_dismiss_label(banner.dismiss_label.unwrap_or_default().into());
        sync(&self.banner_buttons, banner.buttons.iter().map(button_of));
    }

    fn draw_filter_bar(&mut self, data: &ui::HeaderData<'_>, bar: &FilterBarView) {
        sync(&self.filters, bar.fields.iter().map(filter_of));
        data.set_search_label(bar.search_accessible_name.into());
        data.set_search_placeholder(bar.search_placeholder.unwrap_or_default().into());
        if self.search_text != bar.search_text {
            data.set_search_text((&bar.search_text).into());
            self.search_text.clone_from(&bar.search_text);
        }
        data.set_attention_text(bar.attention_only_text.into());
        data.set_attention(bar.attention_only);
        data.set_clear_text(bar.clear_filters_text.unwrap_or_default().into());
    }

    fn draw_empty_state(&self, data: &ui::HeaderData<'_>, empty: Option<&EmptyStateView>) {
        data.set_empty_title(empty.map(|empty| empty.title.as_str()).unwrap_or_default().into());
        data.set_empty_detail(empty.map(|empty| empty.detail).unwrap_or_default().into());
        sync(&self.empty_buttons, empty.iter().flat_map(|empty| &empty.buttons).map(button_of));
    }

    fn draw_dropdown(&self, data: &ui::HeaderData<'_>, dropdown: Option<&DropdownView>) {
        let items = dropdown.map(|dropdown| dropdown.items.as_slice()).unwrap_or_default();
        self.choices.replace(items.iter().map(|item| item.choice.clone()).collect());
        sync(&self.options, items.iter().map(option_of));
        data.set_dropdown(dropdown.map_or(ui::HeaderDropdown::None, |dropdown| dropdown_name(dropdown.dropdown)));
    }

    /// 焦點在這一區需要特別處理的地方（搜尋框）時回傳，其他是 `None`。
    pub fn focus_target(&self, ui: &ui::MainWindow) -> Option<FocusTarget> {
        ui.get_search_focused().then_some(FocusTarget::SearchBox)
    }

    /// 焦點移到搜尋框並選取全部文字。
    pub fn focus_search(&self, ui: &ui::MainWindow) {
        ui.invoke_focus_search();
    }

    pub fn state(&self, ui: &ui::MainWindow) -> HeaderState {
        HeaderState {
            focused: ui.invoke_focused_control(),
            search_anchor: ui.get_search_anchor(),
            search_cursor: ui.get_search_cursor(),
        }
    }

    /// 內容畫好之後才呼叫：停用的按鈕拿不到焦點，搜尋框也要先有文字才選得起來。
    pub fn restore(&self, ui: &ui::MainWindow, state: &HeaderState) {
        ui.invoke_focus_control(state.focused);
        // 沒有焦點時不選：Slint 會把插入點畫出來。
        if state.focused == ui::HeaderControl::Search {
            ui.invoke_select_in_search(state.search_anchor, state.search_cursor);
        }
    }
}

/// 換成 `rows`，一樣的列不通知：上面的焦點與滑過的狀態都留著。
fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: impl IntoIterator<Item = T>) {
    let mut count = 0;
    for row in rows {
        match model.row_data(count) {
            Some(shown) if shown == row => {}
            Some(_) => model.set_row_data(count, row),
            None => model.push(row),
        }
        count += 1;
    }
    while model.row_count() > count {
        model.remove(count);
    }
}

fn button_of(button: &ActionButton) -> ui::HeaderButton {
    let action = match button.action {
        MainAction::RecheckAuth => ui::HeaderAction::RecheckAuth,
        MainAction::RetryNow => ui::HeaderAction::RetryNow,
        MainAction::OpenDialog(DialogWindow::Settings) => ui::HeaderAction::OpenSettings,
        MainAction::OpenDialog(DialogWindow::RepoManager) => ui::HeaderAction::OpenRepoManager,
        MainAction::OpenDataFolder => ui::HeaderAction::OpenFolder,
        MainAction::ClearFilters => ui::HeaderAction::ClearFilters,
    };
    ui::HeaderButton { text: button.text.into(), action }
}

/// [`button_of`] 的反方向。
fn action_of(action: ui::HeaderAction) -> MainAction {
    match action {
        ui::HeaderAction::RecheckAuth => MainAction::RecheckAuth,
        ui::HeaderAction::RetryNow => MainAction::RetryNow,
        ui::HeaderAction::OpenSettings => MainAction::OpenDialog(DialogWindow::Settings),
        ui::HeaderAction::OpenRepoManager => MainAction::OpenDialog(DialogWindow::RepoManager),
        ui::HeaderAction::OpenFolder => MainAction::OpenDataFolder,
        ui::HeaderAction::ClearFilters => MainAction::ClearFilters,
    }
}

const DROPDOWNS: [(ui::HeaderDropdown, Dropdown); 7] = [
    (ui::HeaderDropdown::Repo, Dropdown::Filter(FilterField::Repo)),
    (ui::HeaderDropdown::Workflow, Dropdown::Filter(FilterField::Workflow)),
    (ui::HeaderDropdown::Event, Dropdown::Filter(FilterField::Event)),
    (ui::HeaderDropdown::Status, Dropdown::Filter(FilterField::Status)),
    (ui::HeaderDropdown::Branch, Dropdown::Filter(FilterField::Branch)),
    (ui::HeaderDropdown::Actor, Dropdown::Filter(FilterField::Actor)),
    (ui::HeaderDropdown::RefreshMode, Dropdown::RefreshMode),
];

fn dropdown_of(name: ui::HeaderDropdown) -> Option<Dropdown> {
    DROPDOWNS.iter().find(|(known, _)| *known == name).map(|(_, dropdown)| *dropdown)
}

fn dropdown_name(dropdown: Dropdown) -> ui::HeaderDropdown {
    let known = DROPDOWNS.iter().find(|(_, known)| *known == dropdown);
    known.map_or(ui::HeaderDropdown::None, |(name, _)| *name)
}

fn filter_of(button: &FilterButtonView) -> ui::FilterButton {
    ui::FilterButton {
        text: (&button.label).into(),
        automation_id: button.automation_id.into(),
        selected: button.has_selection,
        enabled: button.enabled,
    }
}

fn option_of(item: &DropdownItem) -> ui::MenuEntry {
    ui::MenuEntry { text: on_one_line(&item.text), enabled: true, checked: item.checked, ..Default::default() }
}

impl App {
    pub(crate) fn on_header(&mut self, event: HeaderEvent) {
        let Some(main) = &mut self.ui.main else { return };
        let (logic, host) = (&mut main.logic, &mut self.host);
        match event {
            HeaderEvent::CloseClicked => self.close_main_window(),
            HeaderEvent::PinClicked => logic.toggle_pin(host),
            HeaderEvent::ActionClicked(action) => {
                let effect = logic.perform(host, action);
                self.run_main(effect);
            }
            HeaderEvent::BannerDismissed => logic.dismiss_banner(),
            HeaderEvent::DropdownToggled(dropdown) => logic.toggle_dropdown(dropdown),
            HeaderEvent::DropdownDismissed => logic.close_dropdown(),
            HeaderEvent::OptionChosen(choice) => logic.choose(host, &choice),
            HeaderEvent::SearchEdited(text) => {
                logic.set_search_text(host, &text);
                if let Some(window) = &mut main.window {
                    window.header.search_text = text;
                }
            }
            HeaderEvent::AttentionToggled => {
                let attention_only = logic.view_model().filter().attention_only();
                logic.set_attention_only(host, !attention_only);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 少接一個，那顆按鈕就會沒有反應，或做成別的事。
    #[test]
    fn 按鈕與下拉兩個方向都對得上() {
        for action in [
            MainAction::RecheckAuth,
            MainAction::RetryNow,
            MainAction::OpenDialog(DialogWindow::Settings),
            MainAction::OpenDialog(DialogWindow::RepoManager),
            MainAction::OpenDataFolder,
            MainAction::ClearFilters,
        ] {
            let button = button_of(&ActionButton { action, text: "按鈕" });
            assert_eq!((action_of(button.action), button.text.as_str()), (action, "按鈕"));
        }
        for dropdown in FilterField::ALL.map(Dropdown::Filter).into_iter().chain([Dropdown::RefreshMode]) {
            let name = dropdown_name(dropdown);
            assert_ne!(name, ui::HeaderDropdown::None);
            assert_eq!(dropdown_of(name), Some(dropdown));
        }
        assert_eq!(dropdown_of(ui::HeaderDropdown::None), None);
    }

    #[test]
    fn 模型只改變了的列() {
        let model = VecModel::from(vec!["a", "b", "c"]);
        for rows in [&["a", "x", "c"][..], &["a"], &[], &["d", "e"]] {
            sync(&model, rows.iter().copied());
            assert_eq!(model.iter().collect::<Vec<_>>(), rows);
        }
    }
}
