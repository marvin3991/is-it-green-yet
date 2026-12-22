//! 合併與鎖定暫存（Notifications/NotificationQueue.cs；spec §9.4、§9.5）。

use std::collections::HashSet;
use std::sync::Arc;

use parking_lot::Mutex;

use super::{PlannedNotification, ToastContent, ToastLine, ToastTone, UpdateNotice};
use crate::localization::{self, AppLanguage};
use crate::models::{RunCategory, RunInfo, RunState};
use crate::time::{TimeProvider, TimeSpan};
use crate::tracking::label;
use crate::tuning;
use crate::uri::Uri;

const SEPARATOR: &str = " · ";

const LINE_BREAKS: [char; 2] = ['\r', '\n'];

/// `NOTIFICATION_MERGE_WINDOW` 內的通知併成一則；提示還開著時新的內容併入；鎖定期間暫存，解鎖後一則「鎖定期間的變化」。
/// 合併視窗只用單調時鐘計時（spec §3.1），系統時間被調整也不影響。
/// 文字在送出（[`Self::try_flush_in`]）時才依語言組出來：合併視窗中途切換語言，送出的也是新的語言。
/// 新版本提示（[`UpdateNotice`]）不是 run，另外存放，但走同一個合併視窗、鎖定暫存與提示視窗；只有它時不算鎖定期間的變化。
pub struct NotificationQueue {
    time: Arc<dyn TimeProvider>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// 還沒顯示的通知（合併視窗中，或鎖定期間暫存）。
    pending: Vec<PlannedNotification>,
    /// 目前開著的提示裡的通知；App 呼叫 `dismissed` 後清空。
    shown: Vec<PlannedNotification>,
    /// 還沒顯示的新版本提示。
    pending_notice: Option<UpdateNotice>,
    /// 目前開著的提示裡的新版本；和 `shown` 一起併入新內容、一起清空。
    shown_notice: Option<UpdateNotice>,
    /// 剛送出、呼叫端還沒拿走的新版本（[`NotificationQueue::take_flushed_notice`]）。
    flushed_notice: Option<UpdateNotice>,
    /// `pending` 或 `pending_notice` 第一筆加入時的單調時間戳，合併視窗從這裡起算。
    pending_since: i64,
    locked: bool,
    /// 解鎖時還有暫存，下一次送出的是「鎖定期間的變化」。
    flush_as_locked: bool,
}

impl State {
    fn nothing_pending(&self) -> bool {
        self.pending.is_empty() && self.pending_notice.is_none()
    }
}

impl NotificationQueue {
    pub fn new(time: Arc<dyn TimeProvider>) -> Self {
        Self { time, state: Mutex::default() }
    }

    pub fn locked(&self) -> bool {
        self.state.lock().locked
    }

    pub fn set_locked(&self, locked: bool) {
        let mut state = self.state.lock();
        if state.locked == locked {
            return;
        }

        state.locked = locked;
        if !locked {
            // 沒有暫存就不顯示（spec §9.5）；只有新版本提示時不是鎖定期間的變化，不看它。
            state.flush_as_locked = !state.pending.is_empty();
        }
    }

    pub fn add(&self, items: &[PlannedNotification]) {
        let mut state = self.state.lock();
        if !items.is_empty() {
            self.start_merge_window_if_empty(&mut state);
            state.pending.extend_from_slice(items);
        }
    }

    /// 排入新版本提示；已經有排隊中的就換成這一個，一次只通知最新的。
    pub fn add_notice(&self, notice: UpdateNotice) {
        let mut state = self.state.lock();
        self.start_merge_window_if_empty(&mut state);
        state.pending_notice = Some(notice);
    }

    /// 使用者關閉檢查新版本：排隊中的不再顯示，開著的提示之後併入新內容時也不再帶新版本行。
    pub fn drop_notice(&self) {
        let mut state = self.state.lock();
        state.pending_notice = None;
        state.shown_notice = None;
        state.flushed_notice = None;
    }

    /// 上一次 [`Self::try_flush_in`] 真的送出的新版本，只回傳一次；沒有時是 `None`。
    /// 新版本要到這時才算通知過：鎖定中程式結束時，暫存的通知會消失。
    pub fn take_flushed_notice(&self) -> Option<UpdateNotice> {
        self.state.lock().flushed_notice.take()
    }

