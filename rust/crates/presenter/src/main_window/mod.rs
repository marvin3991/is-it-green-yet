//! 主視窗的操作：寫入的確認與送出、複製、開啟連結、快速鍵、訊息條（MainWindow.xaml.cs 裡和 WPF 無關的部分；spec §10）。
//!
//! 用法：
//! - UI 執行緒收到快照、按鍵、點擊或計時器時呼叫對應的方法，做完回傳的 [`MainEffect`]，再讀 [`MainWindow::view`] 更新畫面。
//! - 計時器只有一個：每次呼叫之後讀 [`MainWindow::next_tick`]，時間到了呼叫 [`MainWindow::tick`]。
//! - 要在引擎執行緒上做的事（複製失敗 log、寫入）也是 [`MainEffect`]，做完把結果交給 `finish_…`；不管成功、失敗、取消都要呼叫。

pub mod keyboard;
pub mod list_width;
pub mod run_menu;
pub mod view;

use std::fmt;
use std::sync::Arc;

use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::display::web_links;
use iigy_core::engine::{BannerInfo, CopyLogResult, EngineCommand, MonitorSnapshot, WriteResult};
use iigy_core::error::attempt;
use iigy_core::github::WriteAction;
use iigy_core::localization::write_text;
use iigy_core::localization::{self, TextTable, format};
use iigy_core::models::{AppSettings, RefreshMode, RepoOverride};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::uri::Uri;
use iigy_core::{CoreError, Result, tuning};

use crate::app_host::StartupWarning;
use crate::app_startup::{APP_TITLE, apply_language};
use crate::dialogs::ConfirmDialogView;
use crate::filter_view_model::{FilterChange, FilterViewModel};
use crate::keyboard::{Key, KeyOutcome, Modifiers};
use crate::main_view_model::{MainAction, MainViewModel, REFRESH_MODES, StartupBanner, refresh_mode_text};
use crate::run_row_view_model::{RowLink, RunRowView};
use crate::tray::TRAY_FAILED_CONTEXT;
use crate::window_host::WindowHost;
use crate::window_navigator::{DialogWindow, OPEN_DATA_FOLDER_FAILED_CONTEXT};
use crate::window_placement::{DipRect, MainWindowPlacement, WindowState};

use keyboard::{FocusTarget, KeyIntent, key_intent};
use list_width::ListMetrics;
use run_menu::{RunCommand, RunMenuEntry, RunMenuView};
use view::{
    Dropdown, DropdownChoice, DropdownItem, DropdownView, FilterBarView, FilterButtonView, MainView, RunListView,
    TitleBarView,
};

/// 設計選擇：訊息條停留的時間（同 SAM 主視窗的訊息條）。
pub const SNACKBAR_DURATION: TimeSpan = TimeSpan::from_secs(4);

/// 要 App 做的事。
#[derive(Debug)]
#[must_use]
pub enum MainEffect {
    /// 用預設瀏覽器開啟（`Uri` 的文字，保留編碼），結果交給 [`MainWindow::finish_open_link`]。
    OpenLink(Uri),
    /// 放進剪貼簿：只試一次、不等待，結果交給 [`MainWindow::finish_clipboard`]，重試由它安排。
    SetClipboard(ClipboardWrite),
    /// `AppHost::copy_failed_log`，結果交給 [`MainWindow::finish_copy_failed_log`]。
    CopyFailedLog(CopyFailedLogRequest),
    /// 以主視窗為 owner 開確認對話框，答案交給 [`MainWindow::answer_confirm`]。
    ShowConfirm(ConfirmDialogView),
    /// `AppHost::send_write`，結果交給 [`MainWindow::finish_send_write`]。
    SendWrite(SendWriteRequest),
    /// 顯示錯誤對話框：`AppErrors::show`。
    ShowError(String),
    /// 開啟對話框：`WindowNavigator::open`。
    OpenDialog(DialogWindow),
    /// 用檔案總管開啟資料夾（`AppPaths::root_directory`），結果交給 [`MainWindow::finish_open_data_folder`]。
    OpenDataFolder,
    /// 焦點移到搜尋框並選取全部文字。
    FocusSearch,
}

/// 一次「放進剪貼簿」。
#[derive(Clone, PartialEq, Eq)]
pub struct ClipboardWrite {
    pub id: u64,
    pub text: String,
}

/// 內容可能是 job log，不印出來。
impl fmt::Debug for ClipboardWrite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClipboardWrite").field("id", &self.id).field("text_len", &self.text.len()).finish()
    }
}

#[derive(Clone, Debug)]
pub struct CopyFailedLogRequest {
    pub repo_id: i64,
    pub run_id: i64,
    pub cancel: Cancel,
}

#[derive(Clone, Debug)]
pub struct SendWriteRequest {
    pub action: WriteAction,
    pub repo_id: i64,
    pub run_id: i64,
    /// 確認對話框上顯示的那一次嘗試。
    pub expected_attempt: i32,
    pub cancel: Cancel,
}

/// 列上可以點的連結（spec §10.5、§10.7）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowPart {
    Repo,
    Trigger,
    Branch,
}

