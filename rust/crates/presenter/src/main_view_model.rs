//! 主畫面：橫幅、摘要列、自動更新、清單、空狀態、寬度斷點與延後重排（MainViewModel.cs；spec §10）。
//!
//! 只在 UI 執行緒使用；`MainWindow` 把快照交給 [`MainViewModel::apply`]，每次呼叫之後畫面重新讀需要的值。
//! 文字用目前的語言（spec §10.2、§10.11 原文在字串表）；換語言時 `MainWindow` 呼叫 [`MainViewModel::refresh_language`]。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::display::DisplayFormatter;
use iigy_core::engine::{ActionBlock, BannerInfo, BannerKind, MonitorSnapshot};
use iigy_core::filtering;
use iigy_core::localization::{self, AppLanguage, format, plural};
use iigy_core::models::{RefreshMode, RepoOverride};
use iigy_core::time::TimeProvider;
use iigy_core::tuning;

use crate::filter_view_model::{FilterChange, FilterViewModel};
use crate::run_row_view_model::{RowLayout, RunRowExtras, RunRowView, RunRowViewModel};
use crate::window_navigator::DialogWindow;

const SEPARATOR: &str = " · ";

/// 「自動更新」下拉的選項，順序即畫面上的順序（spec §10.3）。
pub const REFRESH_MODES: [RefreshMode; 5] =
    [RefreshMode::Auto, RefreshMode::Seconds30, RefreshMode::Minute1, RefreshMode::Minutes5, RefreshMode::Paused];

/// 啟動時 DB 或設定檔損毀復原的提示：依語言產生，每次的 `notice_id` 相同（換語言時重新產生）。
pub type StartupBanner = Box<dyn Fn(AppLanguage) -> BannerInfo>;

/// 「自動更新」選項的文字，用目前的語言。
pub fn refresh_mode_text(mode: RefreshMode) -> &'static str {
    let texts = localization::of(localization::current());
    match mode {
        RefreshMode::Auto => texts.refresh_auto,
        RefreshMode::Seconds30 => texts.refresh_seconds_30,
        RefreshMode::Minute1 => texts.refresh_minute_1,
        RefreshMode::Minutes5 => texts.refresh_minutes_5,
        RefreshMode::Paused => texts.refresh_paused,
    }
}

/// 橫幅與空狀態上的按鈕。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainAction {
    RecheckAuth,
    RetryNow,
    OpenDialog(DialogWindow),
    OpenDataFolder,
    ClearFilters,
}

/// 一顆按鈕：按下時呼叫 `MainWindow::perform`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionButton {
    pub action: MainAction,
    pub text: &'static str,
}

impl From<MainAction> for ActionButton {
    /// 文字用目前的語言。
    fn from(action: MainAction) -> Self {
        let texts = localization::of(localization::current());
        let text = match action {
            MainAction::RecheckAuth => texts.common_recheck,
            MainAction::RetryNow => texts.common_retry_now,
            MainAction::OpenDialog(DialogWindow::Settings) => texts.common_open_settings,
            MainAction::OpenDialog(DialogWindow::RepoManager) => texts.common_open_repo_manager,
            MainAction::OpenDataFolder => texts.common_open_folder,
            MainAction::ClearFilters => texts.common_clear_filters,
        };
        Self { action, text }
    }
}

const OPEN_SETTINGS: MainAction = MainAction::OpenDialog(DialogWindow::Settings);
const OPEN_REPO_MANAGER: MainAction = MainAction::OpenDialog(DialogWindow::RepoManager);

fn buttons(actions: &[MainAction]) -> Vec<ActionButton> {
    actions.iter().copied().map(ActionButton::from).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerTone {
    Warning,
    Danger,
}

/// 橫幅（spec §10.2）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BannerView {
    pub text: String,
    pub tone: BannerTone,
    /// 由左到右的按鈕。
    pub buttons: Vec<ActionButton>,
    /// 右邊 ✕ 的 tooltip 與報讀名稱；`None` 時沒有 ✕。
    pub dismiss_label: Option<&'static str>,
}

