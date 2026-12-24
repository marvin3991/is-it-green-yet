//! repo 的分類與它底下各目標的排程（MonitorEngine.Repos.cs；spec §5.2、§5.3、§6.1）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use indexmap::IndexSet;

use super::MonitorEngine;
use super::post_action::ends_post_actions;
use super::snapshot::decided_failure;
use super::state::runs_cache_key;
use crate::data::RepoState;
use crate::discovery::{RepoClassification, SkipReason};
use crate::engine::state::{ClassifyCause, PROBE_A_TARGET, PROBE_B_TARGET, REPO_LIST_TARGET, RepoData, StepState};
use crate::engine::{PollTarget, TargetKind};
use crate::models::{RefreshMode, RepoInfo, RunInfo};
use crate::polling::{self, RequestPriority};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tracking::{category_of, default_branch_seed_candidates, evaluate};
use crate::{Result, tuning};

impl MonitorEngine {
    /// 第一次 E1 驗證成功後排好啟動時的目標：完整重抓（啟動時一律重抓一次，帶 ETag）、探測、
    /// 監看中 repo 的 runs 與 PR、workflow 清單、stale repo 的首次檢查。暫停模式下不排任何週期性輪詢。
    pub(super) fn seed_initial_schedule(&self, st: &mut StepState) -> Result<()> {
        st.schedule_seeded = true;
        if st.refresh_mode == RefreshMode::Paused {
            return Ok(());
        }

        st.scheduler.schedule_now(REPO_LIST_TARGET, RequestPriority::Maintenance);
        if let Some(probe) = self.normal_interval(st, &PROBE_A_TARGET)? {
            self.schedule(st, &PROBE_A_TARGET, probe)?;
            if self.needs_collaborator_list(st) {
                self.schedule(st, &PROBE_B_TARGET, probe)?;
            }
        }

        // 走訪依 repo id 由小到大，不是 repos 的順序。
        let mut repos: Vec<Arc<RepoInfo>> = st.repos.values().cloned().collect();
        repos.sort_by_key(|repo| repo.id);
        for repo in repos {
            if st.is_monitored(repo.id) && st.state_of(repo.id).workflows_total.is_some() {
                let priority = self.runs_priority(st, &repo)?;
                st.scheduler.schedule_now(PollTarget::repo(TargetKind::Runs, repo.id), priority);
                st.scheduler
                    .schedule_now(PollTarget::repo(TargetKind::PullRequests, repo.id), RequestPriority::PullRequests);
                self.ensure_run_details(st, &repo)?;
            }

            self.ensure_repo_targets(st, repo.id)?;
        }

        Ok(())
    }

    /// 從暫停或未登入恢復時，把週期性的目標排回去（已經排著的不動）。
    ///
    /// repo 完整清單從上一次送出起算一個 `REPO_LIST_REFRESH`（spec §5.3 每小時）。這次執行還沒抓完過（以暫停模式啟動，
    /// 啟動時的完整重抓沒有排；或暫停中按 F5 的那一輪中途失敗）時立即補做，否則要等一小時才抓到完整清單。
    /// 等錯誤重試或 5xx 退避中的不提前（spec §6.1、§6.4）。
    pub(super) fn ensure_periodic_targets(&self, st: &mut StepState) -> Result<()> {
        if st.refresh_mode == RefreshMode::Paused {
            return Ok(());
        }

        if !st.scheduler.contains(&REPO_LIST_TARGET)
            && st.round.is_none()
            && let Some(list) = self.normal_interval(st, &REPO_LIST_TARGET)?
        {
            let resume = st.repo_list_fetched || st.error_backoff.contains(&REPO_LIST_TARGET);
            let list_sent = st.last_sent.get(&REPO_LIST_TARGET).copied().filter(|_| resume);
            if st.is_held(&REPO_LIST_TARGET) {
                self.ensure_retry(st, &REPO_LIST_TARGET)?;
            } else if let Some(sent) = list_sent {
                self.schedule(st, &REPO_LIST_TARGET, clamp(list - self.time.elapsed_since(sent), list))?;
            } else {
                st.scheduler.schedule_now(REPO_LIST_TARGET, RequestPriority::Maintenance);
            }
        }

        if let Some(probe) = self.normal_interval(st, &PROBE_A_TARGET)? {
            self.ensure_probe(st, &PROBE_A_TARGET, probe)?;
            if self.needs_collaborator_list(st) {
                self.ensure_probe(st, &PROBE_B_TARGET, probe)?;
            }
        }

        let repos: Vec<Arc<RepoInfo>> = st.repos.values().cloned().collect();
        for repo in repos {
            self.ensure_repo_targets(st, repo.id)?;
            if st.is_monitored(repo.id) {
                self.ensure_run_details(st, &repo)?;
                self.ensure_seeds(st, &repo)?;
            }
        }

        Ok(())
    }