/// 使用者要關閉視窗時怎麼做（spec §10.1）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseDecision {
    /// 取消關閉、隱藏視窗：收到系統匣，不是結束程式。
    HideToTray,
    /// 照常關閉。App 等視窗真的關掉才結束程式（`AppLifetime`）。
    Close,
}

/// 把視窗叫回前景的步驟，依序：顯示視窗 → `restore_to` 有值時換成那個狀態 → 置頂 → 啟用 → 置頂改成 `topmost_after`。
/// 置頂關閉時，單純啟用不一定能搶到前景，所以先短暫置頂再還原（同 SAM）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BringToFront {
    pub restore_to: Option<WindowState>,
    pub topmost_after: bool,
}

pub struct MainWindow {
    time: Arc<dyn TimeProvider>,
    view_model: MainViewModel,

    /// 程式結束時取消進行中的使用者操作（複製失敗 log、寫入）。
    lifetime: CancellationToken,

    is_visible: bool,
    /// 視窗隱藏期間收到的最新快照：顯示時才套用，收在系統匣時不做任何畫面更新。
    hidden_snapshot: Option<Arc<MonitorSnapshot>>,

    is_exiting: bool,
    is_closed: bool,
    is_detached: bool,
    is_tray_available: bool,

    placement: MainWindowPlacement,

    selected_run_id: Option<i64>,
    is_run_menu_open: bool,
    open_dropdown: Option<Dropdown>,

    /// 確認對話框開著時，按下選單項目當下記的值（第二階段 spec §9.2）。
    confirming: Option<SendWriteRequest>,

    snackbar: Option<Snackbar>,
    copies: Vec<PendingCopy>,
    last_copy_id: u64,

    // ── 計時器：下一次的單調時間戳，`None` 是沒在跑 ──
    elapsed_due: Option<i64>,
    relative_due: Option<i64>,
}

struct Snackbar {
    text: String,
    hide_at: i64,
}

/// 還沒放進剪貼簿的一次複製。
struct PendingCopy {
    write: ClipboardWrite,
    kind: CopyKind,
    failures: usize,
    /// 下一次重試的時間；`None` 是正在等 App 回報這一次的結果。
    retry_at: Option<i64>,
}

enum CopyKind {
    RunUrl,
    /// 成功時顯示引擎給的訊息。
    FailedLog {
        message: String,
    },
}

impl CopyKind {
    /// 未預期錯誤寫進 error.log 的標題。
    fn context(&self) -> &'static str {
        match self {
            Self::RunUrl => "複製 run 網址",
            Self::FailedLog { .. } => COPY_FAILED_LOG_CONTEXT,
        }
    }
}

const COPY_FAILED_LOG_CONTEXT: &str = "複製失敗 log";

impl MainWindow {
    /// `placement`：`MainWindowPlacement::restore` 給的；它同時給建立視窗用的位置。
    pub fn new(
        settings: &AppSettings,
        startup_warning: Option<&StartupWarning>,
        placement: MainWindowPlacement,
        time: Arc<dyn TimeProvider>,
    ) -> Self {
        let filter = FilterViewModel::new(&settings.filters);
        let startup_banner = startup_warning
            .cloned()
            .map(|warning| -> StartupBanner { Box::new(move |language| warning.banner(language)) });
        Self {
            view_model: MainViewModel::new(time.clone(), filter, startup_banner, settings.refresh_mode),
            time,
            lifetime: CancellationToken::new(),
            is_visible: false,
            hidden_snapshot: None,
            is_exiting: false,
            is_closed: false,
            is_detached: false,
            is_tray_available: false,
            placement,
            selected_run_id: None,
            is_run_menu_open: false,
            open_dropdown: None,
            confirming: None,
            snackbar: None,
            copies: Vec::new(),
            last_copy_id: 0,
            elapsed_due: None,
            relative_due: None,
        }
    }

    // ── 畫面 ────────────────────────────────────────────────────────

    /// `settings`：目前的設定（`AppHost::settings`）。
    pub fn view(&self, settings: &AppSettings) -> MainView {
        let texts = texts();
        MainView {
            title_bar: TitleBarView {
                title: APP_TITLE,
                pin_label: if settings.always_on_top { texts.main_unpin } else { texts.main_pin },
                repo_manager_label: texts.common_repo_manager,
                settings_label: texts.common_settings,
                close_label: if self.closes_to_tray(settings) { texts.main_close_to_tray } else { texts.main_exit },
            },
            topmost: settings.always_on_top,
            banner: self.view_model.banner(),
            summary: self.view_model.summary().clone(),
            refresh_mode_text: self.view_model.refresh_mode_button_text(),
            filter_bar: self.filter_bar(),
            run_list: RunListView {
                accessible_name: texts.main_run_list,
                rows: self.view_model.rows().cloned().collect(),
                selected_run_id: self.selected_run_id,
                more_actions_label: texts.main_more_actions,
                watched_tooltip: texts.main_watched_tooltip,
            },
            empty_state: self.view_model.empty_state(),
            run_menu: self.run_menu().filter(|_| self.is_run_menu_open),
            dropdown: self.open_dropdown.map(|dropdown| self.dropdown(dropdown)),
            snackbar: self.snackbar.as_ref().map(|snackbar| snackbar.text.clone()),
        }
    }