/// 清單是空的時候顯示哪一種說明（spec §10.11）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyStateKind {
    NotLoggedIn,
    Offline,
    Loading,
    NoData,
    FilteredOut,
}

/// 空狀態（spec §10.11）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptyStateView {
    pub kind: EmptyStateKind,
    pub title: String,
    /// 空字串時不顯示。
    pub detail: &'static str,
    pub buttons: Vec<ActionButton>,
}

/// 摘要列：`N 筆執行 · X 進行中 · Y 失敗 · 最後更新 HH:mm:ss · API 剩餘 a/b [· N 個 repo 無法更新]`（spec §10.3、§7.4）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SummaryView {
    /// 整段文字：tooltip 與報讀名稱。
    pub text: String,
    /// 一段一段（除了最後一段，每段結尾帶分隔「 · 」，接起來就是 `text`）：
    /// 寬度不夠時整段換到下一行，不在段落中間斷開、也不截斷。
    pub parts: Vec<String>,
}

/// 畫面上的一列。
enum VisibleRow {
    /// 還在快照裡，內容在 `MainViewModel::rows_by_id`。
    Current(i64),
    /// 已經不在快照裡，等下一次同步才從畫面移除。同一筆 run 之後又出現時是新的一列，不接回這一列。
    Leaving(Box<RunRowViewModel>),
}

/// run 選單的那一列：開著的期間不換成別筆，內容跟著快照更新。
enum MenuRow {
    Current(i64),
    /// 那筆 run 已經不在快照裡：留著最後的內容，選單照樣能用。
    Detached(Rc<RunRowView>),
}

pub struct MainViewModel {
    time: Arc<dyn TimeProvider>,
    formatter: Rc<DisplayFormatter>,
    filter: FilterViewModel,

    rows_by_id: HashMap<i64, RunRowViewModel>,
    /// 畫面上的列（已套用篩選），順序同快照（開始時間新到舊，spec §10.10）。
    visible: Vec<VisibleRow>,

    /// 使用者按 ✕ 關掉的一次性提示（`BannerInfo::notice_id`）：換語言時引擎與 App 換掉文字、保留識別碼，
    /// 關掉的提示不會因為換語言又出現。沒有識別碼的橫幅（0）改用內容比對。
    dismissed_notices: HashSet<i64>,
    dismissed: Vec<BannerInfo>,

    /// 送出中的 run（第二階段 spec §5.3 第 2 點、§9.4）：run id → 寫入回傳時的快照序號（`WriteResult::snapshot_sequence`），
    /// 還沒回傳時是 `None`。收到序號比它大、而且那筆不是 `InFlight` 的快照才清掉；標記期間四個寫入項目都停用。
    sending: HashMap<i64, Option<i64>>,

    startup_warning_factory: Option<StartupBanner>,
    startup_warning: Option<BannerInfo>,
    background_error: Option<BannerInfo>,
    current_banner: Option<BannerInfo>,
    snapshot: Option<Arc<MonitorSnapshot>>,
    layout: RowLayout,
    refresh_mode: RefreshMode,
    last_snapshot_refresh_mode: Option<RefreshMode>,

    // ── 延後重排（spec §10.10）──────────────────────────────────────
    menu_open: bool,
    /// run 選單開在哪一列；選單關掉之後留著，選單項目的動作在關掉之後才執行。
    menu_row: Option<MenuRow>,
    pointer_over_button: bool,
    /// 第一個被延後的新增／移除／重排發生的單調時間戳；沒有延後中的變更時為 `None`。
    pending_since: Option<i64>,

    summary: Rc<SummaryView>,
}

