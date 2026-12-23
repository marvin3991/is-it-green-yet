//! 組不可變的快照（MonitorEngine.Snapshot.cs；spec §7.3、§7.4、§10.2、§10.10）。

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::MonitorEngine;
use super::post_action::cancelling_runs;
use super::repos::run_detail_candidates;
use super::targets::workflow_display_name;
use crate::auth::{AuthStatus, TokenSource};
use crate::discovery::SkipReason;
use crate::display::pr_number_resolver;
use crate::engine::action_rules::{self, ActionContext};
use crate::engine::state::{Notice, NoticeKind, RepoData, StepState};
use crate::engine::{
    ActionBlock, BannerInfo, BannerKind, LoadingProgress, MonitorSnapshot, PollTarget, RepoStatusRow, RunActions,
    TargetKind, engine_text,
};
use crate::filtering::RunRow;
use crate::filtering::ordinal_ignore_case::to_upper;
use crate::localization::AppLanguage;
use crate::models::{ConnectionIssue, OverallState, RunCategory, RunInfo};
use crate::time::DateTimeOffset;
use crate::tracking::{
    KeyEvaluation, StatusSummary, aggregate, category_of, completed_duration, estimate, evaluate, map_run_in,
};
use crate::{Result, tuning};

/// 一份組好的快照，與只給寫入的再檢查用的 run 狀態查表（`Lookups::run_states`）：鍵和 run_attempt 同快照的 `actions`，
/// 但用不算送出中、沒有共通條件的 context 組出，四個動作的 run 狀態類原因不會被共通代碼蓋掉（第二階段 spec §5.3 第 3.1 點）。
pub(super) struct BuiltSnapshot {
    pub snapshot: MonitorSnapshot,
    pub run_states: HashMap<i64, RunActions>,
}

