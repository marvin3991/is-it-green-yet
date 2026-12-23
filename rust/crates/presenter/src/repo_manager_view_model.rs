//! repo 管理頁（RepoManagerViewModel.cs 與 RepoManagerWindow.xaml.cs 的規則；spec §11.1）：
//! 列出所有看得到的 repo（快照的 `repos`，清單 A＋B），頂端可篩「只看略過」與文字搜尋。
//!
//! [`RepoManagerWindow`] 是一個開著的管理頁：UI 把操作轉給它的方法，做完回傳的 [`RepoManagerEffect`]，
//! 再用 [`RepoManagerWindow::view`] 重讀整頁的內容。[`RepoManagerViewModel`] 是裡面和視窗無關的規則。
//!
//! 一列的版面：左邊是 repo 名稱（過長截斷，tooltip 全名），下面一行是原因，沒有就不佔位；
//! 右邊四欄 `[類別][狀態][靜音][強制納入]`，每一列對齊（見 [`column_labels`]），窄版換到下一行（見 [`RepoListMetrics`]）。
//! 略過的 repo 名稱用較淡的顏色（spec §16.2）。Tab 依序經過每一列與它的兩個按鈕，上下鍵在列之間移動。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use iigy_core::discovery::{SkipReason, skip_reason_text};
use iigy_core::engine::{EngineCommand, MonitorSnapshot, RepoStatusRow};
use iigy_core::error::attempt;
use iigy_core::filtering::ordinal_ignore_case;
use iigy_core::localization::{self, TextTable};
use iigy_core::models::{RepoCategory, RepoOverride};

use crate::keyboard::{Key, KeyOutcome, Modifiers};
use crate::window_host::WindowHost;

// ── 一列 ───────────────────────────────────────────────────────────

/// 一列的內容（spec §11.1）：repo 名稱、類別、狀態、原因、操作。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoRowView {
    pub repo_id: i64,
    /// 名稱與它的 tooltip。
    pub full_name: String,
    pub category_text: String,
    pub is_monitored: bool,
    pub status_text: String,
    /// 略過時是 spec §5.2 的原因文字；監看中時是 §5.4、§6.4 的問題標示（`problem_note`）。沒有時是空字串，那一行不佔位。
    pub reason_text: String,
    pub mute_button_text: String,
    /// 已強制納入時一律是「取消強制納入」：命中第 1～3、7、8 條時不能強制納入，但殘留的強制納入要能取消。
    pub force_button_text: String,
    /// 「強制納入」按鈕可以按。
    pub can_toggle_force: bool,
    /// 不能強制納入時說明原因（spec §11.1、Q30）：停用的按鈕的 tooltip 與報讀說明。按鈕可以按時沒有。
    pub force_tooltip: Option<String>,
    /// 整列的報讀名稱。
    pub automation_name: String,
    /// 每一列都有同名的按鈕，報讀名稱加上 repo 名稱才分得出是哪一列的。
    pub mute_automation_name: String,
    pub force_automation_name: String,
}

/// 一個 repo 的狀態。以 repo id 為鍵沿用，快照更新時只換內容。
struct RepoRow {
    row: RepoStatusRow,

    /// 已經送給引擎、快照還沒反映的值；`None` 表示沒有。`SetOverride` 是整筆覆寫，快照回來前在同一列再按另一顆按鈕時，
    /// 要以這個值為基礎，才不會蓋掉前一次的變更。快照的值等於它時清掉。
    pending: Option<RepoOverride>,

    view: Rc<RepoRowView>,
}

impl RepoRow {
    fn new(row: RepoStatusRow) -> Self {
        let view = Rc::new(row_view(&row, row.override_, texts()));
        Self { row, pending: None, view }
    }

    fn update(&mut self, row: &RepoStatusRow) {
        if self.row != *row {
            self.row = row.clone();
        }
        self.reload();
    }

    /// 依快照的內容與目前的語言重算。
    fn reload(&mut self) {
        // 送出的值已經反映在快照上：之後以快照為準。只反映了前一個指令的快照（後一個還在排隊）不清掉。
        if self.pending == Some(self.row.override_) {
            self.pending = None;
        }
        self.refresh();
    }

    /// 快照每一步都會發布：內容沒變時沿用同一個 `Rc`，畫面不必重畫。
    fn refresh(&mut self) {
        let view = row_view(&self.row, self.effective(), texts());
        if *self.view != view {
            self.view = Rc::new(view);
        }
    }