    /// 合併視窗已過、而且沒有鎖定時，回傳要顯示（或更新）的內容；否則 `None`。文字用共用的目前語言（[`localization::current`]）。
    pub fn try_flush(&self, failure_duration: TimeSpan, success_duration: TimeSpan) -> Option<ToastContent> {
        self.try_flush_in(failure_duration, success_duration, localization::current())
    }

    /// 合併視窗已過、而且沒有鎖定時，回傳要顯示（或更新）的內容；否則 `None`。
    pub fn try_flush_in(
        &self,
        failure_duration: TimeSpan,
        success_duration: TimeSpan,
        language: AppLanguage,
    ) -> Option<ToastContent> {
        let mut state = self.state.lock();
        if state.locked
            || state.nothing_pending()
            || self.time.elapsed_since(state.pending_since) < tuning::NOTIFICATION_MERGE_WINDOW
        {
            return None;
        }

        let as_locked = std::mem::take(&mut state.flush_as_locked);
        if as_locked {
            state.shown_notice = None;
        }

        // 鎖定期間的變化另起一則；否則併入還開著的提示。
        let mut items = if as_locked { Vec::new() } else { state.shown.clone() };
        let mut keys: HashSet<_> = items.iter().map(key).collect();
        let mut added = false;
        for item in std::mem::take(&mut state.pending) {
            if keys.insert(key(&item)) {
                items.push(item);
                added = true;
            }
        }

        if !added && state.pending_notice.is_none() {
            // 只是重複加入已顯示的內容，不必更新提示。
            return None;
        }

        state.shown.clone_from(&items);
        if let Some(notice) = state.pending_notice.take() {
            state.shown_notice = Some(notice.clone());
            state.flushed_notice = Some(notice);
        }

        let composer = Composer { locked_summary: as_locked, failure_duration, success_duration, language };
        Some(composer.compose(&items, state.shown_notice.as_ref()))
    }

    /// App 關掉提示時呼叫；之後的通知另起一則，不再併入。
    pub fn dismissed(&self) {
        let mut state = self.state.lock();
        state.shown.clear();
        state.shown_notice = None;
    }

    fn start_merge_window_if_empty(&self, state: &mut State) {
        if state.nothing_pending() {
            state.pending_since = self.time.timestamp();
        }
    }
}

/// 組出一則提示所需、每一段都相同的值。
struct Composer {
    locked_summary: bool,
    failure_duration: TimeSpan,
    success_duration: TimeSpan,
    language: AppLanguage,
}

impl Composer {
    /// 只有 run 時就是 [`Self::build`]。有新版本時：只有它是單筆版面，點空白處開 release；
    /// 也有 run 時照 run 的版面，最後加一行新版本（放最後：行數超過上限時，被省略的是 run 不是它）。
    /// 新版本只通知一次，一律用失敗的停留秒數，免得一下子就錯過。
    fn compose(&self, items: &[PlannedNotification], notice: Option<&UpdateNotice>) -> ToastContent {
        let Some(notice) = notice else {
            return self.build(items);
        };

        let text = localization::of(self.language);
        let line = |text| ToastLine { text, url: Some(notice.url.clone()), tone: ToastTone::Neutral };
        if items.is_empty() {
            return ToastContent {
                title: localization::format(text.toast_update_available, &[&notice.version]),
                lines: vec![line(text.toast_update_open.to_owned())],
                more_text: None,
                tone: ToastTone::Neutral,
                duration: self.failure_duration,
                open_url: Some(notice.url.clone()),
            };
        }

        let mut toast = self.build(items);
        toast.lines.push(line(localization::format(text.toast_update_line, &[&notice.version])));
        toast.duration = self.failure_duration;
        toast
    }

    fn build(&self, items: &[PlannedNotification]) -> ToastContent {
        let text = localization::of(self.language);
        let tone = overall_tone(items);
        // 灰色結論的停留同成功（spec §9.4）。
        let duration = if tone == ToastTone::Failure { self.failure_duration } else { self.success_duration };

        if let [only] = items
            && !self.locked_summary
        {
            let url = run_url(&only.run);
            return ToastContent {
                title: self.heading(only),
                lines: vec![ToastLine { text: body_text(&only.run), url: url.clone(), tone: tone_of(&only.state) }],
                more_text: None,
                tone,
                duration,
                // 網址不合法時退回彙總的行為：點空白處開主視窗。
                open_url: url,
            };
        }

        let counts = self.counts(items);
        // 不是鎖定期間的彙總一定至少 2 筆（1 筆時是上面的單筆提示），英文固定用複數。
        let title = if self.locked_summary {
            localization::format(text.toast_locked, &[&counts])
        } else {
            localization::format(text.toast_summary, &[&items.len().to_string(), &counts])
        };
        let lines: Vec<ToastLine> = items
            .iter()
            .take(tuning::SUMMARY_TOAST_MAX_LINES)
            .map(|item| ToastLine { text: self.heading(item), url: run_url(&item.run), tone: tone_of(&item.state) })
            .collect();
        let hidden = items.len() - lines.len();
        let more_text = (hidden > 0).then(|| localization::format(text.toast_more, &[&hidden.to_string()]));
        ToastContent { title, lines, more_text, tone, duration, open_url: None }
    }