impl MainViewModel {
    pub fn new(
        time: Arc<dyn TimeProvider>,
        filter: FilterViewModel,
        startup_warning: Option<StartupBanner>,
        refresh_mode: RefreshMode,
    ) -> Self {
        let mut created = Self {
            formatter: Rc::new(DisplayFormatter::new(time.clone())),
            time,
            filter,
            rows_by_id: HashMap::new(),
            visible: Vec::new(),
            dismissed_notices: HashSet::new(),
            dismissed: Vec::new(),
            sending: HashMap::new(),
            startup_warning: startup_warning.as_ref().map(|create| create(localization::current())),
            startup_warning_factory: startup_warning,
            background_error: None,
            current_banner: None,
            snapshot: None,
            layout: RowLayout::FULL,
            refresh_mode,
            last_snapshot_refresh_mode: None,
            menu_open: false,
            menu_row: None,
            pointer_over_button: false,
            pending_since: None,
            summary: Rc::default(),
        };
        created.update_banner();
        created
    }

    // ── 畫面要讀的值 ────────────────────────────────────────────────

    pub fn rows(&self) -> impl ExactSizeIterator<Item = &Rc<RunRowView>> {
        self.visible.iter().map(|row| self.model_of(row).view())
    }

    /// 畫面上的一列；已經不在畫面上時是 `None`。
    pub fn row(&self, run_id: i64) -> Option<&Rc<RunRowView>> {
        self.rows().find(|row| row.run_id == run_id)
    }

    /// run 選單的那一列。
    pub fn menu_row(&self) -> Option<&Rc<RunRowView>> {
        match self.menu_row.as_ref()? {
            MenuRow::Current(id) => self.rows_by_id.get(id).map(RunRowViewModel::view),
            MenuRow::Detached(view) => Some(view),
        }
    }

    pub fn filter(&self) -> &FilterViewModel {
        &self.filter
    }

    pub fn refresh_mode(&self) -> RefreshMode {
        self.refresh_mode
    }

    /// 下拉按鈕上的文字，例如「自動更新：自動」（Auto-refresh: Auto）。
    pub fn refresh_mode_button_text(&self) -> String {
        let texts = localization::of(localization::current());
        format(texts.main_refresh_button, &[refresh_mode_text(self.refresh_mode)])
    }

    pub fn summary(&self) -> &Rc<SummaryView> {
        &self.summary
    }

    pub fn banner(&self) -> Option<BannerView> {
        let banner = self.current_banner.as_ref()?;
        Some(BannerView {
            text: banner.text.clone(),
            tone: match banner.kind {
                BannerKind::VersionError | BannerKind::UnexpectedError => BannerTone::Danger,
                _ => BannerTone::Warning,
            },
            buttons: buttons(match banner.kind {
                BannerKind::Unauthorized => &[MainAction::RecheckAuth, OPEN_SETTINGS],
                BannerKind::Offline | BannerKind::ServerErrors => &[MainAction::RetryNow],
                BannerKind::DatabaseRecovered => &[OPEN_REPO_MANAGER],
                BannerKind::UnexpectedError => &[MainAction::OpenDataFolder],
                _ => &[],
            }),
            dismiss_label: can_dismiss(banner.kind).then(|| localization::of(localization::current()).common_close),
        })
    }