    /// 不在排程裡的探測排回去：等錯誤重試的（非限流的 403／404）照重試間隔（spec §6.1），其他一個探測間隔之後。
    fn ensure_probe(&self, st: &mut StepState, target: &PollTarget, interval: TimeSpan) -> Result<()> {
        if st.scheduler.contains(target) {
            Ok(())
        } else if st.is_held(target) {
            self.ensure_retry(st, target)
        } else {
            self.schedule(st, target, interval)
        }
    }

    /// 重新分類（spec §5.2「重新分類的時機」），處理監看與略過之間的轉換。
    /// 從略過轉成監看時立即排入 E3 與 E4，並依原因設定首輪的時間界線（spec §9.3）。
    /// `operation_at`：你的操作的時間（[`ClassifyCause::User`]）；`None` 時是現在。
    pub(super) fn reclassify(
        &self,
        st: &mut StepState,
        repo_id: i64,
        cause: ClassifyCause,
        operation_at: Option<DateTimeOffset>,
    ) -> Result<()> {
        let Some(repo) = st.repos.get(&repo_id).cloned() else {
            return Ok(());
        };

        let previous = st.classes.get(&repo_id).copied();
        let next = self.classify(st, &repo)?;
        st.classes.insert(repo_id, next);

        let skip_reason = (next.reason != SkipReason::None).then(|| next.reason.name().to_owned());
        let state = st.state_of(repo_id);
        if state.skip_reason != skip_reason {
            self.save_state(st, RepoState { skip_reason, ..state })?;
        }

        // 你的操作解除了第 1、4、5 條（取消靜音、包含 fork、包含協作 repo），但 repo 落在其他略過原因（例如第 6 條）：
        // 之後經由 stale 首次檢查或 workflow 清單才轉成監看時，也是因為這次操作才開始監看，界線是操作的時間（spec §9.3）。
        // 直接轉成監看的由 on_start_monitoring 設定同一個界線。
        if cause == ClassifyCause::User
            && !next.monitored
            && !is_user_exclusion(next.reason)
            && previous.is_none_or(|previous| is_user_exclusion(previous.reason))
        {
            let baseline_t0 = Some(operation_at.unwrap_or_else(|| self.time.utc_now()));
            self.save_state(st, RepoState { baseline_t0, ..st.state_of(repo_id) })?;
        }

        if next.monitored && previous.is_none_or(|previous| !previous.monitored) {
            self.on_start_monitoring(st, &repo, cause, previous.is_none(), operation_at)?;
        } else if !next.monitored && previous.is_some_and(|previous| previous.monitored) {
            self.on_stop_monitoring(st, repo_id);
        } else if previous.is_none() && ends_post_actions(&next) {
            // 重建資料庫清空了 classes：重建前在監看、這一次才知道不再監看的 repo（例如強制納入遺失）走不到上面那一條，
            // 待確認的操作在這裡清（第二階段 spec §6.2）。第一次看到的 repo 沒有待確認的操作，這裡什麼都不會做。
            self.forget_repo_post_actions(st, repo_id);
        }

        self.ensure_repo_targets(st, repo_id)
    }

