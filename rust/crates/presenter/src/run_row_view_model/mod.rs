//! 主清單的一列（RunRowViewModel.cs；spec §10.5），以及它的狀態圖示（[`status_icon`]）。

pub mod status_icon;

use std::rc::Rc;

use iigy_core::display::{DisplayFormatter, TriggerLinkKind, web_links};
use iigy_core::engine::{ActionBlock, CancellingInfo, RunActions};
use iigy_core::filtering::RunRow;
use iigy_core::localization::write_text::{self, ConfirmTarget};
use iigy_core::localization::{self, format};
use iigy_core::models::{DisplayState, RepoCategory, RepoInfo, RunCategory, RunInfo, RunState};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::{self, EtaInfo};
use iigy_core::tuning;
use iigy_core::uri::Uri;

use status_icon::StatusIconView;

/// 第二行各段之間的分隔（同 `DisplayFormatter` 的「·」，U+00B7）。
const SEPARATOR: &str = " · ";

/// fork 的分支顯示成 `owner:branch`（spec §10.5）。
const FORK_BRANCH_SEPARATOR: char = ':';

const FULL_NAME_SEPARATOR: char = '/';

/// 細進度條用 0～100，`duration_estimator` 給的是 0～1。
const PERCENT_SCALE: f64 = 100.0;

/// 快照裡以 run id 為鍵、附在每一列的資料。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunRowExtras {
    pub is_watched: bool,
    pub eta: Option<EtaInfo>,
    pub completed_duration: Option<TimeSpan>,
    pub pull_request_numbers: Vec<i32>,
    /// 四個寫入動作能不能用（第二階段 spec §7）；快照沒有這筆時是 `None`。
    pub actions: Option<RunActions>,
    /// 取消中（第二階段 spec §6.3）；不在取消中是 `None`。
    pub cancelling: Option<CancellingInfo>,
    /// 寫入功能的開關；關閉時 run 選單不出現寫入的項目（第二階段 spec §9.1）。
    pub writes_enabled: bool,
    /// 這筆 run 有寫入在送出中（App 端的標記，`MainViewModel`）：四個寫入項目都停用。
    pub sending: bool,
}

/// 寬度不夠時依序隱藏的欄位：觸發者 → 分支 chip → 時間細節（spec §10.10）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowLayout {
    pub show_actor: bool,
    pub show_branch: bool,
    pub show_time_detail: bool,
}

impl RowLayout {
    pub const FULL: Self = Self { show_actor: true, show_branch: true, show_time_detail: true };
}

/// 列上可以點的一個連結。`uri` 是 `None` 時 API 給的網址解析不了：照樣可以點，點了提示不開啟（spec §10.7）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowLink {
    pub uri: Option<Uri>,
}

impl From<Option<Uri>> for RowLink {
    fn from(uri: Option<Uri>) -> Self {
        Self { uri }
    }
}

/// 選單裡一個寫入項目能不能用（第二階段 spec §9.1）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteActionView {
    pub enabled: bool,
    /// 停用的原因（tooltip 與報讀說明，停用時也要顯示）；可以用時是 `None`，不顯示空的 tooltip。
    pub reason: Option<String>,
}

/// 寫入功能開啟、而且快照有這筆的可操作性時才有（第二階段 spec §9.1）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteActionsView {
    pub rerun_failed_jobs: WriteActionView,
    pub rerun_all: WriteActionView,
    pub cancel: WriteActionView,
    /// 只在第二階段 spec §6.4 的條件成立時出現（引擎算好，`RunActions::show_force_cancel`）。
    pub force_cancel: Option<WriteActionView>,
}

/// 一列要畫的全部內容。內容沒變時 [`RunRowViewModel::view`] 給的是同一個 `Rc`。
#[derive(Clone, Debug, PartialEq)]
pub struct RunRowView {
    pub run_id: i64,
    pub repo_id: i64,
    /// 這一列最新的 run_attempt；按下寫入項目時記下，當成 `expected_attempt` 送出（第二階段 spec §5.1、§9.2）。
    pub run_attempt: i32,
    pub run_number: i32,
    pub workflow_name: String,
    /// `label` 是圖示的名稱與 tooltip；取消中時換成「取消中」，圖示不變（第二階段 spec §9.3）。
    pub state: RunState,
    pub icon: StatusIconView,