impl MonitorEngine {
    pub(super) fn build_snapshot(&self, st: &mut StepState) -> Result<BuiltSnapshot> {
        let now = self.time.utc_now();
        let language = self.language();
        let mut rows = Vec::new();
        let mut keys = Vec::new();
        let mut stale = HashSet::new();
        let mut eta = HashMap::new();
        let mut durations = HashMap::new();
        let mut pull_request_numbers = HashMap::new();
        let mut actions = HashMap::new();
        let mut run_states = HashMap::new();
        let mut loading = LoadingProgress::default();

        let mut repos: Vec<_> = st.repos.values().cloned().collect();
        repos.sort_by_key(|repo| repo.id);
        for repo in &repos {
            // 被靜音、被略過或已移出的 repo，它的 run 不顯示也不計數（spec §10.10）。
            if !st.is_monitored(repo.id) {
                continue;
            }

            loading.total += 1;
            if st.first_fetched.contains(&repo.id) {
                loading.completed += 1;
            }

            if self.is_stale(st, repo.id) {
                stale.insert(repo.id);
            }

            let data = self.data(st, repo)?;
            let repo_keys = evaluate(&data.tracking, now);

            // 主清單：第 1 頁的 run、各鍵的 latest 與 lastDecisive 組、被標記的、還在 E6 追蹤中的（四者聯集）。
            // 「E6 追蹤中」看的是 E6 的對象（本地未完成或等待、不在第 1 頁，同 ensure_run_details），不看排程：
            // 暫停自動更新時 E6 不排，清單內容仍不變（spec §6.2 暫停只停止週期性輪詢）。
            let page = st.latest_page_of(repo.id);
            let mut shown: HashSet<i64> = page.iter().copied().collect();
            let mut tracked_failure_groups: HashSet<i64> = HashSet::new();
            for key in &repo_keys {
                shown.insert(key.latest.id);
                shown.extend(&key.last_decisive_group_run_ids);
                if key.failing {
                    tracked_failure_groups.extend(&key.last_decisive_group_run_ids);
                }
            }

            shown.extend(&st.watched);
            shown.extend(run_detail_candidates(&data, &page));
            keys.extend(repo_keys);

            // 寫入的共通條件只看 repo 與全域狀態（第二階段 spec §7.2），每個 repo 算一次。
            let global_block = self.global_block(repo.id);
            for run in data.runs().iter().filter(|run| shown.contains(&run.id)) {
                rows.push(RunRow {
                    run: Arc::clone(run),
                    repo: Arc::clone(repo),
                    state: map_run_in(run, language),
                    workflow_name: workflow_display_name(run, data.workflows()),
                    is_tracked_failure: tracked_failure_groups.contains(&run.id) && decided_failure(run, &data),
                });

                let workflow = data.workflows().iter().find(|candidate| candidate.id == run.workflow_id);
                let context = self.action_context_for(st, run.id, global_block);
                actions.insert(run.id, action_rules::evaluate(run, workflow, now, &context));
                let own_state = ActionContext { global_block: ActionBlock::None, in_flight: false, ..context };
                run_states.insert(run.id, action_rules::evaluate(run, workflow, now, &own_state));

                if let Some(estimate) = estimate(run, &self.samples(st, repo.id, run.workflow_id)?, now) {
                    eta.insert(run.id, estimate);
                }

                if let Some(duration) = completed_duration(run) {
                    durations.insert(run.id, duration);
                }

                // PR 追蹤停用時是 None。
                let open_pull_requests = data.tracking.open_pull_requests.as_deref();
                let numbers = pr_number_resolver::resolve(run, open_pull_requests, &run.pull_request_numbers);
                if !numbers.is_empty() {
                    pull_request_numbers.insert(run.id, numbers);
                }
            }
        }

        // 排序：開始時間（缺值用 created_at）由新到舊，同時間再依 run id 由大到小（spec §10.10）。
        rows.sort_by_key(|row: &RunRow| Reverse((row.run.run_started_at.unwrap_or(row.run.created_at), row.run.id)));

        let issues = self.issues();
        let stale_repos = stale.len() as i32;
        let snapshot = MonitorSnapshot {
            rows: Arc::new(rows),
            summary: self.summarize(st, &keys, &stale, issues),
            last_updated_utc: st.last_success_utc,
            rate_limit: st.rate_limit.clone(),
            repos: Arc::new(self.repo_rows(st)),
            banner: self.select_banner(st),
            loading,
            auth: self.auth.status(),
            token_source: self.auth.source(),
            tray_issue_line: self.tray_issue_line(issues, stale_repos),
            offline: self.offline.is_offline(),
            refresh_mode: st.refresh_mode,
            watched_run_ids: Arc::new(st.watched.clone()),
            eta: Arc::new(eta),
            completed_durations: Arc::new(durations),
            pull_request_numbers: Arc::new(pull_request_numbers),
            repo_list_fetched: st.repo_list_fetched,
            actions: Arc::new(actions),
            cancelling: Arc::new(cancelling_runs(st)),
            writes_enabled: self.settings().allow_write_actions,
            sequence: 0,
        };
        Ok(BuiltSnapshot { snapshot, run_states })
    }

    /// 沿用 `last` 的內容（run、計數、repo 清單與它抓完了沒有、每一列的可操作性與取消中），只換上目前的橫幅、角標、認證、離線、
    /// 自動更新模式與寫入功能的開關：這些只看記憶體，不讀 DB（改名重建失敗或重建後仍損毀、還在等重試時用）。
    /// 「抓完了沒有」不能換成記憶體裡的值：清單已經抓回來、沿用的 repo 清單還是空的時，畫面會當成抓回 0 筆，說沒有資料。
    pub(super) fn carry_over(&self, st: &StepState, last: &MonitorSnapshot) -> MonitorSnapshot {
        let issues = self.issues();
        MonitorSnapshot {
            summary: StatusSummary { issues, ..last.summary.clone() },
            banner: self.select_banner(st),
            auth: self.auth.status(),
            token_source: self.auth.source(),
            tray_issue_line: self.tray_issue_line(issues, last.summary.stale_repo_count as i32),
            offline: self.offline.is_offline(),
            refresh_mode: st.refresh_mode,
            writes_enabled: self.settings().allow_write_actions,
            ..last.clone()
        }
    }