    fn on_start_monitoring(
        &self,
        st: &mut StepState,
        repo: &Arc<RepoInfo>,
        cause: ClassifyCause,
        is_new: bool,
        operation_at: Option<DateTimeOffset>,
    ) -> Result<()> {
        st.monitored_since.insert(repo.id, self.time.timestamp());

        let baseline = match cause {
            ClassifyCause::Push => repo.pushed_at,
            ClassifyCause::User => Some(operation_at.unwrap_or_else(|| self.time.utc_now())),
            ClassifyCause::Discovery => None,
        };
        if baseline.is_some() {
            self.save_state(st, RepoState { baseline_t0: baseline, ..st.state_of(repo.id) })?;
        }

        if st.refresh_mode == RefreshMode::Paused && !is_new && cause == ClassifyCause::Discovery {
            return Ok(());
        }

        // workflow 清單還沒查過：先 E3，有 workflow 才 E4（ensure_repo_targets 會在 E3 回來後排 E4）。
        if st.state_of(repo.id).workflows_total.is_none() {
            return Ok(());
        }

        // 正在處理的就是這個 repo 的 E3（push 觸發的重查讓它轉成監看）時不再排一次。
        let workflows_target = PollTarget::repo(TargetKind::Workflows, repo.id);
        if cause != ClassifyCause::Discovery
            && st.current.as_ref() != Some(&workflows_target)
            && !st.is_held_kind(repo.id, TargetKind::Workflows)
        {
            st.scheduler.schedule_now(workflows_target, RequestPriority::Maintenance);
        }

        let runs_target = PollTarget::repo(TargetKind::Runs, repo.id);
        if st.current.as_ref() != Some(&runs_target) && !st.is_held_kind(repo.id, TargetKind::Runs) {
            let priority =
                if cause == ClassifyCause::Push { RequestPriority::PushedRepo } else { RequestPriority::RunsPoll };
            st.scheduler.schedule_now(runs_target, priority);
        }

        if !st.pr_stopped.contains(&repo.id) && !st.is_held_kind(repo.id, TargetKind::PullRequests) {
            st.scheduler
                .schedule_now(PollTarget::repo(TargetKind::PullRequests, repo.id), RequestPriority::PullRequests);
        }

        Ok(())
    }

    /// 轉成略過：不再輪詢 runs、PR、E6 與補抓，立即從清單移除（spec §11.1）。workflow 清單依 §5.3 另外決定。
    /// 這個 repo 的操作後追蹤一起清除（第二階段 spec §6.2）。
    fn on_stop_monitoring(&self, st: &mut StepState, repo_id: i64) {
        st.scheduler.remove_where(|target| {
            target.repo_id == Some(repo_id)
                && matches!(
                    target.kind,
                    TargetKind::Runs
                        | TargetKind::PullRequests
                        | TargetKind::RunDetail
                        | TargetKind::DefaultBranchSeed
                        | TargetKind::PullRequestSeed
                )
        });
        self.forget_repo_post_actions(st, repo_id);
    }