    pub title: String,
    pub title_tooltip: Option<String>,

    // ── 第二行：repo_name（連結）、workflow_segment、trigger_separator、觸發說明、actor_segment 依序接在一起 ──
    pub repo_name: String,
    /// repo 連結的 tooltip。
    pub repo_full_name: String,
    pub workflow_segment: String,
    pub trigger_separator: &'static str,
    /// PR 編號與 commit 可以點（`trigger_link` 有值），其他只是文字，不產生連結。
    pub trigger_text: String,
    pub trigger_tooltip: Option<String>,
    /// 「 · by alice」；觸發者被寬度斷點隱藏或 actor 缺值時是空字串。
    pub actor_segment: String,
    pub actor_tooltip: Option<String>,
    /// 第二行的全文（tooltip）：repo · workflow #n · 觸發說明 · by 觸發者 · 第 N 次嘗試 · 分支。
    /// 寬度不夠時第二行會截斷，觸發者與分支 chip 也可能被斷點隱藏（spec §10.10），所以一律列出全部，不看目前的斷點。
    pub meta_tooltip: Option<String>,

    /// 「第 N 次嘗試」小標；空字串時不顯示。
    pub attempt_text: String,
    /// 分支 chip 的文字與報讀名稱。
    pub branch_text: String,
    pub show_branch_chip: bool,
    /// 完成時會通知：顯示小鈴鐺。
    pub is_watched: bool,

    pub start_text: String,
    pub start_tooltip: String,
    pub show_start_time: bool,
    pub duration_text: String,
    pub duration_tooltip: Option<String>,
    pub show_progress: bool,
    /// 0～100。
    pub progress_percent: f64,
    /// 超過預估：進度條改用 Warning 色（spec §8.2）。
    pub progress_overrun: bool,

    /// 報讀軟體讀的列名稱：狀態、標題、repo、workflow、觸發、觸發者、時間，已標記時加上「完成時通知我」。
    pub automation_name: String,

    /// 「複製失敗 log」只在結論是失敗類別時出現（spec §10.9）。
    pub can_copy_failed_log: bool,
    /// 「這筆完成時通知我」只在未完成或等待時出現（spec §10.9）。
    pub can_watch: bool,
    pub write_actions: Option<WriteActionsView>,
    /// 取消中（第二階段 spec §6.3）：狀態與時間欄的文字換成「取消中」，圖示與篩選不變（§9.3）。
    pub is_cancelling: bool,
    /// 每秒要重算時間文字的列：進行中（已執行時間、ETA）與排隊中（排隊時間）。
    pub is_ticking: bool,

    /// 複製用的 run 網址（API 給的原字串）。
    pub run_url_text: String,
    pub run_link: RowLink,
    pub repo_actions_link: RowLink,
    pub commit_link: RowLink,
    /// 「開啟 PR」只在有 PR 編號時出現（spec §10.9）。
    pub pull_request_link: Option<RowLink>,
    pub trigger_link: Option<RowLink>,
    /// `None` 時分支 chip 停用。
    pub branch_link: Option<RowLink>,
}

/// 以 run id 為鍵沿用同一個實例，快照更新時只改內容（差異更新）。
/// 文字一律由 `DisplayFormatter` 產生：開始時間每 `RELATIVE_TEXT_REFRESH`、進行中與排隊的時間每 `ELAPSED_REFRESH` 重算（spec §10.8）。
/// 文字用目前的語言；換語言時 `MainViewModel` 呼叫 [`Self::refresh_language`]。
pub struct RunRowViewModel {
    source: RowSource,
    view: Rc<RunRowView>,
}

/// 算出一列需要的全部資料。
struct RowSource {
    formatter: Rc<DisplayFormatter>,
    row: RunRow,
    extras: RunRowExtras,
    layout: RowLayout,
    /// 開始時間的文字只在值改變、計時器或換語言時重算。
    start_text: String,
    start_tooltip: String,
    /// 已執行與排隊時間算到這一刻。
    elapsed_at: DateTimeOffset,
}

