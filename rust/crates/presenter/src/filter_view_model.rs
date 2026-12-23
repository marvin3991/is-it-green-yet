//! 篩選列：六個多選下拉、文字搜尋與只看需要注意（FilterViewModel.cs；spec §10.4）。
//!
//! 同欄位 OR、跨欄位 AND。篩選偏好（不含搜尋文字）存進 settings.json；篩選只影響清單，不影響摘要列與系統匣。
//! C# 的 `Changed` 事件在這裡是回傳值 [`FilterChange`]：`MainViewModel` 依它重新篩選，主視窗依它存檔。

use std::collections::HashSet;

use iigy_core::filtering::ordinal_ignore_case::to_upper;
use iigy_core::filtering::{RunFilterCriteria, RunRow};
use iigy_core::localization::{self, format};
use iigy_core::models::{DisplayState, FilterPreferences};
use iigy_core::tracking;

/// 篩選列的 6 個多選欄位（spec §10.4），順序即畫面上的順序。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FilterField {
    Repo,
    Workflow,
    Event,
    Status,
    Branch,
    Actor,
}

impl FilterField {
    pub const ALL: [Self; 6] = [Self::Repo, Self::Workflow, Self::Event, Self::Status, Self::Branch, Self::Actor];

    /// 欄位名稱（spec §10.4 原文：Repo、Workflow、Event、Status、Branch、Actor；兩種語言相同，仍從字串表讀）。
    pub fn name(self) -> &'static str {
        let texts = localization::of(localization::current());
        match self {
            Self::Repo => texts.filter_repo,
            Self::Workflow => texts.filter_workflow,
            Self::Event => texts.filter_event,
            Self::Status => texts.filter_status,
            Self::Branch => texts.filter_branch,
            Self::Actor => texts.filter_actor,
        }
    }

    /// UI Automation 用的穩定識別碼。
    pub const fn automation_id(self) -> &'static str {
        match self {
            Self::Repo => "FilterRepo",
            Self::Workflow => "FilterWorkflow",
            Self::Event => "FilterEvent",
            Self::Status => "FilterStatus",
            Self::Branch => "FilterBranch",
            Self::Actor => "FilterActor",
        }
    }

    fn text_of(self, value: &str) -> String {
        match self {
            Self::Status => status_text(value),
            _ => value.to_owned(),
        }
    }
}

/// 篩選條件有沒有改變，要不要存檔。
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterChange {
    None,
    /// 只有搜尋文字：重新篩選，不存檔（spec §10.4）。
    Search,
    /// 要存進 settings.json 的偏好。
    Preferences,
}

/// 多選下拉裡的一個值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterOption {
    /// 比對用的原始值（repo full_name、workflow 名稱、event、`DisplayState::name`、分支、actor）。
    pub value: String,
    /// 畫面上的文字與報讀名稱；Status 用 §7.1 的顯示狀態（依目前的語言），其他就是原始值。
    pub text: String,
    pub is_checked: bool,
}

/// 一個多選欄位：選項依目前清單動態產生，已勾選、但清單裡已經沒有的值仍保留顯示（spec §10.4）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterFieldViewModel {
    field: FilterField,
    options: Vec<FilterOption>,
}

impl FilterFieldViewModel {
    /// 載入偏好：這些值先以「已勾選」顯示，之後的快照再補上其他選項。
    fn load(field: FilterField, selected: impl Iterator<Item = String>) -> Self {
        let mut loaded = Self { field, options: Vec::new() };
        for value in selected {
            if !loaded.has_option(&value) {
                loaded.options.push(FilterOption { text: field.text_of(&value), value, is_checked: true });
            }
        }
        loaded.sort();
        loaded
    }

    pub fn field(&self) -> FilterField {
        self.field
    }

    pub fn options(&self) -> &[FilterOption] {
        &self.options
    }

    /// 按鈕文字：有勾選時加上數量，例如「Repo（2）」（英文 `Repo (2)`）。
    pub fn label(&self) -> String {
        match self.selected_count() {
            0 => self.field.name().to_owned(),
            count => {
                let texts = localization::of(localization::current());
                format(texts.filter_with_count, &[self.field.name(), &count.to_string()])
            }
        }
    }

    /// 沒有選項時按鈕停用。
    pub fn has_options(&self) -> bool {
        !self.options.is_empty()
    }