    /// 清單是空的時候顯示哪一種說明（spec §10.11）。依序：未登入、離線且沒有資料、正在載入、沒有資料；
    /// 主清單有資料、但篩選後一筆都沒有時是「全部被篩選掉」。有快取資料時照常顯示清單（spec §15「既有資料不清空」）。
    pub fn empty_state(&self) -> Option<EmptyStateView> {
        let texts = localization::of(localization::current());
        let view = |kind, title: &str, detail, actions: &[MainAction]| {
            Some(EmptyStateView { kind, title: title.to_owned(), detail, buttons: buttons(actions) })
        };
        if !self.visible.is_empty() {
            return None;
        }
        let Some(snapshot) = &self.snapshot else {
            return view(EmptyStateKind::Loading, texts.common_loading, "", &[]);
        };
        if !snapshot.rows.is_empty() {
            return view(EmptyStateKind::FilteredOut, texts.empty_filtered_out, "", &[MainAction::ClearFilters]);
        }
        if snapshot.auth == AuthStatus::Unauthorized {
            let detail = if snapshot.token_source == TokenSource::GhEnvironment {
                texts.common_unauthorized_from_environment
            } else {
                texts.empty_unauthorized_hint
            };
            let actions = &[MainAction::RecheckAuth, OPEN_SETTINGS];
            return view(EmptyStateKind::NotLoggedIn, texts.empty_not_logged_in, detail, actions);
        }
        if snapshot.offline {
            return view(EmptyStateKind::Offline, texts.empty_offline, "", &[MainAction::RetryNow]);
        }
        if is_loading(snapshot) {
            // 還不知道有幾個 repo 時只寫「正在載入」。
            let title = if snapshot.loading.total > 0 {
                let progress = [snapshot.loading.completed.to_string(), snapshot.loading.total.to_string()];
                format(texts.empty_loading_progress, &[&progress[0], &progress[1]])
            } else {
                texts.common_loading.to_owned()
            };
            return view(EmptyStateKind::Loading, &title, "", &[]);
        }
        // 監看中 0 個 repo 時再加一句（spec §10.11）。
        let detail = if snapshot.loading.total == 0 { texts.empty_no_data_hint } else { "" };
        view(EmptyStateKind::NoData, texts.empty_no_data, detail, &[OPEN_REPO_MANAGER])
    }

    /// 每 `ELAPSED_REFRESH` 的計時器要不要跑：畫面上有進行中或排隊中的列（時間文字每秒變），
    /// 或有延後中的新增／移除／重排（要在 `REORDER_FREEZE_MAX` 時強制套用）。都沒有時視窗停掉計時器。
    pub fn needs_elapsed_tick(&self) -> bool {
        self.pending_since.is_some() || self.visible.iter().any(|row| self.model_of(row).is_ticking())
    }

    // ── 引擎與使用者的動作 ──────────────────────────────────────────

    /// 引擎發布的新快照。
    pub fn apply(&mut self, snapshot: Arc<MonitorSnapshot>) {
        self.snapshot = Some(snapshot.clone());
        self.release_sending(&snapshot);
        self.update_rows(&snapshot);
        self.filter.update_options(&snapshot.rows);
        self.sync_visible(false);
        self.update_summary();

        // 「自動更新」以使用者剛選的為準；只有引擎那邊真的改變時（例如系統匣切換）才跟著快照。
        if self.last_snapshot_refresh_mode != Some(snapshot.refresh_mode) {
            self.last_snapshot_refresh_mode = Some(snapshot.refresh_mode);
            self.refresh_mode = snapshot.refresh_mode;
        }

        self.update_banner();
    }

    /// App 殼回報的背景錯誤（`AppHost` 的 BackgroundErrorRaised）：每次都是新的一則。
    pub fn set_background_error(&mut self, banner: BannerInfo) {
        self.background_error = Some(banner);
        self.update_banner();
    }

    /// 使用者按了橫幅的 ✕：記住這一則（識別碼，沒有識別碼時用內容），之後不再顯示，改顯示下一則。
    pub fn dismiss_banner(&mut self) {
        let Some(banner) = self.current_banner.take_if(|banner| can_dismiss(banner.kind)) else {
            return;
        };
        if banner.notice_id != 0 {
            self.dismissed_notices.insert(banner.notice_id);
        } else {
            self.dismissed.push(banner);
        }
        self.update_banner();
    }

    /// 換語言之後：程式算出來的文字全部用新的語言重算——摘要列、篩選選項、每一列，以及 App 自己的橫幅（啟動提示、背景錯誤）。
    /// 引擎的橫幅與列的顯示狀態在引擎處理完 `SettingsChanged` 後的下一份快照換成新的語言；
    /// 列的顯示狀態這裡先依目前的語言重新產生，不等快照。
    pub fn refresh_language(&mut self) {
        self.filter.refresh_language();

        let now = self.time.utc_now();
        self.for_each_row(|row| row.refresh_language(now));

        let language = localization::current();
        self.startup_warning = self.startup_warning_factory.as_ref().map(|create| create(language));
        if let Some(background) = &mut self.background_error {
            background.text = localization::of(language).common_unexpected_error.to_owned();
        }

        self.update_summary();
        self.update_banner();
    }