    /// 按鈕顯示與下一次切換的基礎：有送出中的值就用它，否則用快照的值。
    fn effective(&self) -> RepoOverride {
        self.pending.unwrap_or(self.row.override_)
    }

    fn set_pending(&mut self, value: RepoOverride) -> RepoOverride {
        self.pending = Some(value);
        self.refresh();
        value
    }
}

fn row_view(row: &RepoStatusRow, effective: RepoOverride, text: &'static TextTable) -> RepoRowView {
    const WORD_SEPARATOR: &str = " ";
    let repo = &row.repo;
    let full_name = repo.full_name.as_str();

    // fork 不論出現在哪個清單都算 fork（spec §5.1）。
    let category_text = match repo.category {
        _ if repo.is_fork => text.repos_category_fork,
        RepoCategory::Own => text.repos_category_own,
        RepoCategory::Organization => text.repos_category_organization,
        RepoCategory::Collaborator => text.repos_category_collaborator,
    };
    let status_text = if row.monitored { text.repos_monitored } else { text.repos_skipped };

    // 問題標示由引擎依它設定的語言產生；略過原因依目前的語言。
    let reason_text =
        if row.monitored { row.problem_note.clone().unwrap_or_default() } else { skip_reason_text(row.reason) };

    let mute_button_text = if effective.muted { text.repos_unmute } else { text.repos_mute };
    let force_button_text = if effective.force_included { text.repos_unforce } else { text.repos_force };

    // 已靜音的 repo 不需要強制納入（spec §5.2 第 1 條）：快照的 can_force_include 已經是 false；
    // 剛送出「靜音」、快照還沒反映時也照這個判斷。
    let can_toggle_force = effective.force_included || (row.can_force_include && !effective.muted);

    let speech_parts: Vec<&str> =
        [full_name, category_text, status_text, &reason_text].into_iter().filter(|part| !part.is_empty()).collect();
    RepoRowView {
        repo_id: repo.id,
        full_name: full_name.to_owned(),
        category_text: category_text.to_owned(),
        is_monitored: row.monitored,
        status_text: status_text.to_owned(),
        mute_button_text: mute_button_text.to_owned(),
        force_button_text: force_button_text.to_owned(),
        can_toggle_force,
        force_tooltip: if can_toggle_force { None } else { not_forcible_reason(row, effective, text) },
        // 各段之間的分隔同主清單的列。
        automation_name: speech_parts.join(text.common_speech_separator),
        mute_automation_name: [mute_button_text, WORD_SEPARATOR, full_name].concat(),
        force_automation_name: [force_button_text, WORD_SEPARATOR, full_name].concat(),
        reason_text,
    }
}

/// 略過但沒有原因（引擎還沒分類完）時不說明，避免寫出不正確的原因。
fn not_forcible_reason(row: &RepoStatusRow, effective: RepoOverride, text: &TextTable) -> Option<String> {
    if effective.muted {
        return Some(text.repos_muted_force_tooltip.to_owned());
    }

    match row.reason {
        // 剛送出「取消靜音」、快照還沒反映：還不知道新的分類，不說明。
        SkipReason::Muted => None,
        SkipReason::None => row.monitored.then(|| text.repos_monitored_force_tooltip.to_owned()),
        // 封存、停用、沒有 workflow、workflow 都已停用（Q30）。
        reason => Some(localization::format(text.repos_not_forcible, &[&skip_reason_text(reason)])),
    }
}

// ── 整頁 ───────────────────────────────────────────────────────────

/// 整頁的內容（RepoManagerWindow.xaml 裡的繫結與固定文字）。
#[derive(Clone, Debug, PartialEq)]
pub struct RepoManagerView {
    /// 視窗與標題列的文字。
    pub title: &'static str,
    /// ✕ 的 tooltip 與報讀名稱。
    pub close_label: &'static str,

    pub search_text: String,
    pub search_accessible_name: &'static str,
    /// 搜尋框是空的時候顯示的提示。
    pub search_placeholder: Option<&'static str>,
    pub skipped_only_text: &'static str,
    pub skipped_only: bool,
    /// 「共 N 個 repo · 監看中 M · 略過 K」（不受搜尋與篩選影響），也是它的 tooltip。第一份快照之前是空字串。
    pub count_text: String,