    /// 只用記憶體組的快照（不讀 DB）：改名重建失敗或重建後仍損毀、還在等重試，又還沒有上一份快照可以沿用時用。
    /// run、ETA、耗時、PR 編號、可操作性與取消中留空；repo 清單、計數、橫幅、角標、認證、離線、自動更新模式與寫入功能的開關照常（spec §15）。
    pub(super) fn memory_snapshot(&self, st: &StepState) -> MonitorSnapshot {
        let monitored: Vec<i64> = st.repos.keys().copied().filter(|repo_id| st.is_monitored(*repo_id)).collect();
        let stale: HashSet<i64> = monitored.iter().copied().filter(|repo_id| self.is_stale(st, *repo_id)).collect();
        let fetched = monitored.iter().filter(|repo_id| st.first_fetched.contains(repo_id)).count();
        let issues = self.issues();
        MonitorSnapshot {
            rows: Arc::default(),
            summary: aggregate(&[], &stale, issues),
            last_updated_utc: st.last_success_utc,
            rate_limit: st.rate_limit.clone(),
            repos: Arc::new(self.repo_rows(st)),
            banner: self.select_banner(st),
            loading: LoadingProgress { completed: fetched as i32, total: monitored.len() as i32 },
            auth: self.auth.status(),
            token_source: self.auth.source(),
            tray_issue_line: self.tray_issue_line(issues, stale.len() as i32),
            offline: self.offline.is_offline(),
            refresh_mode: st.refresh_mode,
            watched_run_ids: Arc::new(st.watched.clone()),
            eta: Arc::default(),
            completed_durations: Arc::default(),
            pull_request_numbers: Arc::default(),
            repo_list_fetched: st.repo_list_fetched,
            actions: Arc::default(),
            cancelling: Arc::default(),
            writes_enabled: self.settings().allow_write_actions,
            sequence: 0,
        }
    }

    /// 彙總（spec §7.3）。從空的資料庫開始、第一次載入還沒完成時（`first_load_pending`），
    /// 看得到的全部成功不代表全部成功，總狀態是無資料（spec §6.6）。失敗與進行中照常：看得到的就是真的。
    fn summarize(
        &self,
        st: &mut StepState,
        keys: &[KeyEvaluation],
        stale: &HashSet<i64>,
        issues: ConnectionIssue,
    ) -> StatusSummary {
        if st.first_load_pending && self.first_load_done(st) {
            st.first_load_pending = false;
        }

        let summary = aggregate(keys, stale, issues);
        if summary.state == OverallState::Success && st.first_load_pending {
            StatusSummary { state: OverallState::NoData, ..summary }
        } else {
            summary
        }
    }

    /// 第一次載入完成：清單抓完一輪、每個監看中的 repo 都查過一次，也沒有第一次都還沒送過的 repo 目標
    /// （補抓與 stale 首次檢查排在 E4 後面，失敗可能只有它們看得到）。
    /// 等錯誤重試的 repo 不等：有問題標示，否則權限不足的 repo 會讓總狀態一直是無資料。
    /// 一直查不到的最多等 `STALE_DATA_THRESHOLD`，從開始監看這個 repo 起算。清單一直抓不完就一直不算完成：清單確實不完整。
    fn first_load_done(&self, st: &StepState) -> bool {
        st.repo_list_fetched
            && !st.repos.keys().any(|&repo_id| {
                st.is_monitored(repo_id)
                    && !st.first_fetched.contains(&repo_id)
                    && !st.is_held_kind(repo_id, TargetKind::Workflows)
                    && !st.is_held_kind(repo_id, TargetKind::Runs)
                    && self.time.elapsed_since(self.monitoring_since(st, repo_id)) <= tuning::STALE_DATA_THRESHOLD
            })
            && !st.scheduler.scheduled().iter().any(|target| {
                target.repo_id.is_some()
                    && !st.last_sent.contains_key(target)
                    && !self.is_later_workflows_refresh(st, target)
            })
    }

    /// stale 首次檢查已經查過 E3（同一個網址，`workflows_checked_at` 有值）的 repo，排在之後的 workflow 清單是下一次定期重查（`ensure_repo_targets`），
    /// 不是第一次都還沒送過：等它只是多灰一個 `WORKFLOWS_REFRESH`。有新的 push 等原因馬上要送的不算：新的 workflow 的失敗可能只有接著的補抓看得到。
    /// 鎖定會把馬上要送的目標往後延最多 `LOCKED_MIN_INTERVAL`（`apply_locked_floor`），所以離到期不超過這個時間的也不算；定期重查快到期時多等的也不超過這個時間。
    /// 這個 repo 有目標沒有拿到答案（`unanswered`）時也不算：送過但回 5xx 或連線失敗的補抓，失敗可能只有它看得到，也沒有問題標示。最多等到這個定期重查送出。
    /// 只看 workflow 清單：其他目標第一次也可能排在未來（額度低時的 E6），到期時間在未來不代表送過。
    fn is_later_workflows_refresh(&self, st: &StepState, target: &PollTarget) -> bool {
        let Some(repo_id) = target.repo_id else { return false };
        target.kind == TargetKind::Workflows
            && st.states.get(&repo_id).is_some_and(|state| state.workflows_checked_at.is_some())
            && st.scheduler.time_until_due(target).is_some_and(|due| due > tuning::LOCKED_MIN_INTERVAL)
            && !st.unanswered.iter().any(|other| other.repo_id == Some(repo_id))
    }