    pub fn view_model(&self) -> &MainViewModel {
        &self.view_model
    }

    fn filter_bar(&self) -> FilterBarView {
        let texts = texts();
        let filter = self.view_model.filter();
        FilterBarView {
            fields: filter
                .fields()
                .iter()
                .map(|field| FilterButtonView {
                    field: field.field(),
                    automation_id: field.field().automation_id(),
                    label: field.label(),
                    has_selection: field.has_selection(),
                    enabled: field.has_options(),
                })
                .collect(),
            search_text: filter.search_text().to_owned(),
            search_accessible_name: texts.common_search,
            search_placeholder: filter.is_search_empty().then_some(texts.common_search_placeholder),
            attention_only_text: texts.main_attention_only,
            attention_only: filter.attention_only(),
            clear_filters_text: filter.has_active_filter().then_some(texts.common_clear_filters),
        }
    }

    // ── 快照（spec §10.8、§10.10）────────────────────────────────────

    /// 引擎發布的最新快照（`HostEvent::Snapshot`：已經轉到 UI 執行緒，連續好幾份只留最新的一份）。
    pub fn on_snapshot(&mut self, host: &dyn WindowHost, snapshot: Arc<MonitorSnapshot>) {
        if self.is_detached {
            return;
        }
        if self.is_visible {
            self.hidden_snapshot = None;
            self.apply_snapshot(host, snapshot);
        } else {
            self.hidden_snapshot = Some(snapshot);
        }
    }

    /// 視窗顯示或隱藏（最小化仍算看得到，照常更新）。隱藏時開著的選單與下拉一起關掉。
    pub fn set_visible(&mut self, host: &dyn WindowHost, is_visible: bool) {
        if self.is_visible == is_visible {
            return;
        }
        self.is_visible = is_visible;
        if is_visible {
            if let Some(snapshot) = self.hidden_snapshot.take() {
                self.apply_snapshot(host, snapshot);
            }

            // 收在系統匣期間計時器停著，回來時先補成現在的時間文字。
            self.view_model.on_relative_tick();
            self.view_model.on_elapsed_tick();
        } else {
            self.close_popups();
            // 隱藏的視窗不一定收得到「滑鼠移開」，留著的話下次顯示時重排會白白延後。
            self.view_model.set_pointer_over_button(false);
        }
        self.after_change();
    }

    /// 視窗現在看不看得到：對話框與錯誤訊息要不要擺在它上面（`WindowNavigator::open`、`AppErrors` 的參數）。
    pub fn is_visible(&self) -> bool {
        self.is_visible
    }

    fn close_popups(&mut self) {
        self.close_dropdown();
        if self.is_run_menu_open {
            self.close_run_menu();
        }
    }

    /// 套用一份快照。這裡每秒都會跑，失敗時不能交給未預期錯誤的對話框（每次都跳）：
    /// 改成寫 error.log，同一種錯誤 10 分鐘內只用橫幅提示一次（spec §15）。
    fn apply_snapshot(&mut self, host: &dyn WindowHost, snapshot: Arc<MonitorSnapshot>) {
        let applied = attempt(|| {
            self.view_model.apply(snapshot);
            Ok(())
        });
        if let Err(error) = applied {
            host.report_background_error("更新主畫面", &error);
        }
        self.after_change();
    }

    /// `AppHost` 回報的背景錯誤（`HostEvent::BackgroundError`）：每次都是新的一則橫幅。
    pub fn show_background_error(&mut self, banner: BannerInfo) {
        if !self.is_detached {
            self.view_model.set_background_error(banner);
        }
    }

    // ── 計時器 ──────────────────────────────────────────────────────

    /// 多久之後要呼叫 [`Self::tick`]；`None` 時不需要計時器。不大於 0 是已經到期。
    pub fn next_tick(&self) -> Option<TimeSpan> {
        let now = self.time.timestamp();
        let due = [self.elapsed_due, self.relative_due, self.snackbar.as_ref().map(|snackbar| snackbar.hide_at)];
        let retries = self.copies.iter().map(|copy| copy.retry_at);
        due.into_iter().chain(retries).flatten().min().map(|due| self.time.elapsed_between(now, due))
    }

    /// 執行已經到期的計時器；沒有到期時不做事。
    #[must_use]
    pub fn tick(&mut self) -> Vec<MainEffect> {
        let now = self.time.timestamp();
        let is_due = |due: &mut Option<i64>| due.take_if(|due| *due <= now).is_some();
        if is_due(&mut self.elapsed_due) {
            self.view_model.on_elapsed_tick();
        }
        if is_due(&mut self.relative_due) {
            self.view_model.on_relative_tick();
        }
        self.snackbar.take_if(|snackbar| snackbar.hide_at <= now);
        self.after_change();

        self.copies
            .iter_mut()
            .filter_map(|copy| is_due(&mut copy.retry_at).then(|| MainEffect::SetClipboard(copy.write.clone())))
            .collect()
    }