    /// 這個 repo 該有的目標都在：監看中且 workflow 已查過的有 E4 與 E7；workflow 清單的候選有 E3；
    /// 被第 6 條略過、還沒做過首次檢查的有 stale 檢查（Q7）。正在處理的目標不重排。
    /// 等錯誤重試的目標不提前，但被移出排程（暫停、略過、靜音）之後要照重試間隔排回去（[`Self::ensure_retry`]）。
    fn ensure_repo_targets(&self, st: &mut StepState, repo_id: i64) -> Result<()> {
        let Some(class) = st.classes.get(&repo_id).copied().filter(|_| st.repos.contains_key(&repo_id)) else {
            return Ok(());
        };

        let state = st.state_of(repo_id);
        let paused = st.refresh_mode == RefreshMode::Paused;
        let workflows_target = PollTarget::repo(TargetKind::Workflows, repo_id);

        if self.is_workflow_candidate(st, repo_id) {
            if !st.scheduler.contains(&workflows_target) && st.current.as_ref() != Some(&workflows_target) {
                if st.is_held_kind(repo_id, TargetKind::Workflows) {
                    if !paused {
                        self.ensure_retry(st, &workflows_target)?;
                    }
                } else if let Some(checked_at) = state.workflows_checked_at {
                    if !paused && let Some(interval) = self.normal_interval(st, &workflows_target)? {
                        // 依上一次查的時間排下一次（WORKFLOWS_REFRESH 一次，spec §5.3）。這次執行查過就用單調時鐘；
                        // 只有上一次執行留下的時間才看牆鐘，而且限制在 0～interval，系統時間被調整也不會延後超過一個間隔（spec §15）。
                        let elapsed = match st.last_sent.get(&workflows_target) {
                            Some(sent) => self.time.elapsed_since(*sent),
                            None => self.time.utc_now() - checked_at,
                        };
                        self.schedule(st, &workflows_target, clamp(interval - elapsed, interval))?;
                    }
                } else {
                    st.scheduler.schedule_now(workflows_target, RequestPriority::Maintenance);
                }
            }
        } else {
            st.scheduler.remove(&workflows_target);
        }

        let stale_target = PollTarget::repo(TargetKind::StaleCheck, repo_id);
        if !class.monitored && class.reason == SkipReason::Stale && state.workflows_checked_at.is_none() {
            if !st.scheduler.contains(&stale_target) && st.current.as_ref() != Some(&stale_target) {
                if !st.is_held_kind(repo_id, TargetKind::StaleCheck) {
                    // 5xx 等錯誤退避中、被暫停移出排程的 stale 檢查照退避排回去，不立即重送（spec §6.4）。
                    if !self.restore_backoff(st, &stale_target)? {
                        st.scheduler.schedule_now(stale_target, RequestPriority::Maintenance);
                    }
                } else if !paused {
                    self.ensure_retry(st, &stale_target)?;
                }
            }
        } else {
            st.scheduler.remove(&stale_target);
        }

        let runs_target = PollTarget::repo(TargetKind::Runs, repo_id);
        if !class.monitored {
            return self.ensure_stale_runs(st, repo_id, &class, &state, &runs_target, paused);
        }

        // 暫停模式不自動排 E4／E7：只有全量刷新（F5）或你的操作才送（spec §6.2）。
        if state.workflows_total.is_none() || paused {
            return Ok(());
        }

        if !st.scheduler.contains(&runs_target) && st.current.as_ref() != Some(&runs_target) {
            if st.is_held_kind(repo_id, TargetKind::Runs) {
                self.ensure_retry(st, &runs_target)?;
            } else {
                st.scheduler.schedule_now(runs_target, RequestPriority::RunsPoll);
            }
        }

        let pulls_target = PollTarget::repo(TargetKind::PullRequests, repo_id);
        if !st.scheduler.contains(&pulls_target) && st.current.as_ref() != Some(&pulls_target) {
            if st.pr_stopped.contains(&repo_id) || st.is_held_kind(repo_id, TargetKind::PullRequests) {
                self.ensure_retry(st, &pulls_target)?;
            } else {
                st.scheduler.schedule_now(pulls_target, RequestPriority::PullRequests);
            }
        }

        Ok(())
    }

    /// stale 首次檢查的 E4（spec §5.3、Q7）：E3 查到有 workflow、這個 repo 還沒做過 E4 時排一次（同 stale 檢查的 E3，暫停時也排）。
    /// 「做過」看 E4 的快取項：200 一定會寫（0 筆 run 也一樣）。所以 E3 之後被暫停、靜音或重新啟動移出排程時，照同一個規則補排。
    fn ensure_stale_runs(
        &self,
        st: &mut StepState,
        repo_id: i64,
        class: &RepoClassification,
        state: &RepoState,
        runs_target: &PollTarget,
        paused: bool,
    ) -> Result<()> {
        if class.reason != SkipReason::Stale
            || state.workflows_total.is_none_or(|total| total <= 0)
            || st.scheduler.contains(runs_target)
            || st.current.as_ref() == Some(runs_target)
        {
            return Ok(());
        }

        let Some(repo) = st.repos.get(&repo_id) else {
            return Ok(());
        };
        if self.cache.get(&runs_cache_key(repo)?)?.is_some() {
            return Ok(());
        }

        if !st.is_held_kind(repo_id, TargetKind::Runs) {
            st.scheduler.schedule_now(runs_target.clone(), RequestPriority::Maintenance);
        } else if !paused {
            self.ensure_retry(st, runs_target)?;
        }

        Ok(())
    }