impl RunRowViewModel {
    pub fn new(
        row: RunRow,
        extras: RunRowExtras,
        layout: RowLayout,
        formatter: Rc<DisplayFormatter>,
        now_utc: DateTimeOffset,
    ) -> Self {
        let mut source = RowSource {
            formatter,
            row,
            extras,
            layout,
            start_text: String::new(),
            start_tooltip: String::new(),
            elapsed_at: now_utc,
        };
        source.refresh_start_time();
        let view = Rc::new(source.view());
        Self { source, view }
    }

    pub fn view(&self) -> &Rc<RunRowView> {
        &self.view
    }

    pub fn is_ticking(&self) -> bool {
        self.view.is_ticking
    }

    /// 用快照的內容更新這一列；開始時間只在值改變時重算，其餘交給計時器（spec §10.8）。
    pub fn update(&mut self, row: RunRow, extras: RunRowExtras, now_utc: DateTimeOffset) {
        let start = start_of(&self.source.row.run);
        self.source.row = row;
        self.source.extras = extras;
        if start != start_of(&self.source.row.run) {
            self.source.refresh_start_time();
        }
        self.refresh_elapsed(now_utc);
    }

    /// 換語言之後：用最近一次的快照內容重算所有文字（含開始時間），報讀名稱與選單的報讀名稱也一起更新。
    pub fn refresh_language(&mut self, now_utc: DateTimeOffset) {
        self.source.refresh_start_time();
        self.refresh_elapsed(now_utc);
    }

    /// 寬度斷點改變（spec §10.10）。
    pub fn set_layout(&mut self, layout: RowLayout, now_utc: DateTimeOffset) {
        if layout != self.source.layout {
            self.source.layout = layout;
            self.refresh_elapsed(now_utc);
        }
    }

    /// 開始時間的相對文字（剛剛／N 分鐘前／今天 HH:mm…）與 tooltip 的完整本地時間。
    pub fn refresh_start_time(&mut self) {
        self.source.refresh_start_time();
        self.publish();
    }

    /// 耗時、已執行時間與排隊時間重算到 `now_utc`。
    pub fn refresh_elapsed(&mut self, now_utc: DateTimeOffset) {
        self.source.elapsed_at = now_utc;
        self.publish();
    }

    /// 內容沒變時沿用同一個 `Rc`，畫面就不必重畫這一列。
    fn publish(&mut self) {
        let view = self.source.view();
        if *self.view != view {
            self.view = Rc::new(view);
        }
    }
}

impl RunRowView {
    /// 確認對話框上寫明是哪一筆（第二階段 spec §9.2）：repo、workflow、run 編號、第幾次嘗試與分支（同分支 chip，fork 是 owner:branch）。
    /// 按下選單項目的當下呼叫：之後這一列可能已經換成別的內容。
    pub fn confirm_target(&self) -> ConfirmTarget {
        ConfirmTarget {
            repo_full_name: self.repo_full_name.clone(),
            workflow: self.workflow_name.clone(),
            run_number: self.run_number,
            attempt: self.run_attempt,
            branch: (!self.branch_text.is_empty()).then(|| self.branch_text.clone()),
        }
    }
}

impl RowSource {
    fn refresh_start_time(&mut self) {
        let start = start_of(&self.row.run);
        self.start_text = self.formatter.start_time(start);
        self.start_tooltip = self.formatter.full_local(start);
    }