    /// 清單可能改變之後：不在畫面上的列不再是選取的列，計時器依需要開始或停止。
    ///
    /// 視窗看得到時才跑計時器（進行中的已執行時間每 `ELAPSED_REFRESH`、相對時間每 `RELATIVE_TEXT_REFRESH`，spec §10.8）；
    /// 每秒的計時器另外只在有進行中／排隊中的列或延後中的重排時跑。收在系統匣時不喚醒 UI 執行緒。
    fn after_change(&mut self) {
        if self.selected_run_id.is_some_and(|run_id| self.view_model.row(run_id).is_none()) {
            self.selected_run_id = None;
        }

        let now = self.time.timestamp();
        let runs = self.is_visible && !self.is_detached;
        let update = |due: &mut Option<i64>, needed: bool, interval: TimeSpan| {
            *due = needed.then(|| due.unwrap_or(now + interval.ticks()));
        };
        update(&mut self.relative_due, runs, tuning::RELATIVE_TEXT_REFRESH);
        update(&mut self.elapsed_due, runs && self.view_model.needs_elapsed_tick(), tuning::ELAPSED_REFRESH);
    }

    // ── 鍵盤（spec §10.12）──────────────────────────────────────────

    /// 在交給焦點所在的元件之前呼叫。選單或下拉開著時按鍵屬於它們：這裡只處理 Esc（關掉），其他一律不處理。
    pub fn key_down(
        &mut self,
        host: &mut dyn WindowHost,
        key: Key,
        modifiers: Modifiers,
        focus: FocusTarget,
    ) -> KeyOutcome<MainEffect> {
        if self.is_run_menu_open || self.open_dropdown.is_some() {
            if key != Key::Escape {
                return KeyOutcome::IGNORED;
            }
            self.close_popups();
            return KeyOutcome::handled(None);
        }

        let effect = match key_intent(key, modifiers, focus) {
            None => return KeyOutcome::IGNORED,
            Some(KeyIntent::RefreshNow) => {
                self.refresh_now(host);
                None
            }
            Some(KeyIntent::FocusSearch) => Some(MainEffect::FocusSearch),
            Some(KeyIntent::ClearSearch) => {
                self.set_search_text(host, "");
                None
            }
            Some(KeyIntent::OpenRun(run_id)) => self.open_run(host, run_id),
            Some(KeyIntent::OpenRunMenu(run_id)) => {
                return KeyOutcome { handled: self.open_run_menu(run_id), effect: None };
            }
        };
        KeyOutcome::handled(effect)
    }

    // ── 清單（spec §10.5、§10.9、§10.10）─────────────────────────────

    /// 清單的尺寸改變（第一次排版、調整視窗大小、捲軸出現或消失）。
    pub fn set_list_metrics(&mut self, metrics: &ListMetrics) {
        self.view_model.set_list_width(metrics.content_width());
    }

    /// 滑鼠是不是停在某一列的按鈕或連結（repo、PR、commit、分支 chip、⋯）上；離開清單時是 `false`。
    /// 捲軸也是清單的一部分，但不在任何一列裡，不算。
    pub fn set_pointer_over_row_button(&mut self, is_over: bool) {
        self.view_model.set_pointer_over_button(is_over);
        self.after_change();
    }

    pub fn select_run(&mut self, run_id: i64) {
        if self.view_model.row(run_id).is_some() {
            self.selected_run_id = Some(run_id);
        }
    }

    /// 在選取的列上按 Enter。
    #[must_use]
    pub fn open_run(&mut self, host: &dyn WindowHost, run_id: i64) -> Option<MainEffect> {
        let link = self.view_model.row(run_id)?.run_link.clone();
        self.open_link(host, &link)
    }

    #[must_use]
    pub fn open_row_link(&mut self, host: &dyn WindowHost, run_id: i64, part: RowPart) -> Option<MainEffect> {
        let row = self.view_model.row(run_id)?;
        let link = match part {
            RowPart::Repo => row.repo_actions_link.clone(),
            RowPart::Trigger => row.trigger_link.clone()?,
            RowPart::Branch => row.branch_link.clone()?,
        };
        self.open_link(host, &link)
    }

    /// 右鍵、Shift+F10、選單鍵與 ⋯ 按鈕開的是同一個選單；⋯ 開在按鈕下方，其他照平台的慣例。這一列同時變成選取的列。
    /// 那一列已經不在畫面上（例如正在移除）時回 `false`，不要開選單，免得選單沒有對應的 run。
    #[must_use]
    pub fn open_run_menu(&mut self, run_id: i64) -> bool {
        if !self.view_model.set_menu_row(run_id) {
            return false;
        }
        self.close_dropdown();
        self.selected_run_id = Some(run_id);
        self.is_run_menu_open = true;
        self.view_model.set_menu_open(true);
        true
    }

    /// 選單關掉了（點了項目、點外面、Esc）。延後的重排在這裡套用。
    pub fn close_run_menu(&mut self) {
        self.is_run_menu_open = false;
        self.view_model.set_menu_open(false);
        self.after_change();
    }

    /// run 選單的內容，開著的期間跟著快照更新；從沒開過時是 `None`。
    pub fn run_menu(&self) -> Option<RunMenuView> {
        self.view_model.menu_row().map(|row| RunMenuView::of(row))
    }