    /// 等錯誤重試、卻已經不在排程裡的目標排回去：E4／E3 的 404 還在等完整重抓確認時，補排那一次完整重抓（spec §5.4）；
    /// 其他（含探測）依問題的重試間隔（PermissionRetryInterval／NotFoundRetryInterval，spec §6.1），從上一次送出起算。
    pub(super) fn ensure_retry(&self, st: &mut StepState, target: &PollTarget) -> Result<()> {
        if let Some(repo_id) = target.repo_id
            && st.pending_404.contains(&(repo_id, target.kind))
        {
            self.request_repo_list(st);
            return Ok(());
        }

        let Some(retry_interval) = st.retry_interval(target) else {
            return Ok(());
        };
        let k = self.stretch(st);
        let Some(interval) = polling::periodic(retry_interval, st.refresh_mode, k, st.locked, false) else {
            return Ok(());
        };

        // 上一次送出的時間不在了（長時間暫停後被清理掉）時，保守地從現在起算一個間隔。
        let remaining = match st.last_sent.get(target) {
            Some(sent) => interval - self.time.elapsed_since(*sent),
            None => interval,
        };
        self.schedule(st, target, clamp(remaining, interval))
    }

    /// workflow 清單的候選：通過第 1～5 條、沒有被第 6 條略過的 repo，含被第 7、8 條略過的（spec §5.3）。
    pub(super) fn is_workflow_candidate(&self, st: &StepState, repo_id: i64) -> bool {
        st.classes.get(&repo_id).is_some_and(|class| {
            class.monitored || matches!(class.reason, SkipReason::NoWorkflows | SkipReason::AllWorkflowsDisabled)
        })
    }