    fn view(&self) -> RunRowView {
        let RunRow { run, repo, .. } = &self.row;
        let language = localization::current();
        let texts = localization::of(language);
        let is_cancelling = self.extras.cancelling.is_some();

        // 顯示狀態的文字用目前的語言：換語言之後、引擎的下一份快照到之前，也不會留著舊的語言。
        // 取消中只換文字（狀態圖示的名稱與 tooltip、列的報讀名稱），顯示狀態不變，圖示與篩選照原本的分類（第二階段 spec §9.3）。
        let mut state = tracking::in_language(&self.row.state, language);
        if is_cancelling {
            state.label = write_text::cancelling(language).into();
        }

        let title = DisplayFormatter::single_line(&run.display_title);
        let title_tooltip = present(&run.display_title).map(|title| title.trim().to_owned());

        // 自己的 repo 只顯示名稱，組織與協作的 repo 顯示 owner/name，避免同名 repo 混淆。
        let own = repo.category == RepoCategory::Own && !repo.name.is_empty();
        let repo_name = if own { &repo.name } else { &repo.full_name };

        let workflow = format!("{} #{}", self.row.workflow_name, run.run_number);
        let workflow = workflow.trim();
        let trigger = self.trigger();
        let actor_text = DisplayFormatter::actor_text(run);
        let attempt_text = if run.run_attempt > 1 {
            format(texts.row_attempt, &[&run.run_attempt.to_string()])
        } else {
            String::new()
        };
        let branch_text = branch_text(run, repo);
        let time = self.time_text();

        // 第二行各段（含被斷點隱藏的觸發者與分支）用「 · 」接起來；文字和畫面上的一樣（repo 名稱同畫面的寫法）。
        let meta = join(SEPARATOR, &[repo_name, workflow, &trigger.text, &actor_text, &attempt_text, &branch_text]);

        // 已標記時報讀軟體要知道：列上的小鈴鐺只是圖，沒有自己的報讀名稱，選單項目也不提供勾選狀態。
        let watched = if self.extras.is_watched { texts.row_watched } else { "" };
        let automation_name = join(
            texts.common_speech_separator,
            &[
                &state.label,
                &title,
                &repo.full_name,
                workflow,
                &trigger.text,
                &actor_text,
                &attempt_text,
                &branch_text,
                &self.start_text,
                &time.text,
                watched,
            ],
        );

        RunRowView {
            run_id: run.id,
            repo_id: repo.id,
            run_attempt: run.run_attempt,
            run_number: run.run_number,
            workflow_name: self.row.workflow_name.clone(),
            icon: StatusIconView::of(&state),
            title,
            title_tooltip,
            repo_name: repo_name.clone(),
            repo_full_name: repo.full_name.clone(),
            workflow_segment: format!("{SEPARATOR}{workflow}"),
            trigger_separator: if trigger.text.is_empty() { "" } else { SEPARATOR },
            trigger_text: trigger.text,
            trigger_tooltip: trigger.tooltip,
            actor_segment: if self.layout.show_actor && !actor_text.is_empty() {
                format!("{SEPARATOR}{actor_text}")
            } else {
                String::new()
            },
            actor_tooltip: actor_tooltip(run, &actor_text),
            // 每一段都是空的時候不給 tooltip，不會出現空白的提示框。
            meta_tooltip: (!meta.is_empty()).then_some(meta),
            attempt_text,
            show_branch_chip: self.layout.show_branch && !branch_text.is_empty(),
            branch_text,
            is_watched: self.extras.is_watched,
            start_text: self.start_text.clone(),
            start_tooltip: self.start_tooltip.clone(),
            show_start_time: self.layout.show_time_detail,
            // run_started_at 缺值時耗時從 created_at 起算，在 tooltip 註明（spec §8.1）。
            duration_tooltip: (time.measured && run.run_started_at.is_none() && !time.text.is_empty())
                .then(|| texts.row_started_from_created.to_owned()),
            duration_text: time.text,
            show_progress: self.layout.show_time_detail && time.progress.is_some(),
            progress_percent: time.progress.unwrap_or_default() * PERCENT_SCALE,
            progress_overrun: time.overrun,
            automation_name,
            can_copy_failed_log: state.category == RunCategory::Failure,
            can_watch: matches!(state.category, RunCategory::Pending | RunCategory::Waiting),
            write_actions: self.write_actions(),
            is_cancelling,
            is_ticking: matches!(state.display, DisplayState::InProgress | DisplayState::Queued),
            state,
            run_url_text: run.html_url.clone(),
            run_link: Uri::parse(&run.html_url).into(),
            repo_actions_link: web_links::repo_actions(repo).into(),
            commit_link: web_links::commit(repo, &run.head_sha).into(),
            pull_request_link: self.primary_pull_request().map(|number| web_links::pull_request(repo, number).into()),
            trigger_link: trigger.link,
            branch_link: branch_link(run, repo),
        }
    }