    /// 單筆提示的標題，也是彙總每一行的文字：`失敗：repo · workflow #123`（`Failed: repo · workflow #123`）。
    fn heading(&self, item: &PlannedNotification) -> String {
        let workflow = workflow_text(&item.run);
        let number = format!("#{}", item.run.run_number);
        let workflow_part = if workflow.is_empty() { number } else { format!("{workflow} {number}") };
        let label = label(item.state.display, item.state.raw_value.as_deref(), self.language);
        localization::format(
            localization::of(self.language).toast_heading,
            &[&single_line(&label), &single_line(&item.repo_full_name), &workflow_part],
        )
    }

    fn counts(&self, items: &[PlannedNotification]) -> String {
        let text = localization::of(self.language);
        let count_of = |category| items.iter().filter(|item| item.state.category == category).count();
        let failures = count_of(RunCategory::Failure);
        let successes = count_of(RunCategory::Success);
        let others = items.len() - failures - successes;

        // 數量為 0 的部分省略。
        let parts: Vec<String> = [
            (failures, text.toast_count_failed),
            (successes, text.toast_count_succeeded),
            (others, text.toast_count_others),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, template)| localization::format(template, &[&count.to_string()]))
        .collect();
        parts.join(text.common_list_separator)
    }
}

/// 單筆提示的內文 `display_title · 分支 · by actor`；缺值的部分連同分隔符號省略。
fn body_text(run: &RunInfo) -> String {
    let actor = single_line(run.actor_login.as_deref().unwrap_or_default());
    let parts = [
        single_line(&run.display_title),
        single_line(run.head_branch.as_deref().unwrap_or_default()),
        if actor.is_empty() { actor } else { format!("by {actor}") },
    ];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(SEPARATOR)
}

/// name 是 `None` 時用 path 的檔名（spec §10.5）；E3 的名稱由引擎先填進 `RunInfo`。
fn workflow_text(run: &RunInfo) -> String {
    let name = single_line(run.workflow_name.as_deref().unwrap_or_default());
    if name.is_empty() { single_line(file_name(&run.path)) } else { name }
}

/// `Path.GetFileName`（Windows 的規則），引擎補 workflow 名稱時也用：最後一個 `/`、`\` 之後的部分；`C:名稱` 也去掉磁碟機代號。
pub(crate) fn file_name(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    match name.as_bytes() {
        [drive, b':', ..] if name.len() == path.len() && drive.is_ascii_alphabetic() => &name[2..],
        _ => name,
    }
}

/// 含失敗就是失敗；否則有成功就是成功；只有灰色才是 `Neutral`。
fn overall_tone(items: &[PlannedNotification]) -> ToastTone {
    let has = |tone| items.iter().any(|item| tone_of(&item.state) == tone);
    if has(ToastTone::Failure) {
        ToastTone::Failure
    } else if has(ToastTone::Success) {
        ToastTone::Success
    } else {
        ToastTone::Neutral
    }
}

fn tone_of(state: &RunState) -> ToastTone {
    match state.category {
        RunCategory::Failure => ToastTone::Failure,
        RunCategory::Success => ToastTone::Success,
        _ => ToastTone::Neutral,
    }
}

/// run 的 html_url 不是合法網址時是 `None`，不會被開啟。App 開啟前另外檢查 https＋github.com（spec §10.7）。
fn run_url(run: &RunInfo) -> Option<Uri> {
    Uri::parse(&run.html_url)
}

fn key(item: &PlannedNotification) -> (i64, i32, Option<String>) {
    (item.run.id, item.run.run_attempt, item.run.conclusion.clone())
}

/// 換行換成空白、去掉頭尾空白，讓提示每一行保持單行；連續換行只留一個空白。
fn single_line(text: &str) -> String {
    text.split(LINE_BREAKS).map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" ")
}