    /// 「自動更新」下拉顯示的模式。
    pub fn show_refresh_mode(&mut self, mode: RefreshMode) {
        self.refresh_mode = mode;
    }

    /// 改篩選條件；有改變時立即重新篩選（使用者自己改的，不延後）。回傳值同 `change` 的，主視窗依它存檔。
    pub fn change_filter(&mut self, change: impl FnOnce(&mut FilterViewModel) -> FilterChange) -> FilterChange {
        let change = change(&mut self.filter);
        if change != FilterChange::None {
            self.sync_visible(true);
        }
        change
    }

    /// 清單可用寬度（扣掉邊距與捲軸）改變：依序隱藏觸發者、分支 chip、時間細節（spec §10.10）。
    pub fn set_list_width(&mut self, width: f64) {
        if !width.is_finite() || width <= 0.0 {
            return;
        }

        let layout = RowLayout {
            show_actor: width >= tuning::HIDE_ACTOR_BELOW,
            show_branch: width >= tuning::HIDE_BRANCH_BELOW,
            show_time_detail: width >= tuning::HIDE_TIME_DETAIL_BELOW,
        };
        if layout != self.layout {
            self.layout = layout;
            let now = self.time.utc_now();
            self.for_each_row(|row| row.set_layout(layout, now));
        }
    }

    /// 選單要開在哪一列；那一列已經不在畫面上時回 `false`，不要開選單。
    pub fn set_menu_row(&mut self, run_id: i64) -> bool {
        self.menu_row = self.visible.iter().find_map(|row| match row {
            VisibleRow::Current(id) if *id == run_id => Some(MenuRow::Current(run_id)),
            VisibleRow::Leaving(model) if model.view().run_id == run_id => {
                Some(MenuRow::Detached(model.view().clone()))
            }
            _ => None,
        });
        self.menu_row.is_some()
    }

    /// run 的右鍵選單（或 ⋯ 選單）開著：新增、移除、重排延後（spec §10.10）。
    pub fn set_menu_open(&mut self, open: bool) {
        self.menu_open = open;
        self.resume_if_unfrozen();
    }

    /// 滑鼠停在某列的按鈕或連結上：新增、移除、重排延後（spec §10.10）。
    pub fn set_pointer_over_button(&mut self, over: bool) {
        self.pointer_over_button = over;
        self.resume_if_unfrozen();
    }

    /// 每 `ELAPSED_REFRESH`：進行中與排隊中的時間文字；延後的重排超過 `REORDER_FREEZE_MAX` 時強制套用。
    pub fn on_elapsed_tick(&mut self) {
        let now = self.time.utc_now();
        for row in &mut self.visible {
            let model = match row {
                VisibleRow::Current(id) => self.rows_by_id.get_mut(id),
                VisibleRow::Leaving(model) => Some(&mut **model),
            };
            if let Some(model) = model.filter(|model| model.is_ticking()) {
                model.refresh_elapsed(now);
            }
        }

        if self.pending_since.is_some() {
            self.sync_visible(false);
        }
    }

    /// 每 `RELATIVE_TEXT_REFRESH`：重算開始時間的相對文字，不重排清單（spec §10.8）。
    pub fn on_relative_tick(&mut self) {
        self.for_each_row(RunRowViewModel::refresh_start_time);
        self.update_summary();
    }

    /// repo 目前的靜音與強制納入設定（靜音此 repo 時保留強制納入的值）。
    pub fn override_of(&self, repo_id: i64) -> RepoOverride {
        self.snapshot
            .iter()
            .flat_map(|snapshot| snapshot.repos.iter())
            .find(|status| status.repo.id == repo_id)
            .map_or(RepoOverride::NONE, |status| status.override_)
    }