    /// repo 管理頁：所有看得到的 repo（spec §11.1），依名稱排序。
    fn repo_rows(&self, st: &StepState) -> Vec<RepoStatusRow> {
        // StringComparer.OrdinalIgnoreCase：換成大寫之後比碼位（和 StringComparer.Ordinal 不同，不是比 UTF-16），也就是 str 的順序。
        let mut repos: Vec<_> = st.repos.values().collect();
        repos.sort_by_cached_key(|repo| (to_upper(&repo.full_name), repo.id));
        repos
            .into_iter()
            .map(|repo| {
                let class = st.classes.get(&repo.id);
                RepoStatusRow {
                    repo: Arc::clone(repo),
                    monitored: class.is_some_and(|class| class.monitored),
                    reason: class.map_or(SkipReason::None, |class| class.reason),
                    can_force_include: class.is_some_and(|class| class.can_force_include),
                    override_: st.override_of(repo.id),
                    problem_note: st.states.get(&repo.id).and_then(|state| state.problem_note.clone()),
                }
            })
            .collect()
    }

    /// 全域的連線問題（角標，spec §7.3）。
    fn issues(&self) -> ConnectionIssue {
        let mut issues = ConnectionIssue::NONE;
        if self.auth.status() == AuthStatus::Unauthorized {
            issues |= ConnectionIssue::UNAUTHORIZED;
        }

        if self.throttle.is_paused() {
            issues |= ConnectionIssue::RATE_LIMITED;
        }

        if self.offline.is_offline() {
            issues |= ConnectionIssue::OFFLINE;
        }

        if self.server_errors.is_active() {
            issues |= ConnectionIssue::SERVER_ERRORS;
        }

        if self.version_error() {
            issues |= ConnectionIssue::VERSION_ERROR;
        }

        issues
    }

    /// 系統匣 tooltip 的原因行（spec §7.4、§12）：角標的原因與「N 個 repo 無法更新」；都沒有回 `None`。
    fn tray_issue_line(&self, issues: ConnectionIssue, stale_repos: i32) -> Option<String> {
        let language = self.language();
        let mut parts: Vec<String> = Vec::new();
        if issues.contains(ConnectionIssue::UNAUTHORIZED) {
            parts.push(engine_text::tray_unauthorized(language).to_owned());
        }

        if issues.contains(ConnectionIssue::RATE_LIMITED)
            && let Some(pause) = self.throttle.pause_remaining()
        {
            parts.push(engine_text::tray_rate_limited(&self.local_time(self.time.utc_now() + pause), language));
        }

        if issues.contains(ConnectionIssue::OFFLINE) {
            parts.push(engine_text::tray_offline(language).to_owned());
        }

        if issues.contains(ConnectionIssue::SERVER_ERRORS) {
            parts.push(engine_text::tray_server_errors(language).to_owned());
        }

        if issues.contains(ConnectionIssue::VERSION_ERROR) {
            parts.push(engine_text::tray_version_error(language).to_owned());
        }

        if stale_repos > 0 {
            parts.push(engine_text::stale_repos(stale_repos, language));
        }

        (!parts.is_empty()).then(|| parts.join(engine_text::SEPARATOR))
    }

