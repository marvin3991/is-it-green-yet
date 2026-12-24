//! 存取 DB 的小工具、問題標示、語言，與執行中重建資料庫之後的重設（MonitorEngine.State.cs）。
//! 狀態本身的定義在 `engine::state`。

use std::collections::HashSet;
use std::collections::hash_map::Entry;
use std::sync::Arc;

use indexmap::IndexSet;

use super::MonitorEngine;
use super::status::forget_status_write;
use crate::auth::AuthStatus;
use crate::data::RepoState;
use crate::discovery::{DiscoveryOptions, RepoClassification, WorkflowCounts, classify, needs_collaborator_list};
use crate::engine::state::{LanguageText, Problem, PushPermissions, RepoData, StepState};
use crate::engine::{TargetKind, engine_text};
use crate::error::attempt;
use crate::github::GitHubClient;
use crate::models::{AccountInfo, RepoInfo};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tracking::{KeyEvaluation, RepoTrackingInput, evaluate};
use crate::{Result, hook_scope, tuning};

impl MonitorEngine {
    pub(super) fn options(&self) -> DiscoveryOptions {
        let settings = self.settings();
        DiscoveryOptions {
            include_forks: settings.include_forks,
            include_collaborators: settings.include_collaborator_repos,
        }
    }

    pub(super) fn needs_collaborator_list(&self, st: &StepState) -> bool {
        let known = st.repos.values().map(|repo| (repo.as_ref(), st.override_of(repo.id)));
        needs_collaborator_list(self.options(), known)
    }

    /// DB 讀出來的狀態一律放進記憶體；之後的寫入同時寫 DB 與記憶體。
    pub(super) fn load_from_database(&self, st: &mut StepState) -> Result<()> {
        st.repos.clear();
        st.states.clear();
        st.overrides.clear();
        st.classes.clear();
        st.data.clear();
        st.latest_page.clear();
        st.watched.clear();

        // 先清掉：後面讀 DB 失敗時不留著舊的值（例如執行中重建資料庫之前的）。
        *self.shared.push_permissions.lock() = None;

        let account = self.cache.get_account()?.map(Arc::new);
        self.shared.account.lock().clone_from(&account);

        // push 權限只讀目前帳號的資料列（第二階段 spec §4.1）；還不知道帳號時全部不確定，驗證帳號時再讀。
        if let Some(account) = account {
            let can_push = self.cache.get_repo_permissions(account.user_id)?;
            *self.shared.push_permissions.lock() =
                Some(Arc::new(PushPermissions { user_id: account.user_id, can_push }));
        }

        st.repos.extend(self.cache.get_repos()?.into_iter().map(|repo| (repo.id, Arc::new(repo))));
        st.first_load_pending = st.repos.is_empty();
        st.states = self.cache.get_repo_states()?;

        // 「最後更新」是最近一次成功的回應（spec §7.4）：啟動時先取 DB 記下的各 repo 最近一次成功，以離線狀態啟動時橫幅也寫得出時間（spec §15）。
        // 執行中重建時保留記憶體裡的值（空白的資料庫沒有紀錄）。
        if st.last_success_utc.is_none() {
            st.last_success_utc = st.states.values().filter_map(|state| state.last_success_at).max();
        }

        st.overrides = self.cache.get_overrides()?;
        st.watched = self.cache.get_watched()?;

        let repos: Vec<_> = st.repos.values().cloned().collect();
        for repo in &repos {
            // 「有 ETag 就有資料」：快取項的 item_ids 就是上一次第 1 頁的 run（spec §14.3）。
            let page = self.cache.get(&runs_cache_key(repo)?)?.and_then(|entry| entry.item_ids).unwrap_or_default();
            st.latest_page.insert(repo.id, Arc::new(page));
            let class = self.classify(st, repo)?;
            st.classes.insert(repo.id, class);
        }

        // 待確認的重跑接著追（第二階段 spec §6.2 第 6 點）：要在分類之後，才知道哪些 repo 在監看中、可以排 E6。
        self.restore_pending_reruns(st)?;
        self.publish_repo_lookup(st);

        // 命令列刷新的序號接著上一次執行的（第二階段 spec §10.5），讀回之後才開始寫狀態表。
        // 執行中重建時保留記憶體裡的值（空白的資料庫沒有紀錄），正在等的命令列才等得到。
        if !st.status_loaded {
            self.load_status_sequences(st)?;
        }

        Ok(())
    }