    fn primary_pull_request(&self) -> Option<i32> {
        self.extras.pull_request_numbers.first().copied()
    }

    fn trigger(&self) -> Trigger {
        let RunRow { run, repo, .. } = &self.row;
        let numbers = &self.extras.pull_request_numbers;
        let trigger = DisplayFormatter::trigger(run, self.primary_pull_request());
        let (link, tooltip) = match (trigger.link_kind, trigger.pull_request_number) {
            (TriggerLinkKind::PullRequest, Some(number)) => {
                // 有多個 PR 時 tooltip 列出全部（spec §10.6 第 2 點）。
                let all = (numbers.len() > 1).then(|| {
                    let texts = localization::of(localization::current());
                    let numbers: Vec<String> = numbers.iter().map(|number| format!("#{number}")).collect();
                    format(texts.row_pull_requests, &[&numbers.join(texts.common_list_separator)])
                });
                (Some(web_links::pull_request(repo, number).into()), all)
            }
            // push 的 commit 顯示完整 sha。
            (TriggerLinkKind::Commit, _) => {
                (Some(web_links::commit(repo, &run.head_sha).into()), Some(run.head_sha.clone()))
            }
            _ => (None, None),
        };
        Trigger { text: trigger.text, link, tooltip }
    }

    /// 耗時；進行中改成已執行時間、ETA 與細進度條；排隊中顯示排隊時間（spec §8）。
    /// 取消中（第二階段 spec §9.3）：進行中的預估剩餘（含細進度條）換成「取消中」、已執行時間照常；排隊中與等待中的時間文字換成「取消中」。
    fn time_text(&self) -> TimeText {
        let language = localization::current();
        let show_detail = self.layout.show_time_detail;
        let is_cancelling = self.extras.cancelling.is_some();
        match self.row.state.display {
            DisplayState::InProgress => {
                let eta = self.eta_now();
                let elapsed = DisplayFormatter::duration(eta.elapsed);
                if is_cancelling {
                    let text = if show_detail {
                        let elapsed = format(localization::of(language).duration_elapsed, &[&elapsed]);
                        format!("{elapsed}{SEPARATOR}{}", write_text::cancelling(language))
                    } else {
                        elapsed
                    };
                    return TimeText::measured(text);
                }
                TimeText {
                    progress: eta.progress,
                    overrun: eta.overrun.is_some_and(|overrun| overrun > TimeSpan::ZERO),
                    ..TimeText::measured(if show_detail { DisplayFormatter::running(&eta) } else { elapsed })
                }
            }
            // 取消中一定是未完成（引擎看到已完成就清掉）：排隊中、等待中，以及不認得的未完成狀態。
            _ if is_cancelling => {
                TimeText { measured: false, ..TimeText::measured(write_text::cancelling(language).to_owned()) }
            }
            // 排隊中不預估，只顯示排隊時間（spec §8.2）：從 run_started_at 算，缺值時退回 created_at（`tracking::queued_duration`）。
            DisplayState::Queued => {
                let waited = tracking::queued_duration(&self.row.run, self.elapsed_at);
                TimeText::measured(DisplayFormatter::queued(waited))
            }
            _ => TimeText::measured(self.extras.completed_duration.map(DisplayFormatter::duration).unwrap_or_default()),
        }
    }

    /// 用快照裡的中位數重算這一刻的已執行時間與 ETA：把中位數當成 `ETA_MIN_SAMPLES` 筆相同的樣本交給 `tracking::estimate`，
    /// 中位數不變，判斷（剩餘、超過、進度）就和引擎用的是同一套規則。沒有中位數時只有已執行時間。
    fn eta_now(&self) -> EtaInfo {
        let published = self.extras.eta.as_ref();
        let samples = match published.and_then(|eta| eta.median) {
            Some(median) => vec![median; tuning::ETA_MIN_SAMPLES],
            None => Vec::new(),
        };
        tracking::estimate(&self.row.run, &samples, self.elapsed_at).unwrap_or(EtaInfo {
            elapsed: published.map_or(TimeSpan::ZERO, |eta| eta.elapsed),
            median: None,
            remaining: None,
            overrun: None,
            progress: None,
        })
    }