    pub list_accessible_name: &'static str,
    /// 畫面上的列（已套用搜尋與「只看略過」），順序同快照（依名稱）。以 `repo_id` 為鍵更新清單，選取與捲動位置才不受影響。
    pub rows: Vec<Rc<RepoRowView>>,
    /// 清單是空的時候顯示在清單中間；有列時是 `None`。
    pub empty_text: Option<&'static str>,

    /// 窄版：每一列的名稱與原因佔滿整列，類別、狀態與兩個按鈕換到下一行、靠右，欄寬與對齊不變。
    pub compact_rows: bool,
    /// 每一列的最大寬度：清單的可見寬度；還沒量到之前是 `None`，不限制。
    /// 只畫看得見的列、列寬又取最寬那一列的清單，視窗一次縮窄很多時需要它，否則右邊的按鈕會被切掉。
    pub row_max_width: Option<f64>,
}

/// repo 管理頁和視窗無關的規則。畫面文字用目前的語言。
#[derive(Default)]
pub struct RepoManagerViewModel {
    rows_by_id: HashMap<i64, RepoRow>,
    snapshot: Option<Arc<MonitorSnapshot>>,
    rows: Vec<Rc<RepoRowView>>,
    search_text: String,
    skipped_only: bool,
    compact_rows: bool,
    row_max_width: Option<f64>,
}

impl RepoManagerViewModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn view(&self) -> RepoManagerView {
        let text = texts();
        RepoManagerView {
            title: text.common_repo_manager,
            close_label: text.common_close,
            search_text: self.search_text.clone(),
            search_accessible_name: text.common_search,
            search_placeholder: self.search_text.is_empty().then_some(text.common_search_placeholder),
            skipped_only_text: text.repos_skipped_only,
            skipped_only: self.skipped_only,
            count_text: self.count_text(),
            list_accessible_name: text.repos_list,
            rows: self.rows.clone(),
            empty_text: self.rows.is_empty().then(|| self.empty_text()),
            compact_rows: self.compact_rows,
            row_max_width: self.row_max_width,
        }
    }

    pub fn set_search_text(&mut self, text: impl Into<String>) {
        self.search_text = text.into();
        self.sync_visible();
    }

    pub fn set_skipped_only(&mut self, skipped_only: bool) {
        self.skipped_only = skipped_only;
        self.sync_visible();
    }

    /// 引擎發布的新快照。同一個 repo 出現兩次時以第一筆為準。
    pub fn apply(&mut self, snapshot: Arc<MonitorSnapshot>) {
        let mut seen = HashSet::new();
        for row in snapshot.repos.iter().filter(|row| seen.insert(row.repo.id)) {
            match self.rows_by_id.get_mut(&row.repo.id) {
                Some(item) => item.update(row),
                None => {
                    self.rows_by_id.insert(row.repo.id, RepoRow::new(row.clone()));
                }
            }
        }
        self.rows_by_id.retain(|id, _| seen.contains(id));
        self.snapshot = Some(snapshot);
        self.sync_visible();
    }

    /// 換語言之後：每一列的文字換成新的語言。數量與空狀態每次讀的時候才算，不必另外更新。
    pub fn refresh_language(&mut self) {
        for row in self.rows_by_id.values_mut() {
            row.reload();
        }
        self.sync_visible();
    }

    /// 「靜音／取消靜音」：只切換靜音、保留強制納入（spec §5.2 靜音是第 1 條，取消靜音後強制納入照常有效），
    /// 記成送出中的值，回傳要送給引擎的值。沒有這個 repo 時是 `None`。
    pub fn toggle_mute(&mut self, repo_id: i64) -> Option<RepoOverride> {
        let row = self.rows_by_id.get_mut(&repo_id)?;
        let effective = row.effective();
        let value = row.set_pending(RepoOverride { muted: !effective.muted, ..effective });
        self.sync_visible();
        Some(value)
    }

    /// 「強制納入／取消強制納入」：只切換強制納入、保留靜音，記成送出中的值，回傳要送給引擎的值。
    /// 不能強制納入時按鈕是停用的，這裡再檢查一次，回 `None`。
    pub fn toggle_force(&mut self, repo_id: i64) -> Option<RepoOverride> {
        let row = self.rows_by_id.get_mut(&repo_id).filter(|row| row.view.can_toggle_force)?;
        let effective = row.effective();
        let value = row.set_pending(RepoOverride { force_included: !effective.force_included, ..effective });
        self.sync_visible();
        Some(value)
    }

    /// 依快照順序（引擎已依名稱排序）套用搜尋與「只看略過」。搜尋比對 repo 的 full_name，不分大小寫。
    fn sync_visible(&mut self) {
        let search = self.search_text.trim();
        let repos = self.snapshot.iter().flat_map(|snapshot| snapshot.repos.iter());
        let mut seen = HashSet::new();
        self.rows = repos
            .filter(|row| seen.insert(row.repo.id))
            .filter_map(|row| self.rows_by_id.get(&row.repo.id))
            .filter(|row| !self.skipped_only || !row.view.is_monitored)
            .filter(|row| search.is_empty() || ordinal_ignore_case::contains(&row.view.full_name, search))
            .map(|row| row.view.clone())
            .collect();
    }

    /// 「共 N 個 repo · 監看中 M · 略過 K」（英文 `N repos · M monitored · K skipped`）。
    fn count_text(&self) -> String {
        const SEPARATOR: &str = " · ";
        if self.snapshot.is_none() {
            return String::new();
        }

        let text = texts();
        let total = self.rows_by_id.len();
        let monitored = self.rows_by_id.values().filter(|row| row.view.is_monitored).count();
        [
            localization::plural(total as i64, text.repos_count_total_one, text.repos_count_total_other, &[]),
            localization::format(text.repos_count_monitored, &[&monitored.to_string()]),
            localization::format(text.repos_count_skipped, &[&(total - monitored).to_string()]),
        ]
        .join(SEPARATOR)
    }

    fn empty_text(&self) -> &'static str {
        let text = texts();
        match &self.snapshot {
            // 還沒有快照，或 repo 清單還沒抓完一輪而且一個都沒有：正在載入（同主畫面的判斷）。
            None => text.common_loading,
            Some(snapshot) if snapshot.repos.is_empty() && !snapshot.repo_list_fetched => text.common_loading,
            Some(_) if self.rows_by_id.is_empty() => text.repos_no_repos,
            Some(_) => text.repos_no_match,
        }
    }
}