    /// 依嚴重度只給最重要的一則（spec §10.2，順序同 `BannerKind`）。
    /// C# 的 `CurrentBanner` 只是為了沿用同一個實例，Rust 版不需要（見 state.rs 開頭）。
    ///
    /// 啟動時 `database_initializer::ensure` 的復原結果與設定檔損毀的橫幅由 App 依啟動結果顯示：引擎拿不到那兩個結果。
    /// 執行中才發現的資料庫損毀由引擎復原並提示。
    fn select_banner(&self, st: &StepState) -> Option<BannerInfo> {
        let language = self.language();
        if self.auth.status() == AuthStatus::Unauthorized {
            let text = if self.auth.source() == TokenSource::GhEnvironment {
                engine_text::unauthorized_from_environment(language)
            } else {
                engine_text::unauthorized(language)
            };
            return Some(BannerInfo::new(BannerKind::Unauthorized, text, None));
        }

        {
            let banners = self.shared.banners.lock();
            if self.throttle.is_paused()
                && let Some(pause) = &banners.pause
            {
                return Some(pause.banner.clone());
            }
        }

        if self.offline.is_offline() {
            let updated = self.last_updated_text(st, engine_text::long_time);
            return Some(BannerInfo::new(
                BannerKind::Offline,
                engine_text::offline(updated.as_deref(), language),
                None,
            ));
        }

        if self.server_errors.is_active() {
            let updated = self.last_updated_text(st, engine_text::short_time);
            return Some(BannerInfo::new(
                BannerKind::ServerErrors,
                engine_text::server_errors(updated.as_deref(), language),
                None,
            ));
        }

        if self.version_error() {
            return Some(BannerInfo::new(BannerKind::VersionError, engine_text::version_error(language), None));
        }

        // 一次性提示都可以關閉（spec §10.2），但引擎不知道哪一則被關掉了：較新的優先，
        // 免得較早的一則（例如 Deprecation）永遠蓋住之後的提示；同一次快照之前一起發生的才依嚴重度。
        // 清單已經照嚴重度排好，min_by_key 同分時取第一個。
        let banners = self.shared.banners.lock();
        [&banners.deprecated, &banners.database, &banners.unexpected]
            .into_iter()
            .flatten()
            .min_by_key(|notice| Reverse(notice.window))
            .map(|notice| notice.banner.clone())
    }

    /// 「最後更新」的本地時間；`format` 是 `engine_text::short_time` 或 `long_time`。還沒有成功的回應時是 `None`。
    fn last_updated_text(&self, st: &StepState, format: fn(DateTimeOffset) -> String) -> Option<String> {
        st.last_success_utc.map(|utc| format(self.time.to_local(utc)))
    }

    /// 記下一則新的一次性提示：新的 `BannerInfo::notice_id`，文字用目前設定的語言，換語言時用 `text` 重建。
    ///
    /// 文字在鎖裡才依語言組（同 `pause_all`）：使用者操作的工作呼叫 `report_unexpected` 時，步驟可能正在換語言。
    /// 在鎖外先讀語言的話，可能讀到舊的語言、等 `apply_language` 在鎖裡重建完才存進去，
    /// 這一則就一直是舊的語言（直到下一次換語言）。在鎖裡讀時，不是在重建之前存進去（會被重建），就是在重建之後讀到新的語言。
    pub(super) fn set_notice(&self, kind: NoticeKind, text: impl Fn(AppLanguage) -> String + Send + Sync + 'static) {
        let mut banners = self.shared.banners.lock();
        let banner = BannerInfo {
            notice_id: BannerInfo::next_notice_id(),
            ..BannerInfo::new(kind.banner_kind(), text(self.language()), None)
        };
        let window = banners.publish_window;
        *banners.slot(kind) = Some(Notice { banner, window, text: Arc::new(text) });
    }
}

/// run 的決定性結論是失敗（由新到舊看 attempt，第一個成功或失敗，Q9）。
pub(super) fn decided_failure(run: &RunInfo, data: &RepoData) -> bool {
    let category =
        |status: &Option<String>, conclusion: &Option<String>| category_of(status.as_deref(), conclusion.as_deref());
    let mut categories: Vec<_> = data
        .attempts(run.id)
        .iter()
        .filter(|attempt| attempt.attempt != run.run_attempt)
        .map(|attempt| (attempt.attempt, category(&attempt.status, &attempt.conclusion)))
        .collect();
    categories.push((run.run_attempt, category(&run.status, &run.conclusion)));
    categories.sort_by_key(|(attempt, _)| Reverse(*attempt));

    let decisive = categories
        .into_iter()
        .map(|(_, category)| category)
        .find(|category| matches!(category, RunCategory::Success | RunCategory::Failure));
    decisive == Some(RunCategory::Failure)
}