    pub(super) fn publish_repo_lookup(&self, st: &StepState) {
        let repos = st.repos.iter().map(|(id, repo)| (*id, Arc::clone(repo))).collect();
        self.shared.lookups.lock().repos = Arc::new(repos);
    }

    pub(super) fn save_state(&self, st: &mut StepState, state: RepoState) -> Result<()> {
        let repo_id = state.repo_id;
        if st.states.get(&repo_id) == Some(&state) {
            return Ok(());
        }

        // 先改記憶體再寫 DB。
        st.states.insert(repo_id, state);
        self.cache.save_repo_state(&st.states[&repo_id])
    }

    /// 這個 repo 在 DB 裡的 run、attempt、workflow、PR，組成追蹤規則要的輸入；寫入後呼叫 `StepState::invalidate` 重新讀取。
    pub(super) fn data(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<Arc<RepoData>> {
        let open = !st.pr_stopped.contains(&repo.id);
        let data = match st.data.entry(repo.id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(Arc::new(self.load_repo_data(repo, open)?)),
        };
        if data.tracking.open_pull_requests.is_some() != open || data.tracking.repo != **repo {
            // repo 的欄位或 PR 追蹤變了：只換這兩個。沒有別人拿著時就地修改，不必整份複製。
            let data = Arc::make_mut(data);
            data.tracking.repo = RepoInfo::clone(repo);
            data.tracking.open_pull_requests = open.then(|| data.pull_requests.clone());
        }
        Ok(Arc::clone(data))
    }

    fn load_repo_data(&self, repo: &Arc<RepoInfo>, open: bool) -> Result<RepoData> {
        let runs = self.cache.get_runs(repo.id)?.into_iter().map(Arc::new).collect();
        let attempts_by_run = self.cache.get_attempts(repo.id)?;
        let workflows = self.cache.get_workflows(repo.id)?;
        let pull_requests = self.cache.get_pull_requests(repo.id)?;
        let open_pull_requests = open.then(|| pull_requests.clone());
        let tracking =
            RepoTrackingInput { repo: RepoInfo::clone(repo), workflows, runs, attempts_by_run, open_pull_requests };
        Ok(RepoData { tracking, pull_requests })
    }

    pub(super) fn samples(&self, st: &mut StepState, repo_id: i64, workflow_id: i64) -> Result<Arc<Vec<TimeSpan>>> {
        if let Some(samples) = st.samples.get(&(repo_id, workflow_id)) {
            return Ok(Arc::clone(samples));
        }

        let samples = Arc::new(self.cache.get_duration_samples(repo_id, workflow_id)?);
        st.samples.insert((repo_id, workflow_id), Arc::clone(&samples));
        Ok(samples)
    }

    pub(super) fn evaluate_keys(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<Vec<KeyEvaluation>> {
        let data = self.data(st, repo)?;
        Ok(evaluate(&data.tracking, self.time.utc_now()))
    }

    pub(super) fn classify(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<RepoClassification> {
        let data = self.data(st, repo)?;
        let state = st.state_of(repo.id);
        let latest_run = data.runs().iter().map(|run| run.created_at).max();
        let counts =
            state.workflows_total.map(|total| WorkflowCounts { total, active: state.workflows_active.unwrap_or(0) });
        Ok(classify(repo, st.override_of(repo.id), self.options(), latest_run, counts, self.time.utc_now()))
    }

    /// 這個 repo 的首輪時間界線 T0（spec §9.3）：不早於程式啟動時間。
    /// DB 裡記的是上一次執行設定的界線，比這次啟動早時以啟動時間為準。
    pub(super) fn baseline(&self, st: &StepState, repo_id: i64) -> DateTimeOffset {
        let stored = st.states.get(&repo_id).and_then(|state| state.baseline_t0);
        stored.map_or(self.epoch_utc, |stored| stored.max(self.epoch_utc))
    }

    /// `note`：repo 管理頁顯示的問題（依語言產生文字，換語言時重建）；`None` 時只照 `retry_interval` 等重試、不顯示（例如 404 還沒確認原因）。
    /// `retry_interval`：這個目標之後多久重試一次：PermissionRetryInterval 或 NotFoundRetryInterval（spec §6.1）。
    pub(super) fn set_problem(
        &self,
        st: &mut StepState,
        repo_id: i64,
        kind: TargetKind,
        note: Option<LanguageText>,
        retry_interval: TimeSpan,
    ) -> Result<()> {
        st.problems.insert((repo_id, kind), Problem { note, retry_interval });
        self.save_problem_note(st, repo_id)
    }

    /// problem_note 存在 DB、`problems` 只在記憶體：上一次執行留下的標示，在這次執行還沒判定任何問題時，
    /// 這個 repo 第一次成功就清掉；仍有問題的目標下一次失敗會再標示（spec §5.2 第 9 條標示的是目前的問題）。
    pub(super) fn clear_problem(&self, st: &mut StepState, repo_id: i64, kind: TargetKind) -> Result<()> {
        let removed = st.problems.shift_remove(&(repo_id, kind)).is_some();
        let leftover = st.states.get(&repo_id).is_some_and(|state| state.problem_note.is_some())
            && !st.problems.keys().any(|(id, _)| *id == repo_id);
        if removed || leftover {
            self.save_problem_note(st, repo_id)?;
        }

        Ok(())
    }

    /// 同一個 repo 的多個問題依目標種類排列，用字串表的 `problem_separator`（中文「；」、英文「. 」）接起來，以目前設定的語言寫進 problem_note。
    fn save_problem_note(&self, st: &mut StepState, repo_id: i64) -> Result<()> {
        if !st.repos.contains_key(&repo_id) {
            return Ok(());
        }

        let language = self.language();
        let mut problems: Vec<_> = st.problems.iter().filter(|((id, _), _)| *id == repo_id).collect();
        problems.sort_by_key(|((_, kind), _)| *kind);
        let notes: Vec<String> =
            problems.into_iter().filter_map(|(_, problem)| problem.note.as_ref()).map(|note| note(language)).collect();
        let problem_note = (!notes.is_empty()).then(|| notes.join(engine_text::problem_separator(language)));
        self.save_state(st, RepoState { problem_note, ..st.state_of(repo_id) })
    }

    /// 換語言（`EngineCommand::SettingsChanged`）：記住的文字用新的語言重建，之後發布的快照就是新的語言。
    /// 全域暫停的橫幅與一次性提示保留原本的 `BannerInfo::notice_id` 與恢復時間，只換文字；
    /// 這次執行判定的問題標示重新寫進 problem_note。上一次執行留下、這次還沒重新判定的 problem_note 不知道是哪一種問題，
    /// 維持寫入時的語言，到這個 repo 下一次成功時清掉或下一次失敗時重寫。
    pub(super) fn apply_language(&self, st: &mut StepState) -> Result<()> {
        let language = self.language();
        self.shared.banners.lock().rebuild_texts(language, |utc| self.local_time(utc));

        let repo_ids: IndexSet<i64> = st.problems.keys().map(|(repo_id, _)| *repo_id).collect();
        for repo_id in repo_ids {
            self.save_problem_note(st, repo_id)?;
        }

        Ok(())
    }

    /// repo 有成功的回應（含 304）：記下單調時間戳（判斷無法更新用，spec §7.3），並更新 DB 的 last_success_at（跨重啟的紀錄）。
    /// 先記在記憶體：寫 DB 失敗時，這次成功的回應仍算數。
    pub(super) fn mark_repo_success(&self, st: &mut StepState, repo_id: i64) -> Result<()> {
        st.last_repo_success.insert(repo_id, self.time.timestamp());
        let last_success_at = Some(self.time.utc_now());
        self.save_state(st, RepoState { last_success_at, ..st.state_of(repo_id) })
    }

    /// 超過 `STALE_DATA_THRESHOLD` 沒有成功回應的監看中 repo（spec §7.3）。「沒有成功回應」是本機經過的時間，用單調時鐘，
    /// 系統時間被往回或往前調都不影響（spec §3.1、§15）。起點取程式啟動、這次執行開始監看、這次執行最近一次成功三者中最晚的：
    /// 剛啟動或剛開始監看、還沒有機會更新的 repo 不算「無法更新」。
    pub(super) fn is_stale(&self, st: &StepState, repo_id: i64) -> bool {
        let monitoring_since = self.monitoring_since(st, repo_id);
        let since =
            st.last_repo_success.get(&repo_id).map_or(monitoring_since, |success| monitoring_since.max(*success));
        self.time.elapsed_since(since) > tuning::STALE_DATA_THRESHOLD
    }

    /// 這個 repo 這次執行開始有機會更新的時間：程式啟動與這次執行開始監看取較晚的（單調時鐘）。
    pub(super) fn monitoring_since(&self, st: &StepState, repo_id: i64) -> i64 {
        let started = self.started_at_timestamp;
        st.monitored_since.get(&repo_id).map_or(started, |monitored| started.max(*monitored))
    }

    /// 執行中重建資料庫之後：記憶體裡的資料一律以新的（空白的）資料庫為準，像冷啟動一樣重新抓（spec §14.3「快取丟了只會重抓」）。
    /// 帳號沿用記憶體裡已驗證的值；spec §14.3 只說靜音與強制納入會遺失，「完成時通知我」的標記也寫回新的資料庫。
    /// 時間界線仍是程式啟動時間（spec §9.3 最後一點、§14.3）：損毀當下才完成、寫不進 DB 的結果，重新抓回來時照常判定；
    /// 重建前已經通知過的由 `SessionNotifiedStore` 擋下，notified 清空了也不重發。各 repo 晚於程式啟動時間的界線
    /// 與重建前靜音中的 repo（重建的時間）記在 `recovery_baselines`，不因重建而提早。
    pub(super) fn reset_after_database_recovery(&self, st: &mut StepState) -> Result<()> {
        hook_scope!("ResetAfterDatabaseRecovery");
        // 一開始就讀牆鐘：測試在這裡對新的資料庫動手腳（擋住寫入、弄壞表），要在任何寫回之前。
        let rebuilt_at = self.time.utc_now();

        // 只有靜音會因重建遺失（spec §14.3、§15；強制納入遺失只會讓 repo 轉成略過）：靜音中的 repo 重建後是因為重建才開始監看，
        // 界線是重建的時間。其他 repo（監看中，或因為第 6～8 條等不會遺失的原因略過）沿用原本的界線，
        // 沒有晚於程式啟動時間的界線就不記，之後轉成監看時照常以程式啟動時間為界線（spec §9.3），不漏發。
        let baselines: Vec<_> = st
            .repos
            .keys()
            .map(|&repo_id| {
                let muted = st.override_of(repo_id).muted;
                (repo_id, if muted { rebuilt_at } else { self.baseline(st, repo_id) })
            })
            .filter(|(_, baseline)| *baseline > self.epoch_utc)
            .collect();
        st.recovery_baselines.extend(baselines);

        st.scheduler.remove_where(|target| target.kind != TargetKind::OfflineProbe);
        st.round = None;
        st.pr_stopped.clear();
        st.pending_404.clear();
        st.problems.clear();
        st.target_retries.clear();
        st.first_fetched.clear();
        st.last_sent.clear();
        st.last_delay.clear();
        st.error_backoff.clear();
        st.unanswered.clear();
        st.last_repo_success.clear();
        st.seeded_at.clear();
        st.samples.clear();
        st.unknown_workflows_requested.clear();
        st.pr_seed_scheduled_at.clear();
        st.pending_completions.clear();
        st.push_triggered_workflows.clear();
        st.monitored_since.clear();
        st.collaborator_list_baseline = None;
        st.repo_list_fetched = false;
        forget_status_write(st);

        // 重讀 DB（load_from_database）以新的資料庫為準：先記下記憶體裡的帳號與標記，寫回失敗、讀不回來或重讀到一半失敗時都在重讀之後補回。
        let account = self.shared.account.lock().clone();
        let watched = st.watched.clone();
        self.write_back_account(account.as_deref());
        self.write_back_watched(&watched);

        // 待確認的重跑也寫回（第二階段 spec §6.2）：之後重新啟動才接得上。取消中只在記憶體，留著等 repo 重新抓回來。
        self.write_back_pending_reruns(st);
        self.reload_from_database(st);
        {
            let mut current = self.shared.account.lock();
            if current.is_none() {
                *current = account;
            }
        }
        st.watched.extend(watched);
        if st.schedule_seeded && self.auth.status() == AuthStatus::Ok {
            self.seed_initial_schedule(st)?;
        }

        Ok(())
    }

    /// 執行中重建資料庫（[`Self::reset_after_database_recovery`]）：記憶體裡已驗證的帳號寫回新的資料庫。
    /// 寫回失敗只回報（同 `write_back_pending_reruns`）：記憶體裡的帳號照常沿用，後面的寫回、重讀與重新排程照常做，監看不會因此停下。
    fn write_back_account(&self, account: Option<&AccountInfo>) {
        let Some(account) = account else { return };
        if let Err(error) = attempt(|| self.cache.save_account(account)) {
            self.report_unexpected("寫回帳號", &error);
        }
    }

    /// 執行中重建資料庫（[`Self::reset_after_database_recovery`]）：「完成時通知我」的標記寫回新的資料庫，重新啟動後才接得上。
    /// 寫回失敗只回報（同 `write_back_pending_reruns`）：記憶體裡的標記照常保留，後面的寫回、重讀與重新排程照常做，監看不會因此停下。
    fn write_back_watched(&self, run_ids: &HashSet<i64>) {
        // 第一筆失敗就停：整個迴圈一起攔。
        if let Err(error) = attempt(|| run_ids.iter().try_for_each(|run_id| self.cache.set_watched(*run_id, true))) {
            self.report_unexpected("寫回完成時通知我的標記", &error);
        }
    }

    /// 執行中重建資料庫（[`Self::reset_after_database_recovery`]）：重讀新的資料庫（[`Self::load_from_database`]）。
    /// 重讀失敗只回報（同 `write_back_pending_reruns`）：新的資料庫本來就是空的，讀到一半的狀態照留（push 權限不確定，處理下一次 repo 清單時再讀），
    /// 後面補回帳號與標記、重新排程照常做，監看不會因此停下。讀到損毀時 `report_unexpected` 記下來，下一次 `recover_database_if_needed` 再改名重建一次（spec §15）：
    /// 重建在步驟結尾時是下一個步驟開頭；重建在步驟開頭時是同一步結尾，這一步不送請求（`step_body`）。
    /// 連續重建已達 `REBUILDS_BEFORE_BACKOFF` 次時，下一次改排退避，等到重試的時間才再改名重建。
    fn reload_from_database(&self, st: &mut StepState) {
        if let Err(error) = attempt(|| self.load_from_database(st)) {
            self.report_unexpected("重讀快取資料庫", &error);
        }
    }
}

/// E4 主要輪詢的快取鍵，和 `GitHubApi::get_runs` 組的網址相同（完整網址當鍵，Task 9 的約定）。
pub(super) fn runs_cache_key(repo: &RepoInfo) -> Result<String> {
    let path = GitHubClient::repo_path(&repo.full_name)?;
    Ok(format!("{}{path}/actions/runs?per_page={}", tuning::API_BASE_URL, tuning::RUNS_PAGE_SIZE))
}

/// repo 改名後要刪掉的舊網址快取前綴：完整網址與相對路徑兩種寫法（spec §5.4）。
pub(super) fn repo_cache_prefixes(full_name: &str) -> Result<[String; 2]> {
    let path = GitHubClient::repo_path(full_name)? + "/";
    Ok([format!("{}{path}", tuning::API_BASE_URL), path])
}