    /// 有勾選任何值時按鈕用選取的外觀。
    pub fn has_selection(&self) -> bool {
        self.options.iter().any(|option| option.is_checked)
    }

    fn selected_count(&self) -> usize {
        self.options.iter().filter(|option| option.is_checked).count()
    }

    fn selected_values(&self) -> impl Iterator<Item = &String> {
        self.options.iter().filter(|option| option.is_checked).map(|option| &option.value)
    }

    fn has_option(&self, value: &str) -> bool {
        self.options.iter().any(|option| option.value == value)
    }

    /// 依目前清單更新選項（保留勾選狀態與已勾選但不在清單中的值）。缺值與空白不成為選項。
    fn update_available<'a>(&mut self, available: impl Iterator<Item = &'a str>) {
        let available: HashSet<&str> = available.filter(|value| !value.trim().is_empty()).collect();
        self.options.retain(|option| option.is_checked || available.contains(option.value.as_str()));
        let known = self.options.len();
        for value in available {
            // 只和原本的選項比：available 自己已經沒有重複。
            if !self.options[..known].iter().any(|option| option.value == value) {
                let text = self.field.text_of(value);
                self.options.push(FilterOption { value: value.to_owned(), text, is_checked: false });
            }
        }
        if self.options.len() > known {
            self.sort();
        }
    }

    /// 換語言之後：選項文字重新讀；選項的順序依新的文字重排。
    fn refresh_language(&mut self) {
        for option in &mut self.options {
            option.text = self.field.text_of(&option.value);
        }
        self.sort();
    }

    fn sort(&mut self) {
        match self.field {
            // Status 依 §7.1 的顯示順序（DisplayState 的宣告順序）。
            FilterField::Status => self.options.sort_by_key(|option| parse_status(&option.value)),
            // 不分大小寫排序；只差大小寫的兩個值再用原字串分出固定順序。
            // .NET 的 OrdinalIgnoreCase 依碼位排（和比 UTF-16 的 Ordinal 不同：～ 排在 🚀 前面），就是 Rust 字串的順序。
            _ => self.options.sort_by_cached_key(|option| (to_upper(&option.text), option.text.clone())),
        }
    }
}

pub struct FilterViewModel {
    fields: [FilterFieldViewModel; 6],
    /// settings.json 裡認不得的 Status 名稱：不顯示、不參與篩選，但存檔時原樣保留。
    unparsed_statuses: Vec<String>,
    search_text: String,
    attention_only: bool,
}

impl FilterViewModel {
    pub fn new(preferences: &FilterPreferences) -> Self {
        let (statuses, unparsed): (Vec<_>, Vec<_>) =
            preferences.statuses.iter().cloned().partition(|name| parse_status(name).is_some());
        Self {
            fields: FilterField::ALL.map(|field| {
                let selected = match field {
                    FilterField::Repo => &preferences.repos,
                    FilterField::Workflow => &preferences.workflows,
                    FilterField::Event => &preferences.events,
                    FilterField::Status => &statuses,
                    FilterField::Branch => &preferences.branches,
                    FilterField::Actor => &preferences.actors,
                };
                FilterFieldViewModel::load(field, selected.iter().cloned())
            }),
            unparsed_statuses: unparsed.into_iter().filter(|name| !name.trim().is_empty()).collect(),
            search_text: String::new(),
            attention_only: preferences.attention_only,
        }
    }

    pub fn fields(&self) -> &[FilterFieldViewModel; 6] {
        &self.fields
    }

    pub fn field(&self, field: FilterField) -> &FilterFieldViewModel {
        &self.fields[field as usize]
    }

    pub fn search_text(&self) -> &str {
        &self.search_text
    }

    pub fn is_search_empty(&self) -> bool {
        self.search_text.is_empty()
    }

    /// 只看需要注意：追蹤中的失敗，加上所有未完成與等待核准的 run（Q13）。
    pub fn attention_only(&self) -> bool {
        self.attention_only
    }

    /// 任何篩選或搜尋在作用中（決定「清除篩選」按鈕要不要出現）。
    pub fn has_active_filter(&self) -> bool {
        self.attention_only
            || !self.search_text.trim().is_empty()
            || self.fields.iter().any(FilterFieldViewModel::has_selection)
    }

