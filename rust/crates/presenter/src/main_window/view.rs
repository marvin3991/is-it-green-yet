//! 主視窗一次要畫的全部內容（MainWindow.xaml 裡的繫結、觸發與報讀名稱）。
//!
//! 每次呼叫 `MainWindow` 的方法或計時器跑過之後重新取一份，和上一份比較，只更新不同的部分。

use std::rc::Rc;

use iigy_core::models::RefreshMode;

use super::run_menu::RunMenuView;
use crate::filter_view_model::FilterField;
use crate::main_view_model::{BannerView, EmptyStateView, SummaryView};
use crate::run_row_view_model::RunRowView;

#[derive(Clone, Debug, PartialEq)]
pub struct MainView {
    pub title_bar: TitleBarView,
    /// 視窗要不要置頂。
    pub topmost: bool,
    pub banner: Option<BannerView>,
    pub summary: Rc<SummaryView>,
    /// 「自動更新」下拉按鈕上的文字。
    pub refresh_mode_text: String,
    pub filter_bar: FilterBarView,
    pub run_list: RunListView,
    pub empty_state: Option<EmptyStateView>,
    /// 開著的 run 選單。
    pub run_menu: Option<RunMenuView>,
    /// 開著的下拉（篩選或自動更新），開在它的按鈕下方。
    pub dropdown: Option<DropdownView>,
    /// 疊在最上層的訊息條，不影響版面；`None` 時收起。
    pub snackbar: Option<String>,
}

/// 標題列；整條可以拖曳，雙擊最大化或還原。每顆按鈕的文字同時是 tooltip 與報讀名稱。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleBarView {
    pub title: &'static str,
    /// 置頂按鈕說的是按下去會做什麼；置頂中圖示用強調色（`MainView::topmost`）。
    pub pin_label: &'static str,
    pub repo_manager_label: &'static str,
    pub settings_label: &'static str,
    /// ✕ 說的是按下去會做什麼：收到系統匣或結束。
    pub close_label: &'static str,
}

/// 篩選列（spec §10.4）：6 個多選、搜尋、只看需要注意、清除篩選；窄的時候自動換行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterBarView {
    pub fields: Vec<FilterButtonView>,
    pub search_text: String,
    pub search_accessible_name: &'static str,
    /// 搜尋框是空的時候顯示的提示。
    pub search_placeholder: Option<&'static str>,
    pub attention_only_text: &'static str,
    pub attention_only: bool,
    /// 「清除篩選」按鈕的文字；沒有任何篩選或搜尋在作用中時是 `None`，不顯示。
    pub clear_filters_text: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterButtonView {
    pub field: FilterField,
    /// UI Automation 用的穩定識別碼。
    pub automation_id: &'static str,
    /// 有勾選時加上數量，例如「Repo（2）」。
    pub label: String,
    /// 有勾選任何值時用選取的外觀。
    pub has_selection: bool,
    /// 沒有選項時停用。
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dropdown {
    Filter(FilterField),
    RefreshMode,
}

/// 下拉裡的一個項目按下時的意思，交給 `MainWindow::choose`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropdownChoice {
    Filter { field: FilterField, value: String },
    RefreshMode(RefreshMode),
}

/// 一個下拉的內容。項目都可以勾選，左邊一律留勾選欄。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropdownView {
    pub dropdown: Dropdown,
    pub items: Vec<DropdownItem>,
    /// 篩選點了不關閉，才能一次勾好幾個；自動更新是單選，點了就套用並關閉。
    pub stays_open: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropdownItem {
    pub choice: DropdownChoice,
    /// 原文照寫，不可以把底線當成快速鍵吃掉（例如 `pull_request`）；報讀名稱也用它。
    pub text: String,
    pub checked: bool,
}

/// run 清單（spec §10.10）。
#[derive(Clone, Debug, PartialEq)]
pub struct RunListView {
    pub accessible_name: &'static str,
    /// 內容沒變的列是同一個 `Rc`。
    pub rows: Vec<Rc<RunRowView>>,
    pub selected_run_id: Option<i64>,
    /// 每一列 ⋯ 按鈕的 tooltip 與報讀名稱。
    pub more_actions_label: &'static str,
    /// 小鈴鐺的 tooltip。
    pub watched_tooltip: &'static str,
}