// ── 欄寬與窄版 ─────────────────────────────────────────────────────

/// 右邊四欄（類別、狀態、靜音、強制納入）各自可能出現的所有文字。
///
/// 每一欄的寬度是這一欄最寬的文字加上小標的內距與外框，不看清單裡有哪幾列：捲動時欄寬不會跳，窄版的判斷也不會跟著變，
/// 只跟語言有關。
pub fn column_labels() -> [Vec<&'static str>; 4] {
    let text = texts();
    [
        vec![
            text.repos_category_own,
            text.repos_category_organization,
            text.repos_category_collaborator,
            text.repos_category_fork,
        ],
        vec![text.repos_monitored, text.repos_skipped],
        vec![text.repos_mute, text.repos_unmute],
        vec![text.repos_force, text.repos_unforce],
    ]
}

/// 清單現在的尺寸，單位是 96 DPI 的邏輯像素（同主視窗的 `ListMetrics`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RepoListMetrics {
    /// 整個清單（含捲軸）的寬度，還沒排版過時是 0。
    pub list_width: f64,
    /// 捲動區看得到的寬度；捲軸出現時已經扣掉捲軸。還沒排版過時是 0。
    pub viewport_width: f64,
    /// 清單的內距，左右合計。
    pub list_padding: f64,
    /// 直向捲軸出現時占的寬度（含它的左右邊距），不管現在有沒有出現：窄版的判斷一律扣掉它。寬版與窄版的列高不同，
    /// 捲軸會跟著出現或消失，看實際的寬度時，在門檻附近會來回切換（C# 版實測：同一次排版裡切了 7 次）。
    pub scroll_bar_width: f64,
    /// 每一列的內距與外框，左右合計。
    pub row_insets: f64,
    /// 右邊四欄（含每一欄左邊的間隔）合計，見 [`column_labels`]。
    pub columns_width: f64,
}

/// 名稱欄能用的寬度比這個窄就用窄版（XAML 的 `Size.RepoRow.NameMinWidth`）：內文字級 20 個半形字。
pub const NAME_MIN_WIDTH: f64 = 160.0;

impl RepoListMetrics {
    /// 名稱欄能用的寬度；只看清單的寬度與語言。
    fn name_width(&self) -> f64 {
        self.list_width - self.list_padding - self.scroll_bar_width - self.row_insets - self.columns_width
    }
}