    fn write_actions(&self) -> Option<WriteActionsView> {
        let actions = self.extras.actions.as_ref().filter(|_| self.extras.writes_enabled)?;
        let view = |published: ActionBlock| {
            // 送出中的標記優先（四個項目都停用，原因「送出中」，第二階段 spec §9.4），其次是快照的可操作性。
            let block = if self.extras.sending { ActionBlock::InFlight } else { published };
            let enabled = block == ActionBlock::None;
            WriteActionView {
                enabled,
                reason: (!enabled).then(|| write_text::block(block, localization::current()).into_owned()),
            }
        };
        Some(WriteActionsView {
            rerun_failed_jobs: view(actions.rerun_failed_jobs),
            rerun_all: view(actions.rerun_all),
            cancel: view(actions.cancel),
            force_cancel: actions.show_force_cancel.then(|| view(actions.force_cancel)),
        })
    }
}

struct Trigger {
    text: String,
    link: Option<RowLink>,
    tooltip: Option<String>,
}

struct TimeText {
    text: String,
    /// 時間文字是從開始時間量出來的（run_started_at 缺值時 tooltip 才要註明）；換成「取消中」的不是。
    measured: bool,
    progress: Option<f64>,
    overrun: bool,
}

impl TimeText {
    fn measured(text: String) -> Self {
        Self { text, measured: true, progress: None, overrun: false }
    }
}

/// triggering_actor 不同時 tooltip 加「重跑者」（spec §10.5）；actor 缺值時整段留白。
fn actor_tooltip(run: &RunInfo, actor_text: &str) -> Option<String> {
    let rerun_by = run.triggering_actor_login.as_deref().and_then(present)?;
    (!actor_text.is_empty() && run.actor_login.as_deref() != Some(rerun_by))
        .then(|| format(localization::of(localization::current()).row_rerun_by, &[rerun_by]))
}

/// 分支 chip：來源 repo 和本 repo 不同（fork）時顯示 `owner:branch`；head_branch 缺值時不顯示（spec §10.5）。
fn branch_text(run: &RunInfo, repo: &RepoInfo) -> String {
    let Some(branch) = run.head_branch.as_deref().filter(|branch| !branch.is_empty()) else {
        return String::new();
    };
    match run.head_repo_full_name.as_deref().and_then(owner_of) {
        Some(owner) if run.head_repo_id != repo.id => format!("{owner}{FORK_BRANCH_SEPARATOR}{branch}"),
        _ => branch.to_owned(),
    }
}

/// 不知道來源 repo 的網址時（fork 被刪掉）沒有連結；有網址但解析不了時照樣可以點（見 [`RowLink`]）。
fn branch_link(run: &RunInfo, repo: &RepoInfo) -> Option<RowLink> {
    let base_known = run.head_repo_html_url.as_deref().and_then(present).is_some() || run.head_repo_id == repo.id;
    (base_known && run.head_branch.as_deref().is_some_and(|branch| !branch.is_empty()))
        .then(|| web_links::branch(run, repo).into())
}

fn owner_of(full_name: &str) -> Option<&str> {
    present(full_name)?.split_once(FULL_NAME_SEPARATOR).map(|(owner, _)| owner).filter(|owner| !owner.is_empty())
}

/// 不是空的、也不是只有空白。
fn present(text: &str) -> Option<&str> {
    (!text.trim().is_empty()).then_some(text)
}

/// 把有內容的各段接起來。
fn join(separator: &str, parts: &[&str]) -> String {
    let parts: Vec<&str> = parts.iter().copied().filter(|part| present(part).is_some()).collect();
    parts.join(separator)
}

fn start_of(run: &RunInfo) -> DateTimeOffset {
    run.run_started_at.unwrap_or(run.created_at)
}