    /// 按下 run 選單的一個項目，作用在選單開著的那一筆；在 [`Self::close_run_menu`] 之前或之後呼叫都可以。
    /// 快照可能剛好在按下之前停用或拿掉這個項目（例如別人重跑了、離線）：以現在的內容為準，不能用的不做事。
    #[must_use]
    pub fn run_command(&mut self, host: &dyn WindowHost, command: RunCommand) -> Option<MainEffect> {
        let row = self.view_model.menu_row()?.clone();
        let is_offered = |entry: &RunMenuEntry| match entry {
            RunMenuEntry::Item(item) => item.command == command && item.enabled,
            RunMenuEntry::Separator => false,
        };
        if !RunMenuView::of(&row).entries.iter().any(is_offered) {
            return None;
        }

        match command {
            RunCommand::OpenRun => self.open_link(host, &row.run_link),
            RunCommand::OpenPullRequest => self.open_link(host, row.pull_request_link.as_ref()?),
            RunCommand::OpenCommit => self.open_link(host, &row.commit_link),
            RunCommand::CopyRunUrl => Some(self.start_copy(row.run_url_text.clone(), CopyKind::RunUrl)),
            RunCommand::CopyFailedLog => {
                self.show_message(texts().message_fetching_logs);
                let request = CopyFailedLogRequest { repo_id: row.repo_id, run_id: row.run_id, cancel: self.cancel() };
                Some(MainEffect::CopyFailedLog(request))
            }
            RunCommand::ToggleWatch => {
                // 畫面在下一份快照更新。
                host.post(EngineCommand::SetWatched { run_id: row.run_id, watched: !row.is_watched });
                None
            }
            RunCommand::MuteRepo => {
                self.mute_repo(host, &row);
                None
            }
            RunCommand::Write(action) => Some(self.begin_write(action, &row)),
        }
    }

    /// 「靜音此 repo」：寫入 repo_overrides，引擎下一步就從清單與計數移除（spec §10.9）。保留原本的強制納入值。
    fn mute_repo(&mut self, host: &dyn WindowHost, row: &RunRowView) {
        let value = RepoOverride { muted: true, ..self.view_model.override_of(row.repo_id) };
        host.post(EngineCommand::SetOverride { repo_id: row.repo_id, value });
        self.show_message(format(texts().message_repo_muted, &[&row.repo_full_name]));
    }

    // ── 複製（spec §10.9）───────────────────────────────────────────

    /// 引擎取回失敗的 job log：放進剪貼簿，或顯示為什麼沒有。
    #[must_use]
    pub fn finish_copy_failed_log(
        &mut self,
        host: &dyn WindowHost,
        result: Result<CopyLogResult>,
    ) -> Option<MainEffect> {
        match result {
            Ok(CopyLogResult { success: true, text: Some(text), message }) => {
                Some(self.start_copy(text, CopyKind::FailedLog { message }))
            }
            Ok(result) => {
                self.show_message(result.message);
                None
            }
            // 程式正在結束，引擎已經停止。
            Err(CoreError::Cancelled | CoreError::Disposed) => None,
            Err(error) => {
                self.report_unexpected(host, COPY_FAILED_LOG_CONTEXT, &error);
                None
            }
        }
    }

    fn start_copy(&mut self, text: String, kind: CopyKind) -> MainEffect {
        self.last_copy_id += 1;
        let write = ClipboardWrite { id: self.last_copy_id, text };
        self.copies.push(PendingCopy { write: write.clone(), kind, failures: 0, retry_at: None });
        MainEffect::SetClipboard(write)
    }

    /// App 試過一次剪貼簿的結果。作業系統回報失敗（`CoreError::Os`）是剪貼簿被其他程式佔用：
    /// 重試 `CLIPBOARD_RETRIES` 次，每次間隔 `CLIPBOARD_RETRY_DELAY`，由計時器再要求一次，等待時畫面照常更新。
    pub fn finish_clipboard(&mut self, host: &dyn WindowHost, id: u64, result: Result<()>) {
        let Some(index) = self.copies.iter().position(|copy| copy.write.id == id) else {
            return;
        };
        if matches!(result, Err(CoreError::Os { .. })) && self.copies[index].failures < tuning::CLIPBOARD_RETRIES {
            self.copies[index].failures += 1;
            self.copies[index].retry_at = Some(self.time.timestamp() + tuning::CLIPBOARD_RETRY_DELAY.ticks());
            return;
        }

        let copy = self.copies.remove(index);
        match result {
            Ok(()) => match copy.kind {
                CopyKind::RunUrl => self.show_message(texts().message_run_url_copied),
                CopyKind::FailedLog { message } => self.show_message(message),
            },
            Err(error @ CoreError::Os { .. }) => {
                host.error_log().write("複製到剪貼簿失敗", &error);
                self.show_message(texts().message_clipboard_busy);
            }
            Err(error) => self.report_unexpected(host, copy.kind.context(), &error),
        }
    }

    // ── 寫入：重跑與取消（第二階段 spec §9.1～§9.4）───────────────────