    /// 確認了寫入、送出之前：這筆 run 標成送出中，四個寫入項目立即停用（第二階段 spec §9.4）。
    pub fn begin_sending(&mut self, run_id: i64) {
        self.sending.insert(run_id, None);
        self.refresh_row(run_id);
    }

    /// 寫入回傳：記下回傳當下的快照序號，等收到比它新、而且那筆不是 `InFlight` 的快照才清掉標記。
    /// 回傳到這裡之前已經套用了比它新的快照時，用那一份立即判斷，不必再等下一份。
    pub fn end_sending(&mut self, run_id: i64, snapshot_sequence: i64) {
        let Some(returned) = self.sending.get_mut(&run_id) else {
            return;
        };
        *returned = Some(snapshot_sequence);
        if self.snapshot.as_ref().is_some_and(|snapshot| is_released_by(snapshot, snapshot_sequence, run_id)) {
            self.cancel_sending(run_id);
        }
    }

    /// 寫入沒有結果（程式正在結束、未預期的錯誤）：直接清掉標記。
    pub fn cancel_sending(&mut self, run_id: i64) {
        if self.sending.remove(&run_id).is_some() {
            self.refresh_row(run_id);
        }
    }

    // ── 內部 ────────────────────────────────────────────────────────

    fn model_of<'a>(&'a self, row: &'a VisibleRow) -> &'a RunRowViewModel {
        match row {
            VisibleRow::Current(id) => &self.rows_by_id[id],
            VisibleRow::Leaving(model) => model,
        }
    }

    /// 快照裡的每一列，加上還留在畫面上、已經不在快照裡的列。
    fn for_each_row(&mut self, mut action: impl FnMut(&mut RunRowViewModel)) {
        self.rows_by_id.values_mut().for_each(&mut action);
        for row in &mut self.visible {
            if let VisibleRow::Leaving(model) = row {
                action(model);
            }
        }
    }

    fn is_frozen(&self) -> bool {
        self.menu_open || self.pointer_over_button
    }

    /// 以 run id 為鍵更新每一列的內容；不在快照裡的列從索引移除（畫面上的列等下一次同步才移除）。
    fn update_rows(&mut self, snapshot: &MonitorSnapshot) {
        let now = self.time.utc_now();
        let mut seen = HashSet::new();
        for row in snapshot.rows.iter() {
            let id = row.run.id;
            if !seen.insert(id) {
                continue;
            }

            let extras = self.extras_for(snapshot, id);
            if let Some(known) = self.rows_by_id.get_mut(&id) {
                known.update(row.clone(), extras, now);
            } else {
                let created = RunRowViewModel::new(row.clone(), extras, self.layout, self.formatter.clone(), now);
                self.rows_by_id.insert(id, created);
            }
        }

        if let Some(MenuRow::Current(id)) = self.menu_row
            && !seen.contains(&id)
        {
            self.menu_row = self.rows_by_id.get(&id).map(|model| MenuRow::Detached(model.view().clone()));
        }
        for row in &mut self.visible {
            if let VisibleRow::Current(id) = row
                && !seen.contains(id)
                && let Some(model) = self.rows_by_id.remove(id)
            {
                *row = VisibleRow::Leaving(Box::new(model));
            }
        }
        self.rows_by_id.retain(|id, _| seen.contains(id));
    }

    fn extras_for(&self, snapshot: &MonitorSnapshot, id: i64) -> RunRowExtras {
        RunRowExtras {
            is_watched: snapshot.watched_run_ids.contains(&id),
            eta: snapshot.eta.get(&id).cloned(),
            completed_duration: snapshot.completed_durations.get(&id).copied(),
            pull_request_numbers: snapshot.pull_request_numbers.get(&id).cloned().unwrap_or_default(),
            actions: snapshot.actions.get(&id).copied(),
            cancelling: snapshot.cancelling.get(&id).copied(),
            writes_enabled: snapshot.writes_enabled,
            sending: self.sending.contains_key(&id),
        }
    }