    pub fn set_search_text(&mut self, text: &str) -> FilterChange {
        if self.search_text == text {
            return FilterChange::None;
        }
        self.search_text = text.to_owned();
        FilterChange::Search
    }

    pub fn set_attention_only(&mut self, attention_only: bool) -> FilterChange {
        if self.attention_only == attention_only {
            return FilterChange::None;
        }
        self.attention_only = attention_only;
        FilterChange::Preferences
    }

    /// 勾選或取消一個選項；選項已經不在時不做事。
    pub fn set_option_checked(&mut self, field: FilterField, value: &str, is_checked: bool) -> FilterChange {
        let options = &mut self.fields[field as usize].options;
        match options.iter_mut().find(|option| option.value == value) {
            Some(option) if option.is_checked != is_checked => {
                option.is_checked = is_checked;
                FilterChange::Preferences
            }
            _ => FilterChange::None,
        }
    }

    /// 「清除篩選」：6 個欄位、只看需要注意與搜尋文字一起清掉，只通知一次。
    pub fn clear_all(&mut self) -> FilterChange {
        for option in self.fields.iter_mut().flat_map(|field| &mut field.options) {
            option.is_checked = false;
        }
        self.attention_only = false;
        self.search_text.clear();
        FilterChange::Preferences
    }

    pub fn to_criteria(&self) -> RunFilterCriteria {
        let selected = |field| self.field(field).selected_values().cloned().collect::<HashSet<String>>();
        RunFilterCriteria {
            repos: selected(FilterField::Repo),
            workflows: selected(FilterField::Workflow),
            events: selected(FilterField::Event),
            statuses: self.field(FilterField::Status).selected_values().filter_map(|name| parse_status(name)).collect(),
            branches: selected(FilterField::Branch),
            actors: selected(FilterField::Actor),
            search_text: Some(self.search_text.clone()),
            attention_only: self.attention_only,
        }
    }

    pub fn to_preferences(&self) -> FilterPreferences {
        let selected = |field| self.field(field).selected_values().cloned().collect::<Vec<String>>();
        FilterPreferences {
            repos: selected(FilterField::Repo),
            workflows: selected(FilterField::Workflow),
            events: selected(FilterField::Event),
            statuses: [selected(FilterField::Status), self.unparsed_statuses.clone()].concat(),
            branches: selected(FilterField::Branch),
            actors: selected(FilterField::Actor),
            attention_only: self.attention_only,
        }
    }

    /// 選項依目前主清單（未篩選）動態產生（spec §10.4）。
    pub fn update_options(&mut self, rows: &[RunRow]) {
        let [repo, workflow, event, status, branch, actor] = &mut self.fields;
        repo.update_available(rows.iter().map(|row| row.repo.full_name.as_str()));
        workflow.update_available(rows.iter().map(|row| row.workflow_name.as_str()));
        event.update_available(rows.iter().map(|row| row.run.event.as_str()));
        status.update_available(rows.iter().map(|row| row.state.display.name()));
        branch.update_available(rows.iter().filter_map(|row| row.run.head_branch.as_deref()));
        actor.update_available(rows.iter().filter_map(|row| row.run.actor_login.as_deref()));
    }

    /// 換語言之後：Status 選項的文字換成新的語言（勾選與篩選條件不變）；欄位名稱與按鈕文字每次讀都用目前的語言。
    pub fn refresh_language(&mut self) {
        for field in &mut self.fields {
            field.refresh_language();
        }
    }
}

/// Status 用 §7.1 的顯示狀態（依目前的語言），不含括號裡的細分：例如「失敗（逾時）」一律是「失敗」
/// （細分由原字串決定，這裡沒有原字串，所以就是主要的字）。
fn status_text(name: &str) -> String {
    match parse_status(name) {
        Some(state) => tracking::label(state, None, localization::current()).into_owned(),
        None => name.to_owned(),
    }
}

/// 只認 `DisplayState` 的名稱（分大小寫，同設定檔的列舉規則）。
///
/// C# 版的 `Enum.TryParse` 還會接受「 Queued」「+1」「Queued, InProgress」這類寫法，只有手改設定檔才會出現；
/// 這裡當成認不得的名稱：不篩選，存檔時原樣保留。
fn parse_status(name: &str) -> Option<DisplayState> {
    DisplayState::ALL.into_iter().find(|state| state.name() == name)
}
