//! 存取 DB 的小工具、問題標示、語言，與執行中重建資料庫之後的重設（MonitorEngine.State.cs）。
//! 狀態本身的定義在 `engine::state`。

use std::collections::HashSet;
use std::collections::hash_map::Entry;
use std::sync::Arc;

use super::MonitorEngine;
use crate::data::RepoState;
use crate::discovery::{DiscoveryOptions, RepoClassification};
use crate::engine::TargetKind;
use crate::engine::state::{LanguageText, RepoData, StepState};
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
        todo!("MonitorEngine.State.cs:199-200")
    }

    /// DB 讀出來的狀態一律放進記憶體；之後的寫入同時寫 DB 與記憶體。
    pub(super) fn load_from_database(&self, st: &mut StepState) -> Result<()> {
        // 先清掉 push_permissions：後面讀 DB 失敗時不留著舊的值（例如執行中重建資料庫之前的）。
        // repos 依 get_repos 的順序放進去。
        // 「有 ETag 就有資料」：快取項的 item_ids 就是上一次第 1 頁的 run（spec §14.3）。
        // restore_pending_reruns 要在分類之後，才知道哪些 repo 在監看中、可以排 E6（第二階段 spec §6.2 第 6 點）。
        todo!("MonitorEngine.State.cs:203-264")
    }

    pub(super) fn publish_repo_lookup(&self, st: &StepState) {
        let repos = st.repos.iter().map(|(id, repo)| (*id, Arc::clone(repo))).collect();
        self.shared.lookups.lock().repos = Arc::new(repos);
    }

    pub(super) fn save_state(&self, st: &mut StepState, state: RepoState) -> Result<()> {
        // 內容沒變就不寫 DB。先改記憶體再寫 DB。
        todo!("MonitorEngine.State.cs:284-293")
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
        todo!("MonitorEngine.State.cs:309-318")
    }

    pub(super) fn evaluate_keys(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<Vec<KeyEvaluation>> {
        let data = self.data(st, repo)?;
        Ok(evaluate(&data.tracking, self.time.utc_now()))
    }

    pub(super) fn classify(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<RepoClassification> {
        todo!("MonitorEngine.State.cs:326-333")
    }

    /// 這個 repo 的首輪時間界線 T0（spec §9.3）：不早於程式啟動時間。
    /// DB 裡記的是上一次執行設定的界線，比這次啟動早時以啟動時間為準。
    pub(super) fn baseline(&self, st: &StepState, repo_id: i64) -> DateTimeOffset {
        todo!("MonitorEngine.State.cs:339-343")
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
        todo!("MonitorEngine.State.cs:349-353")
    }

    /// problem_note 存在 DB、`problems` 只在記憶體：上一次執行留下的標示，在這次執行還沒判定任何問題時，
    /// 這個 repo 第一次成功就清掉；仍有問題的目標下一次失敗會再標示（spec §5.2 第 9 條標示的是目前的問題）。
    pub(super) fn clear_problem(&self, st: &mut StepState, repo_id: i64, kind: TargetKind) -> Result<()> {
        todo!("MonitorEngine.State.cs:359-367")
    }

    /// 同一個 repo 的多個問題依目標種類排列，用字串表的 `problem_separator`（中文「；」、英文「. 」）接起來，以目前設定的語言寫進 problem_note。
    fn save_problem_note(&self, st: &mut StepState, repo_id: i64) -> Result<()> {
        todo!("MonitorEngine.State.cs:372-387")
    }

    /// 換語言（`EngineCommand::SettingsChanged`）：記住的文字用新的語言重建，之後發布的快照就是新的語言。
    /// 全域暫停的橫幅與一次性提示保留原本的 `BannerInfo::notice_id` 與恢復時間，只換文字；
    /// 這次執行判定的問題標示重新寫進 problem_note。上一次執行留下、這次還沒重新判定的 problem_note 不知道是哪一種問題，
    /// 維持寫入時的語言，到這個 repo 下一次成功時清掉或下一次失敗時重寫。
    pub(super) fn apply_language(&self, st: &mut StepState) -> Result<()> {
        // 橫幅的部分是 Banners::rebuild_texts。
        todo!("MonitorEngine.State.cs:395-414")
    }

    /// repo 有成功的回應（含 304）：記下單調時間戳（判斷無法更新用，spec §7.3），並更新 DB 的 last_success_at（跨重啟的紀錄）。
    /// 先記在記憶體：寫 DB 失敗時，這次成功的回應仍算數。
    pub(super) fn mark_repo_success(&self, st: &mut StepState, repo_id: i64) -> Result<()> {
        todo!("MonitorEngine.State.cs:450-454")
    }

    /// 超過 `STALE_DATA_THRESHOLD` 沒有成功回應的監看中 repo（spec §7.3）。「沒有成功回應」是本機經過的時間，用單調時鐘，
    /// 系統時間被往回或往前調都不影響（spec §3.1、§15）。起點取程式啟動、這次執行開始監看、這次執行最近一次成功三者中最晚的：
    /// 剛啟動或剛開始監看、還沒有機會更新的 repo 不算「無法更新」。
    pub(super) fn is_stale(&self, st: &StepState, repo_id: i64) -> bool {
        todo!("MonitorEngine.State.cs:461-470")
    }

    /// 這個 repo 這次執行開始有機會更新的時間：程式啟動與這次執行開始監看取較晚的（單調時鐘）。
    pub(super) fn monitoring_since(&self, st: &StepState, repo_id: i64) -> i64 {
        todo!("MonitorEngine.State.cs:473-474")
    }

    /// 執行中重建資料庫之後：記憶體裡的資料一律以新的（空白的）資料庫為準，像冷啟動一樣重新抓（spec §14.3「快取丟了只會重抓」）。
    /// 帳號沿用記憶體裡已驗證的值；spec §14.3 只說靜音與強制納入會遺失，「完成時通知我」的標記也寫回新的資料庫。
    /// 時間界線仍是程式啟動時間（spec §9.3 最後一點、§14.3）：損毀當下才完成、寫不進 DB 的結果，重新抓回來時照常判定；
    /// 重建前已經通知過的由 `SessionNotifiedStore` 擋下，notified 清空了也不重發。各 repo 晚於程式啟動時間的界線
    /// 與重建前靜音中的 repo（重建的時間）記在 `recovery_baselines`，不因重建而提早。
    pub(super) fn reset_after_database_recovery(&self, st: &mut StepState) -> Result<()> {
        hook_scope!("ResetAfterDatabaseRecovery");
        // 一開始就讀牆鐘：測試在這裡對新的資料庫動手腳（擋住寫入、弄壞表），要在任何寫回之前。
        // 逐一對照 C# 清掉的 21 個集合與欄位；reruns、cancels、align_once、watched、overrides、account 不在裡面，各有自己的處理。
        todo!("MonitorEngine.State.cs:526-579")
    }

    /// 執行中重建資料庫（[`Self::reset_after_database_recovery`]）：記憶體裡已驗證的帳號寫回新的資料庫。
    /// 寫回失敗只回報（同 `write_back_pending_reruns`）：記憶體裡的帳號照常沿用，後面的寫回、重讀與重新排程照常做，監看不會因此停下。
    fn write_back_account(&self, account: Option<&AccountInfo>) {
        // catch：report_unexpected("寫回帳號")
        todo!("MonitorEngine.State.cs:585-600")
    }

    /// 執行中重建資料庫（[`Self::reset_after_database_recovery`]）：「完成時通知我」的標記寫回新的資料庫，重新啟動後才接得上。
    /// 寫回失敗只回報（同 `write_back_pending_reruns`）：記憶體裡的標記照常保留，後面的寫回、重讀與重新排程照常做，監看不會因此停下。
    fn write_back_watched(&self, run_ids: &HashSet<i64>) {
        // catch：整個迴圈一個（第一筆失敗就停）。report_unexpected("寫回完成時通知我的標記")
        todo!("MonitorEngine.State.cs:606-619")
    }

    /// 執行中重建資料庫（[`Self::reset_after_database_recovery`]）：重讀新的資料庫（[`Self::load_from_database`]）。
    /// 重讀失敗只回報（同 `write_back_pending_reruns`）：新的資料庫本來就是空的，讀到一半的狀態照留（push 權限不確定，處理下一次 repo 清單時再讀），
    /// 後面補回帳號與標記、重新排程照常做，監看不會因此停下。讀到損毀時 `report_unexpected` 記下來，下一次 `recover_database_if_needed` 再改名重建一次（spec §15）：
    /// 重建在步驟結尾時是下一個步驟開頭；重建在步驟開頭時是同一步結尾，這一步不送請求（`step_body`）。
    /// 連續重建已達 `REBUILDS_BEFORE_BACKOFF` 次時，下一次改排退避，等到重試的時間才再改名重建。
    fn reload_from_database(&self, st: &mut StepState) {
        // catch：report_unexpected("重讀快取資料庫")
        todo!("MonitorEngine.State.cs:628-638")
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