    /// E6 的對象（spec §4.2 E6、§6.1）：本地顯示未完成或等待、不在最近一次 E4 第 1 頁的 run，加上有操作後追蹤的 run（第二階段 spec §6.2），
    /// 以及算成失敗的鍵要重查的 run（[`Self::failing_recheck_candidates`]）。
    /// 追蹤中或被標記的用所屬 repo 的間隔，其他用 `QUIET_MAX`；只因為算成失敗而重查的用 `FAILING_RUN_RECHECK`（`run_detail_interval`）。
    /// 第一次在一個間隔之後送（失敗的 run 查到 404 之後換上來的下一筆例外，見 [`Self::recheck_next_failures_now`]）。不再是對象的停止追蹤。
    pub(super) fn ensure_run_details(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<()> {
        let pending = self.run_detail_targets(st, repo)?;

        st.scheduler.remove_where(|target| {
            target.kind == TargetKind::RunDetail
                && target.repo_id == Some(repo.id)
                && target.item_id.is_some_and(|run_id| !pending.contains(&run_id))
        });

        // 不再有任何 E6 目標：這次執行 E6 的問題標示已經不是目前的問題。
        if pending.is_empty() && st.has_problem(repo.id, TargetKind::RunDetail) {
            self.clear_problem(st, repo.id, TargetKind::RunDetail)?;
        }

        for run_id in pending {
            let target = PollTarget::item(TargetKind::RunDetail, repo.id, run_id);
            if st.scheduler.contains(&target) || st.current.as_ref() == Some(&target) {
                continue;
            }

            // 等權限重試、被暫停或靜音移出排程的 E6：從上一次送出起算重試間隔，不用一般的 E6 間隔（spec §6.1 錯誤狀態的目標）。
            if st.is_held(&target) && st.last_sent.contains_key(&target) {
                self.ensure_retry(st, &target)?;
                continue;
            }

            // 5xx 等錯誤退避中的 E6：從上一次送出起算退避後的間隔，退避等級不重設（spec §6.4）。
            if let Some(interval) = self.run_detail_interval(st, repo, run_id)?
                && !self.reschedule_backoff(st, &target, interval)?
            {
                self.schedule(st, &target, interval)?;
            }
        }

        Ok(())
    }

    /// 這個 repo 所有該有 E6 的 run：P1 的對象（[`run_detail_candidates`]）、算成失敗而要重查的 run（[`Self::failing_recheck_candidates`]）
    /// 與操作後追蹤的 run 取聯集，依這個順序。
    pub(super) fn run_detail_targets(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<IndexSet<i64>> {
        let page = st.latest_page_of(repo.id);
        let mut targets = run_detail_candidates(&*self.data(st, repo)?, &page);
        targets.extend(self.failing_recheck_candidates(st, repo, &page)?);
        targets.extend(st.post_action_run_ids(repo.id));
        Ok(targets)
    }

    /// 算成失敗的鍵（failing）要重查的 run，每個鍵最多一筆（規格沒有這一項，見 docs/spec-deviations.md）：
    /// lastDecisive 組裡決定性結論是失敗的 run 中最新的一筆；組裡有任何一筆失敗在最近一次 E4 第 1 頁時不查，
    /// E4 回應裡有它就表示還在，這一組一定還算失敗。同一組裡成功、取消的 run 不查：刪掉它們不會改變這一組的結論。
    /// 在 GitHub 上被刪掉的 run 不會再出現在 E4，只有 E6 會回 404；不重查的話它一直是那個鍵的最後結論，一直算失敗。
    /// 查到 404 之後換下一筆：同一組較舊的失敗，或較舊一組的結論。
    pub(super) fn failing_recheck_candidates(
        &self,
        st: &mut StepState,
        repo: &Arc<RepoInfo>,
        latest_page: &[i64],
    ) -> Result<IndexSet<i64>> {
        let data = self.data(st, repo)?;
        let mut runs: HashMap<i64, &Arc<RunInfo>> = HashMap::new();
        for run in data.runs() {
            runs.entry(run.id).or_insert(run);
        }

        let mut candidates = IndexSet::new();
        for key in self.evaluate_keys(st, repo)?.iter().filter(|key| key.failing) {
            // last_decisive_group_run_ids 由新到舊。
            let failures: Vec<i64> = key
                .last_decisive_group_run_ids
                .iter()
                .filter(|run_id| runs.get(run_id).is_some_and(|run| decided_failure(run, &data)))
                .copied()
                .collect();
            if let Some(newest) = failures.first()
                && !failures.iter().any(|run_id| latest_page.contains(run_id))
            {
                candidates.insert(*newest);
            }
        }

        Ok(candidates)
    }

    /// 失敗的 run 查到 404 之後，這個 repo 新出現的失敗重查對象（`before` 沒有的）立刻查，不等一個間隔：
    /// 同一個鍵連續刪掉好幾次失敗時，才不會每換一筆就多等一小時。每個鍵一次只換上一筆，所以只在連續 404 時一筆接一筆。
    /// 暫停自動更新時不查（同 `run_detail_interval`）；等錯誤重試、錯誤退避中的照原本的規則排（同 [`Self::ensure_seeds`]）。
    pub(super) fn recheck_next_failures_now(
        &self,
        st: &mut StepState,
        repo: &Arc<RepoInfo>,
        before: &IndexSet<i64>,
    ) -> Result<()> {
        if !st.is_monitored(repo.id) || st.refresh_mode == RefreshMode::Paused {
            return Ok(());
        }

        let page = st.latest_page_of(repo.id);
        for run_id in self.failing_recheck_candidates(st, repo, &page)? {
            let target = PollTarget::item(TargetKind::RunDetail, repo.id, run_id);
            if before.contains(&run_id) || st.scheduler.contains(&target) || st.current.as_ref() == Some(&target) {
                continue;
            }

            if st.is_held(&target) && st.last_sent.contains_key(&target) {
                self.ensure_retry(st, &target)?;
                continue;
            }

            if self.restore_backoff(st, &target)? {
                continue;
            }

            let priority = self.priority_of(st, &target)?;
            st.scheduler.schedule_now(target, priority);
        }

        Ok(())
    }

    /// 預設分支鍵缺資料時用 E5 補抓（spec §4.2 E5）；`SEED_RECHECK` 內補抓過的不重複送。
    pub(super) fn ensure_seeds(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<()> {
        let candidates = self.default_branch_seed_candidates(st, repo)?;
        st.scheduler.remove_where(|target| {
            target.kind == TargetKind::DefaultBranchSeed
                && target.repo_id == Some(repo.id)
                && target.item_id.is_some_and(|workflow_id| !candidates.contains(&workflow_id))
        });

        // 不再需要任何 E5：這次執行 E5 的問題標示已經不是目前的問題。
        if candidates.is_empty() && st.has_problem(repo.id, TargetKind::DefaultBranchSeed) {
            self.clear_problem(st, repo.id, TargetKind::DefaultBranchSeed)?;
        }

        // 暫停模式不自動補抓（spec §6.2）。
        if st.refresh_mode == RefreshMode::Paused {
            return Ok(());
        }

        for workflow_id in candidates {
            let target = PollTarget::item(TargetKind::DefaultBranchSeed, repo.id, workflow_id);
            if st.scheduler.contains(&target) || st.current.as_ref() == Some(&target) {
                continue;
            }

            // 等權限重試、被暫停或靜音移出排程的 E5：從上一次送出起算重試間隔，不立即補抓（spec §6.1 錯誤狀態的目標）。
            if st.is_held(&target) && st.last_sent.contains_key(&target) {
                self.ensure_retry(st, &target)?;
                continue;
            }

            // 5xx 等錯誤退避中、被暫停或靜音移出排程的 E5：照退避排回去，不立即補抓（spec §6.4）。
            if self.restore_backoff(st, &target)? {
                continue;
            }

            let seeded_at = st.seeded_at.get(&(repo.id, workflow_id));
            if seeded_at.is_some_and(|seeded_at| self.time.elapsed_since(*seeded_at) < tuning::SEED_RECHECK) {
                continue;
            }

            st.scheduler.schedule_now(target, RequestPriority::Maintenance);
        }

        Ok(())
    }

    /// 要用 E5 補抓的 workflow id，依 `tracking::default_branch_seed_candidates` 的順序。
    pub(super) fn default_branch_seed_candidates(
        &self,
        st: &mut StepState,
        repo: &Arc<RepoInfo>,
    ) -> Result<IndexSet<i64>> {
        let data = self.data(st, repo)?;
        let keys = evaluate(&data.tracking, self.time.utc_now());
        Ok(default_branch_seed_candidates(&data.tracking, &keys).into_iter().collect())
    }

    /// 清理時要保留的 run：各追蹤鍵的 latest 與 lastDecisive 組、被標記的 run（spec §14.3）。
    pub(super) fn protected_run_ids(&self, st: &mut StepState) -> Result<HashSet<i64>> {
        let mut ids = st.watched.clone();
        let repos: Vec<Arc<RepoInfo>> = st.repos.values().filter(|repo| st.is_monitored(repo.id)).cloned().collect();
        for repo in repos {
            for key in self.evaluate_keys(st, &repo)? {
                ids.insert(key.latest.id);
                ids.extend(key.last_decisive_group_run_ids);
            }
        }

        Ok(ids)
    }
}

/// 由你的設定或操作決定的略過原因：第 1 條靜音、第 4 條 fork、第 5 條協作 repo（spec §5.2）。
const fn is_user_exclusion(reason: SkipReason) -> bool {
    matches!(reason, SkipReason::Muted | SkipReason::Fork | SkipReason::Collaborator)
}

/// 限制在 0～`max` 之間；`max` 是負的時回 `max`（不用 `Ord::clamp`，它會 panic）。
pub(super) fn clamp(value: TimeSpan, max: TimeSpan) -> TimeSpan {
    if value < TimeSpan::ZERO { TimeSpan::ZERO } else { value.min(max) }
}

/// E6 的對象：本地顯示未完成或等待、不在最近一次 E4 第 1 頁的 run（spec §4.2 E6、§10.10 第 4 類）。
pub(super) fn run_detail_candidates(data: &RepoData, latest_page: &[i64]) -> IndexSet<i64> {
    data.runs()
        .iter()
        .filter(|run| !latest_page.contains(&run.id))
        .filter(|run| !category_of(run.status.as_deref(), run.conclusion.as_deref()).is_completed())
        .map(|run| run.id)
        .collect()
}