// ── 視窗 ────────────────────────────────────────────────────────────

/// 要 UI 做的事。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum RepoManagerEffect {
    /// 焦點移到搜尋框並選取全部文字。
    FocusSearch,
    /// 關閉視窗。
    Close,
}

/// 一個開著的 repo 管理頁，關閉時丟掉。同時只有一個（`WindowNavigator`）。
///
/// 靜音與強制納入送 `SetOverride`：引擎寫入 DB、重新分類，下一份快照就反映在這裡與主清單（spec §11.1）。
pub struct RepoManagerWindow {
    view_model: RepoManagerViewModel,
}

impl RepoManagerWindow {
    /// 開啟時請引擎抓一次清單 B，才列得出所有看得到的 repo（spec §5.1、§11.1）；抓回來後由快照更新清單。
    pub fn new(host: &dyn WindowHost) -> Self {
        let mut window = Self { view_model: RepoManagerViewModel::new() };
        if let Some(snapshot) = host.latest_snapshot() {
            window.on_snapshot(host, snapshot);
        }
        host.post(EngineCommand::RepoManagerOpened);
        window
    }

    pub fn view(&self) -> RepoManagerView {
        self.view_model.view()
    }

    /// 引擎發布的新快照（`HostEvent::Snapshot`）。套用失敗時不跳對話框：寫 error.log、橫幅提示（同主視窗，spec §15）。
    pub fn on_snapshot(&mut self, host: &dyn WindowHost, snapshot: Arc<MonitorSnapshot>) {
        let applied = attempt(|| {
            self.view_model.apply(snapshot);
            Ok(())
        });
        if let Err(error) = applied {
            host.report_background_error("更新 repo 管理頁", &error);
        }
    }

    /// 換語言之後呼叫；欄寬也要依 [`column_labels`] 重新量，再呼叫 [`Self::set_list_metrics`]。
    pub fn refresh_language(&mut self) {
        self.view_model.refresh_language();
    }

    pub fn set_search_text(&mut self, text: impl Into<String>) {
        self.view_model.set_search_text(text);
    }

    pub fn set_skipped_only(&mut self, skipped_only: bool) {
        self.view_model.set_skipped_only(skipped_only);
    }

    pub fn toggle_mute(&mut self, host: &dyn WindowHost, repo_id: i64) {
        if let Some(value) = self.view_model.toggle_mute(repo_id) {
            host.post(EngineCommand::SetOverride { repo_id, value });
        }
    }

    pub fn toggle_force(&mut self, host: &dyn WindowHost, repo_id: i64) {
        if let Some(value) = self.view_model.toggle_force(repo_id) {
            host.post(EngineCommand::SetOverride { repo_id, value });
        }
    }

    /// 在交給焦點所在的元件之前呼叫：Ctrl+F 到搜尋框；Esc 在搜尋框有文字時清空，否則關閉視窗（同 SAM 對話框的 Esc）。
    pub fn key_down(
        &mut self,
        key: Key,
        modifiers: Modifiers,
        is_search_focused: bool,
    ) -> KeyOutcome<RepoManagerEffect> {
        match (key, modifiers) {
            (Key::F, Modifiers::CONTROL) => KeyOutcome::handled(RepoManagerEffect::FocusSearch),
            (Key::Escape, Modifiers::NONE) if is_search_focused && !self.view_model.search_text.is_empty() => {
                self.view_model.set_search_text("");
                KeyOutcome::handled(None)
            }
            (Key::Escape, Modifiers::NONE) => KeyOutcome::handled(RepoManagerEffect::Close),
            _ => KeyOutcome::IGNORED,
        }
    }

    /// 清單的尺寸或四欄的寬度（語言）變了：重新判斷窄版與列的最大寬度。還沒排版（寬度是 0）的部分維持原狀。
    pub fn set_list_metrics(&mut self, metrics: &RepoListMetrics) {
        if metrics.list_width > 0.0 {
            self.view_model.compact_rows = metrics.name_width() < NAME_MIN_WIDTH;
        }
        if metrics.viewport_width > 0.0 {
            self.view_model.row_max_width = Some(metrics.viewport_width);
        }
    }
}

/// 目前語言的字串表（C# 的 `Loc.Texts`）。
fn texts() -> &'static TextTable {
    localization::of(localization::current())
}