    /// 四個寫入項目共用的流程：確認 → 標成送出中 →「正在送出…」→ 交給引擎 → 顯示結果（第二階段 spec §9.2、§9.4）。
    ///
    /// 按下的當下就記下要送的值與對話框的文字：選單一關，延後的重排就會套用；對話框開著時這筆 run 也可能被別人重跑，
    /// 引擎用記下的 run_attempt 比對（`expected_attempt`）。
    fn begin_write(&mut self, action: WriteAction, row: &RunRowView) -> MainEffect {
        self.confirming = Some(SendWriteRequest {
            action,
            repo_id: row.repo_id,
            run_id: row.run_id,
            expected_attempt: row.run_attempt,
            cancel: self.cancel(),
        });
        let text = write_text::confirm(action, &row.confirm_target(), localization::current());
        MainEffect::ShowConfirm(ConfirmDialogView::new(&text))
    }

    /// 確認對話框關掉了；「不要」、Esc、開不起來都是 `false`。
    #[must_use]
    pub fn answer_confirm(&mut self, is_confirmed: bool) -> Option<MainEffect> {
        let request = self.confirming.take()?;
        if !is_confirmed || self.lifetime.is_cancelled() {
            return None;
        }
        self.view_model.begin_sending(request.run_id);
        self.show_message(write_text::sending(localization::current()));
        Some(MainEffect::SendWrite(request))
    }