    /// 送出中的標記改變時，用目前的快照只更新那一列（不必等下一份快照）。
    fn refresh_row(&mut self, run_id: i64) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let extras = self.extras_for(&snapshot, run_id);
        if let Some(row) = snapshot.rows.iter().find(|row| row.run.id == run_id)
            && let Some(model) = self.rows_by_id.get_mut(&run_id)
        {
            model.update(row.clone(), extras, self.time.utc_now());
        }
    }

    /// 新的快照套用前：已經回傳、而且這份快照已經反映結果的送出中標記清掉（第二階段 spec §5.3 第 2 點）。
    fn release_sending(&mut self, snapshot: &MonitorSnapshot) {
        self.sending
            .retain(|run_id, returned| !returned.is_some_and(|sequence| is_released_by(snapshot, sequence, *run_id)));
    }

    /// 把畫面上的列改成「快照套用篩選後」的順序。輪詢帶來的新增、移除、重排在選單開著或滑鼠停在按鈕上時延後，
    /// 最多延後 `REORDER_FREEZE_MAX`；使用者自己改篩選時立即套用。
    fn sync_visible(&mut self, user_initiated: bool) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };

        // 套用快照到一半出錯時，快照裡的列不一定都建立了：還沒有的不顯示，等下一份快照。
        let mut seen = HashSet::new();
        let target: Vec<i64> = filtering::apply(&snapshot.rows, &self.filter.to_criteria())
            .into_iter()
            .map(|row| row.run.id)
            .filter(|id| seen.insert(*id) && self.rows_by_id.contains_key(id))
            .collect();

        // 已經不在快照裡的列不算相同，就算同一筆 run 又出現了。
        let shown = |row: &VisibleRow| match row {
            VisibleRow::Current(id) => Some(*id),
            VisibleRow::Leaving(_) => None,
        };
        if self.visible.len() == target.len()
            && self.visible.iter().zip(&target).all(|(row, id)| shown(row) == Some(*id))
        {
            self.pending_since = None;
            return;
        }

        if !user_initiated && self.is_frozen() {
            let now = self.time.timestamp();
            let since = *self.pending_since.get_or_insert(now);
            if self.time.elapsed_between(since, now) < tuning::REORDER_FREEZE_MAX {
                return;
            }
        }

        self.pending_since = None;
        let before: HashSet<i64> = self.visible.iter().filter_map(shown).collect();
        self.visible = target.iter().copied().map(VisibleRow::Current).collect();

        // 被篩選掉的列不跟著計時器重算，重新出現時先把相對時間補成現在的值。
        let now = self.time.utc_now();
        for id in target.iter().filter(|id| !before.contains(id)) {
            if let Some(inserted) = self.rows_by_id.get_mut(id) {
                inserted.refresh_start_time();
                inserted.refresh_elapsed(now);
            }
        }
    }

    fn resume_if_unfrozen(&mut self) {
        if !self.is_frozen() && self.pending_since.is_some() {
            self.sync_visible(false);
        }
    }

    fn update_summary(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let texts = localization::of(localization::current());
        let count = |count: usize| i64::try_from(count).unwrap_or(i64::MAX);
        let mut parts = vec![
            plural(count(snapshot.rows.len()), texts.summary_runs_one, texts.summary_runs_other, &[]),
            format(texts.summary_in_progress, &[&snapshot.summary.pending_count.to_string()]),
            format(texts.summary_failed, &[&snapshot.summary.failing_count.to_string()]),
            match snapshot.last_updated_utc {
                Some(updated) => {
                    // 只留 `yyyy-MM-dd HH:mm:ss` 後半的時間（spec §10.3 範例）。
                    let local = self.formatter.full_local(updated);
                    format(texts.common_last_updated, &[local.split(' ').next_back().unwrap_or_default()])
                }
                None => texts.common_never_updated.to_owned(),
            },
        ];

        // 額度和 gh 等工具共用，還沒有任何 core 回應時不顯示（spec §7.4）。
        if let Some(limits) = &snapshot.rate_limit
            && let (Some(remaining), Some(limit)) = (limits.remaining, limits.limit)
        {
            parts.push(format(texts.summary_api_remaining, &[&remaining.to_string(), &limit.to_string()]));
        }

        if snapshot.summary.stale_repo_count > 0 {
            let stale = count(snapshot.summary.stale_repo_count);
            parts.push(plural(stale, texts.stale_repos_one, texts.stale_repos_other, &[]));
        }

        let text = parts.join(SEPARATOR);
        if text != self.summary.text {
            // 內容沒變時沿用同一份，每 RELATIVE_TEXT_REFRESH 重算時畫面不必重建每一段。
            let last = parts.len() - 1;
            for part in &mut parts[..last] {
                part.push_str(SEPARATOR);
            }
            self.summary = Rc::new(SummaryView { text, parts });
        }
    }

    /// 依嚴重度只顯示最重要的一則（`BannerKind` 的宣告順序就是 spec §10.2 的順序；同一種時先出現的優先）。
    /// 來源：引擎的快照、啟動時 DB／設定檔的復原提示、App 殼回報的背景錯誤；使用者關掉的不再顯示。
    fn update_banner(&mut self) {
        let from_engine = self.snapshot.as_ref().and_then(|snapshot| snapshot.banner.as_ref());
        self.current_banner = [from_engine, self.startup_warning.as_ref(), self.background_error.as_ref()]
            .into_iter()
            .flatten()
            .filter(|banner| !self.is_dismissed(banner))
            .min_by_key(|banner| banner.kind as u8)
            .cloned();
    }

    fn is_dismissed(&self, banner: &BannerInfo) -> bool {
        if banner.notice_id != 0 {
            self.dismissed_notices.contains(&banner.notice_id)
        } else {
            self.dismissed.contains(banner)
        }
    }
}