    /// 已受理與未送出用訊息條，被拒與結果不確定用錯誤對話框；程式正在結束時不顯示（同複製失敗 log）。
    #[must_use]
    pub fn finish_send_write(
        &mut self,
        host: &dyn WindowHost,
        run_id: i64,
        result: Result<WriteResult>,
    ) -> Option<MainEffect> {
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                self.view_model.cancel_sending(run_id);
                // 程式正在結束，引擎已經停止：不顯示。
                if !matches!(error, CoreError::Cancelled | CoreError::Disposed) {
                    self.report_unexpected(host, "送出寫入", &error);
                }
                return None;
            }
        };

        self.view_model.end_sending(run_id, result.snapshot_sequence);
        if self.lifetime.is_cancelled() {
            return None;
        }
        let shown = write_text::result(&result, localization::current())?;
        if shown.as_dialog {
            return Some(MainEffect::ShowError(shown.text));
        }
        self.show_message(shown.text);
        None
    }

    // ── 篩選列、自動更新（spec §10.3、§10.4）─────────────────────────

    pub fn set_search_text(&mut self, host: &mut dyn WindowHost, text: &str) {
        self.change_filter(host, |filter| filter.set_search_text(text));
    }

    pub fn set_attention_only(&mut self, host: &mut dyn WindowHost, attention_only: bool) {
        self.change_filter(host, |filter| filter.set_attention_only(attention_only));
    }

    fn change_filter(&mut self, host: &mut dyn WindowHost, change: impl FnOnce(&mut FilterViewModel) -> FilterChange) {
        if self.view_model.change_filter(change) == FilterChange::Preferences {
            // 篩選偏好（不含搜尋文字）存進 settings.json（spec §10.4）。
            let preferences = self.view_model.filter().to_preferences();
            host.change_settings(&mut |settings| settings.filters = preferences.clone());
            self.try_save_settings(host);
        }
        self.after_change();
    }

    /// 按下篩選或「自動更新」的按鈕：開它的下拉，已經開著時關掉。
    /// 滑鼠、鍵盤與 UI Automation 的 Toggle（報讀軟體的主要動作）都要走這裡。同時只會有一個下拉或選單開著。
    /// 停用的按鈕（沒有選項的篩選）不做事。
    pub fn toggle_dropdown(&mut self, dropdown: Dropdown) {
        let opens = self.open_dropdown != Some(dropdown);
        if opens && matches!(dropdown, Dropdown::Filter(field) if !self.view_model.filter().field(field).has_options())
        {
            return;
        }
        self.close_popups();
        self.open_dropdown = opens.then_some(dropdown);
    }

    /// 下拉關掉了（點外面、Esc）：按鈕回到未按下。
    pub fn close_dropdown(&mut self) {
        self.open_dropdown = None;
    }

    /// 一個下拉現在的內容，不論有沒有開著。
    pub fn dropdown(&self, dropdown: Dropdown) -> DropdownView {
        let items = match dropdown {
            Dropdown::Filter(field) => {
                let options = self.view_model.filter().field(field).options();
                options
                    .iter()
                    .map(|option| DropdownItem {
                        choice: DropdownChoice::Filter { field, value: option.value.clone() },
                        text: option.text.clone(),
                        checked: option.is_checked,
                    })
                    .collect()
            }
            Dropdown::RefreshMode => REFRESH_MODES
                .into_iter()
                .map(|mode| DropdownItem {
                    choice: DropdownChoice::RefreshMode(mode),
                    text: refresh_mode_text(mode).to_owned(),
                    checked: mode == self.view_model.refresh_mode(),
                })
                .collect(),
        };
        DropdownView { dropdown, items, stays_open: matches!(dropdown, Dropdown::Filter(_)) }
    }

    /// 按下下拉裡的一個項目：篩選切換勾選、下拉留著；自動更新套用並關閉。
    pub fn choose(&mut self, host: &mut dyn WindowHost, choice: &DropdownChoice) {
        match choice {
            DropdownChoice::Filter { field, value } => {
                let options = self.view_model.filter().field(*field).options();
                if let Some(option) = options.iter().find(|option| option.value == *value) {
                    let is_checked = !option.is_checked;
                    self.change_filter(host, |filter| filter.set_option_checked(*field, value, is_checked));
                }
            }
            DropdownChoice::RefreshMode(mode) => {
                self.close_dropdown();
                self.set_refresh_mode(host, *mode);
            }
        }
    }

    /// 「自動更新」的選擇（spec §10.3）：交給引擎、存進 settings.json；選「暫停」時記住前一個模式（previousRefreshMode）。
    pub fn set_refresh_mode(&mut self, host: &mut dyn WindowHost, mode: RefreshMode) {
        self.view_model.show_refresh_mode(mode);
        if host.settings().refresh_mode == mode {
            return;
        }

        host.change_settings(&mut |settings| {
            if mode == RefreshMode::Paused {
                settings.previous_refresh_mode = settings.refresh_mode;
            }
            settings.refresh_mode = mode;
        });
        host.post(EngineCommand::SetRefreshMode(mode));
        self.try_save_settings(host);
    }

    /// 系統匣的「暫停自動更新／恢復自動更新」：暫停時設成 Paused，恢復時回到 previousRefreshMode（spec §10.3）。
    pub fn toggle_auto_refresh_paused(&mut self, host: &mut dyn WindowHost) {
        let settings = host.settings();
        let is_paused = settings.refresh_mode == RefreshMode::Paused;
        let mode = if is_paused { settings.previous_refresh_mode } else { RefreshMode::Paused };
        self.set_refresh_mode(host, mode);
    }

    // ── 標題列、橫幅、空狀態的按鈕 ───────────────────────────────────

    /// 橫幅、空狀態與篩選列的按鈕；標題列的 repo 管理與設定也用它。
    #[must_use]
    pub fn perform(&mut self, host: &mut dyn WindowHost, action: MainAction) -> Option<MainEffect> {
        match action {
            MainAction::RecheckAuth => host.post(EngineCommand::RecheckAuth),
            MainAction::RetryNow => self.refresh_now(host),
            MainAction::ClearFilters => self.change_filter(host, FilterViewModel::clear_all),
            MainAction::OpenDialog(window) => return Some(MainEffect::OpenDialog(window)),
            MainAction::OpenDataFolder => return Some(MainEffect::OpenDataFolder),
        }
        None
    }

    /// 全量刷新（F5、橫幅與空狀態的「立即重試」、系統匣的「立即刷新」，spec §6.6）。
    pub fn refresh_now(&self, host: &dyn WindowHost) {
        host.post(EngineCommand::RefreshAll);
    }

    pub fn dismiss_banner(&mut self) {
        self.view_model.dismiss_banner();
    }

    pub fn toggle_pin(&mut self, host: &mut dyn WindowHost) {
        host.change_settings(&mut |settings| settings.always_on_top = !settings.always_on_top);
        self.try_save_settings(host);
    }

    /// [`MainEffect::OpenDataFolder`] 的結果：開不起來時寫 error.log 並提示。
    pub fn finish_open_data_folder(&mut self, host: &dyn WindowHost, result: Result<()>) {
        if let Err(error) = result {
            host.error_log().write(OPEN_DATA_FOLDER_FAILED_CONTEXT, &error);
            self.show_message(texts().common_folder_failed);
        }
    }

    /// 設定頁儲存成功、關掉之後即時套用：「視窗置頂」（spec §11.2）、✕ 的說明（這兩樣重讀 [`Self::view`] 就是新的）與介面語言。
    /// 換了語言時回 `true`：共用的目前語言已經換好、主視窗的文字也重算了，App 要再叫系統匣與其他開著的視窗重算。
    #[must_use]
    pub fn apply_saved_settings(&mut self, settings: &AppSettings) -> bool {
        let changed = apply_language(settings.language);
        if changed {
            self.refresh_language();
        }
        changed
    }

    /// 目前語言改變之後重算文字。
    pub fn refresh_language(&mut self) {
        self.view_model.refresh_language();
        self.after_change();
    }

    // ── 連結（spec §10.7）───────────────────────────────────────────

    /// 只開 https://github.com/ 的網址；不符合就不開並寫 error.log。
    fn open_link(&mut self, host: &dyn WindowHost, link: &RowLink) -> Option<MainEffect> {
        if let Some(uri) = link.uri.as_ref().filter(|uri| web_links::is_allowed(uri)) {
            return Some(MainEffect::OpenLink(uri.clone()));
        }
        let written = link.uri.as_ref().map(Uri::to_string).unwrap_or_default();
        let message = format!("網址不是 https://github.com/，不開啟：{written}");
        host.error_log().write_message("開啟連結", &message);
        self.show_message(texts().message_link_blocked);
        None
    }

    /// [`MainEffect::OpenLink`] 的結果：開不起來時寫 error.log 並提示。
    pub fn finish_open_link(&mut self, host: &dyn WindowHost, result: Result<()>) {
        if let Err(error) = result {
            host.error_log().write("開啟連結失敗", &error);
            self.show_message(texts().message_browser_failed);
        }
    }

    // ── 視窗（spec §10.1）───────────────────────────────────────────

    /// 系統匣圖示是否可用。不可用時 ✕ 直接結束程式，而不是收到看不到的系統匣（spec §10.1、§12）。
    pub fn set_tray_available(&mut self, is_available: bool) {
        self.is_tray_available = is_available;
    }

    /// 啟動之後系統匣圖示才確定加不進去（重試的次數用完）：改成一般視窗，寫 error.log。
    /// 回 `true` 時要顯示主視窗：它正收在系統匣，不顯示的話程式在背景跑、卻沒有任何地方叫得出來。
    #[must_use]
    pub fn tray_failed(&mut self, host: &dyn WindowHost, error: &CoreError) -> bool {
        host.error_log().write(TRAY_FAILED_CONTEXT, error);
        self.set_tray_available(false);
        !self.is_visible
    }

    fn closes_to_tray(&self, settings: &AppSettings) -> bool {
        settings.minimize_to_tray && self.is_tray_available
    }

    /// 視窗在一般位置建好了，還沒顯示。回 `true` 時切成最大化。
    #[must_use]
    pub fn window_created(&mut self) -> bool {
        self.placement.window_created()
    }

    pub fn window_state_changed(&mut self, state: WindowState) {
        self.placement.state_changed(state);
    }

    /// 把視窗叫回前景，供系統匣、重複啟動與提示視窗使用（同 SAM）。`state` 是視窗現在的狀態。
    pub fn bring_to_front(&self, settings: &AppSettings, state: WindowState) -> BringToFront {
        BringToFront {
            restore_to: (state == WindowState::Minimized).then(|| self.placement.state_before_minimized()),
            topmost_after: settings.always_on_top,
        }
    }

    /// 真正結束程式（系統匣的「結束」）：接著關閉視窗，[`Self::close_requested`] 就不會改成收到系統匣。
    pub fn exit_application(&mut self) {
        self.is_exiting = true;
    }

    /// 視窗要關閉（✕、Alt+F4、程式結束）：存好位置，決定是收到系統匣還是真的關閉。每次都讀當下的設定。
    /// `state` 與 `normal_bounds` 同 `MainWindowPlacement::save`。
    #[must_use]
    pub fn close_requested(
        &mut self,
        host: &mut dyn WindowHost,
        state: WindowState,
        normal_bounds: Option<DipRect>,
    ) -> CloseDecision {
        self.save_placement(host, state, normal_bounds);
        if !self.is_exiting && self.closes_to_tray(host.settings()) {
            CloseDecision::HideToTray
        } else {
            CloseDecision::Close
        }
    }

    /// 視窗真的關掉了：停掉計時器、取消進行中的使用者操作，之後的快照不再處理。
    pub fn closed(&mut self) {
        self.is_closed = true;
        self.detach();
    }

    /// 程式由別處結束（例如 Windows 登出）時，視窗可能沒有經過關閉的流程，在這裡補存位置。
    pub fn shutdown_started(&mut self, host: &mut dyn WindowHost, state: WindowState, normal_bounds: Option<DipRect>) {
        if !self.is_closed {
            self.save_placement(host, state, normal_bounds);
        }
        self.detach();
    }

    fn detach(&mut self) {
        self.is_detached = true;
        self.snackbar = None;
        self.copies.clear();
        self.lifetime.cancel();
        self.after_change();
    }

    /// 記住位置、大小與是否最大化（spec §10.1）。從沒顯示過（例如開機只在系統匣）時不覆蓋舊值。
    fn save_placement(&mut self, host: &mut dyn WindowHost, state: WindowState, normal_bounds: Option<DipRect>) {
        if let Some(placement) = self.placement.save(state, normal_bounds) {
            host.change_settings(&mut |settings| settings.window = placement.clone());
            self.try_save_settings(host);
        }
    }

    fn try_save_settings(&mut self, host: &dyn WindowHost) {
        if let Err(error) = host.save_settings() {
            host.error_log().write("儲存設定失敗", &error);
            self.show_message(texts().message_settings_save_failed);
        }
    }

    // ── 訊息條 ──────────────────────────────────────────────────────

    /// 換掉正在顯示的訊息，停留的時間重新起算（同樣的文字也是）。
    pub fn show_message(&mut self, text: impl Into<String>) {
        let hide_at = self.time.timestamp() + SNACKBAR_DURATION.ticks();
        self.snackbar = Some(Snackbar { text: text.into(), hide_at });
    }

    fn report_unexpected(&mut self, host: &dyn WindowHost, context: &str, error: &CoreError) {
        host.error_log().write(context, error);

        // spec 沒有給文字的訊息用最短的說明。
        self.show_message(texts().common_unexpected_error);
    }

    fn cancel(&self) -> Cancel {
        self.lifetime.clone().into()
    }
}

/// 目前語言的字串表（C# 的 `Loc.Texts`）。
fn texts() -> &'static TextTable {
    localization::of(localization::current())
}