/// 有 ✕ 的橫幅：spec §10.2 表格的動作欄列出「關閉」的那幾種，加上快取資料庫損毀已復原。
/// 後者在 §10.2 只列「開啟 repo 管理」，但它是一次性的啟動提示、又排在「未預期錯誤」之前：
/// 不能關閉的話，這次執行之後的背景例外一則都提示不出來（§15）。所以同樣可以關閉，「開啟 repo 管理」照留。
fn can_dismiss(kind: BannerKind) -> bool {
    matches!(
        kind,
        BannerKind::Deprecated
            | BannerKind::DatabaseRecovered
            | BannerKind::SettingsRecovered
            | BannerKind::UnexpectedError
    )
}

/// 還在驗證 token、還沒拿到 repo 清單，或還有監看中的 repo 沒完成第一次抓取。
/// 看得到 0 個 repo 時用 `MonitorSnapshot::repo_list_fetched` 分辨「清單還沒抓」與「抓回 0 筆」：
/// 抓回 0 筆（例如沒選任何 repo 的 fine-grained PAT）就顯示 spec §10.11 的「沒有資料」與「開啟 repo 管理」。
fn is_loading(snapshot: &MonitorSnapshot) -> bool {
    snapshot.auth == AuthStatus::Unknown
        || (snapshot.repos.is_empty() && !snapshot.repo_list_fetched)
        || snapshot.loading.completed < snapshot.loading.total
}

/// 這份快照是寫入回傳之後發布的（序號比回傳時的大），而且這筆 run 已經不是送出中：引擎在套用了這筆結果的那一步發布快照之後
/// 才從送出中移除，在那之前的快照查表還是舊的。快照裡已經沒有這筆 run 時也算。
fn is_released_by(snapshot: &MonitorSnapshot, returned_sequence: i64, run_id: i64) -> bool {
    snapshot.sequence > returned_sequence
        && !snapshot.actions.get(&run_id).is_some_and(|actions| {
            [actions.rerun_failed_jobs, actions.rerun_all, actions.cancel, actions.force_cancel]
                .contains(&ActionBlock::InFlight)
        })
}
