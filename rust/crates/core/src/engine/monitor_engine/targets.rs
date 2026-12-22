//! 每種輪詢目標的處理：呼叫哪個端點、成功後寫哪些資料表、重新評估與重排哪些目標（MonitorEngine.Targets.cs）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::MonitorEngine;
use crate::Result;
use crate::cancel::Cancel;
use crate::data::RepoPermissionsUpdate;
use crate::engine::PollTarget;
use crate::engine::state::{PendingCompletion, RepoData, RepoListRound, StepState, Token};
use crate::github::{ApiOutcome, HttpCacheEntry, RepoPage};
use crate::models::{AccountInfo, RepoCategory, RepoInfo, RunAttemptRecord, RunInfo, RunState, WorkflowInfo};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tracking::KeyEvaluation;

/// 離線探測每次失敗間隔加倍（spec §6.4「從 30 秒起倍增到 300 秒」）。
const OFFLINE_PROBE_BACKOFF_FACTOR: f64 = 2.0;

/// 還不知道自己的 user id 時（不會發生：完整重抓一定在 E1 之後）用這個值，不會等於任何 owner.id。
const UNKNOWN_USER_ID: i64 = 0;

/// 第 1 次執行的 run_attempt：只有它的成功存 ETA 樣本（第二階段 spec §8.2）。
const FIRST_ATTEMPT: i32 = 1;

impl MonitorEngine {
    pub(super) async fn process_target(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        todo!("MonitorEngine.Targets.cs:25-37")
    }

    /// repo 已經被移除（例如連續兩輪不見）時是 `None`，它殘留的目標直接丟掉。
    fn try_get_repo(&self, st: &StepState, target: &PollTarget) -> Option<Arc<RepoInfo>> {
        st.repos.get(&target.repo_id?).cloned()
    }

    // ── E1、E10 ───────────────────────────────────────────────────

    /// E1：取得 token 後、重新檢查時、換 token 時驗證一次（spec §4.2 E1、§13.2）。
    pub(super) async fn verify_account(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        // try_mark_verified 有副作用：只在 200 時呼叫一次。
        todo!("MonitorEngine.Targets.cs:55-98")
    }

    /// 等驗證的 token 已經被拒、進入未登入：不再等驗證，改由定期重新檢查恢復（spec §13.2 第 3 點）。
    fn stop_verifying_rejected(&self, st: &mut StepState) {
        todo!("MonitorEngine.Targets.cs:101-106")
    }

    /// E1 遇到 401 以外的失敗（連線失敗、伺服器錯誤、處理時失敗）。
    ///
    /// 未登入時「重新檢查」拿回的仍是被拒的那一把 token：這次 E1 是手動按才送的單一請求（spec §13.2 第 3 點），
    /// 不退避重送，回到定期重新檢查（值改變才再用 E1 驗證）。其他情況（啟動時、換到的新 token）記住「還沒驗證」，
    /// 退避後再送，網路恢復時立即再送（handoff Task 10）。
    pub(super) fn on_verify_failed(&self, st: &mut StepState) {
        todo!("MonitorEngine.Targets.cs:114-127")
    }

    /// 驗證的狀態先改好再寫 DB：帳號寫不進 DB（例如磁碟滿、唯讀）時留在記憶體、照常開始輪詢，只寫 error.log，
    /// 不會因為還在等驗證而一直重送 E1（spec §15）。DB 損毀時由 `report_unexpected` 記下，步驟結尾改名重建時帳號會寫回新 DB。
    pub(super) fn on_account_verified(&self, st: &mut StepState, account: AccountInfo) -> Result<()> {
        // catch：只包 save_account。report_unexpected("寫入帳號")，之後的排程照常做
        todo!("MonitorEngine.Targets.cs:133-180")
    }

    /// 已登入、token 沒變時「重新檢查」的 E1（spec §13.2 第 3 點）：手動按才送的單一請求，不擋其他輪詢。
    /// 401 照 §13.2 處理（`call`）；限流時等暫停結束再送這一次；其他失敗不自動重送（spec §6.4 只影響這個請求）。
    pub(super) async fn recheck_account(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        todo!("MonitorEngine.Targets.cs:186-209")
    }

    pub(super) async fn startup_rate_limit(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        let (result, requests) = self
            .call(st, async |token: Token| self.api.get_rate_limit(token.as_deref(), cancel).await, None, cancel)
            .await?;
        if result.outcome == ApiOutcome::Ok {
            self.record_rate_limit(st, result.value.as_ref());
        }

        Ok(requests)
    }

    /// 離線時的 E10 探測：有任何回應就恢復（`observe` 會全量刷新），連線仍失敗就倍增間隔。
    async fn process_offline_probe(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        todo!("MonitorEngine.Targets.cs:223-238")
    }

    // ── E2 ────────────────────────────────────────────────────────

    /// push 探測（探測 A；需要時另有探測 B）：pushed_at 變動的 repo 立即輪詢（spec §5.3）。
    async fn process_probe(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        todo!("MonitorEngine.Targets.cs:243-266")
    }

    /// 探測只看第 1 頁：新的 repo id 立即分類、pushed_at 變動的重新分類並立即輪詢、名稱變了當成改名。
    /// 不在這一頁的 repo 不算消失（spec §5.4，消失只看完整重抓）。
    fn apply_probe_page(
        &self,
        st: &mut StepState,
        page: RepoPage,
        collaborator: bool,
        cache_entry: Option<HttpCacheEntry>,
    ) -> Result<()> {
        todo!("MonitorEngine.Targets.cs:272-286")
    }

    /// repo 清單回應的 permissions.push，交給 `upsert_repos` 和 repo、ETag 同一個交易寫入（第二階段 spec §4.1）。
    /// 還不知道帳號時不寫：權限的鍵是 (repo_id, user_id)。
    fn permissions_update(&self, can_push: HashMap<i64, Option<bool>>) -> Option<RepoPermissionsUpdate> {
        todo!("MonitorEngine.Targets.cs:292-293")
    }

    /// 清單 A 依 owner.id 分自己的／組織的；清單 B 已知是清單 A 的維持原類別，其他是協作（spec §5.1）。
    fn category_for(&self, st: &StepState, repo: &RepoInfo, collaborator: bool, me: Option<i64>) -> RepoCategory {
        todo!("MonitorEngine.Targets.cs:296-306")
    }

    /// 清單或探測裡看到的一個 repo（已寫入 DB）：新增、改名、push、其他欄位變動。
    fn apply_listed_repo(&self, st: &mut StepState, repo: RepoInfo) -> Result<()> {
        // `old != repo` 是整份內容的比較，repo.category 也算。
        todo!("MonitorEngine.Targets.cs:309-348")
    }

    /// 換了帳號之後類別變了（例如原本略過的協作 repo 變成自己的）：轉成監看是因為你的操作，回傳換帳號的時間當界線（spec §9.3「改設定」）。
    /// 類別只影響第 5 條（協作 repo），所以只算原本因為第 5 條略過的 repo；略過期間有 push（pushed_at 也變了）也一樣，
    /// 協作 repo 的略過不會因為 push 解除。其他略過原因（例如 push 解除的第 6 條）照原本的原因決定界線。
    ///
    /// 要在重新分類之前呼叫：看的是 `classes` 裡原本的分類。
    fn account_switch_for(&self, st: &StepState, old: &RepoInfo, repo: &RepoInfo) -> Option<DateTimeOffset> {
        todo!("MonitorEngine.Targets.cs:356-362")
    }

    /// 執行中第一次出現的 repo 是因為你的哪個操作才看得到：打開「包含協作 repo」（協作 repo）、換了帳號；
    /// 執行中重建資料庫之後重新看到的 repo 沿用重建前的界線（`recovery_baselines`）。有多個時取最晚的。
    fn operation_baseline_for(&self, st: &StepState, repo: &RepoInfo) -> Option<DateTimeOffset> {
        todo!("MonitorEngine.Targets.cs:368-373")
    }

    /// pushed_at 變動（spec §5.3）：重新分類；監看中的 repo 立即排 E4，並排入 E3 與 E7。
    /// 被第 7、8 條略過的 repo（沒有 workflow、workflow 都已停用）也立即重查 E3：新推上的 workflow 不必等每小時一次的重查。
    ///
    /// `switched_at`：同時因為換帳號而轉換（[`Self::account_switch_for`]）時是換帳號的時間：以你的操作重新分類、界線是那個時間
    /// （spec §9.3「改設定」），不是這次 push 的 pushed_at；push 該立即重查的目標照排。
    fn on_pushed(&self, st: &mut StepState, repo_id: i64, switched_at: Option<DateTimeOffset>) -> Result<()> {
        todo!("MonitorEngine.Targets.cs:383-423")
    }

    /// 完整重抓的一頁（spec §5.3）：只跟 Link 的 next，304 時用存下的 next 與項目 id（spec §4.1 分頁）。
    async fn process_repo_list(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        // round 在等回應的期間仍留在 st.round：request_repo_list 與 request_collaborator_list_once 會看它。
        // finish_round 一開始就把 st.round 清掉（失敗也是）。
        todo!("MonitorEngine.Targets.cs:426-494")
    }

    fn start_round(&self, st: &StepState) -> RepoListRound {
        todo!("MonitorEngine.Targets.cs:496-501")
    }

    /// 一輪結束：寫入（資料與 ETag 同一個交易）、改名、消失（連續兩輪才移除）、新 repo、重新分類（spec §5.2、§5.4）。
    fn finish_round(&self, st: &mut StepState, round: RepoListRound) -> Result<()> {
        todo!("MonitorEngine.Targets.cs:506-570")
    }

    /// 完整重抓後仍在、名稱沒變，E4／E3 卻回 404：標示可能沒有 Actions 權限，改成每 `NOT_FOUND_RETRY_INTERVAL` 重試（spec §5.4）。
    /// 改名的已經在 [`Self::handle_rename`] 用新名稱重送。`listed` 是這一輪清單裡看到的 repo id（改名的已經以新名稱合併進來）。
    ///
    /// 「仍在」要這一輪真的看到這個 id。沒看到時（可能被刪除，要連續兩輪不見才算；或分頁中途失敗、還不知道在不在）
    /// 不寫權限提示，只照 `NOT_FOUND_RETRY_INTERVAL` 重試：下一次仍 404 時會再排一次完整重抓確認，不會每一步都重送。
    /// 重試由接著的重新分類（`ensure_repo_targets` → `ensure_retry`）從 404 那次送出起算排入；
    /// 這段期間被靜音、略過或暫停的 repo 不會排，恢復時再照同一個規則排回去。
    fn resolve_pending_404(&self, st: &mut StepState, listed: &HashSet<i64>) -> Result<()> {
        todo!("MonitorEngine.Targets.cs:583-595")
    }

    /// 收到 repo 請求的 301 或 404：排入一次完整重抓（spec §5.3）；已經在重抓中就等這一輪的結果。
    pub(super) fn request_repo_list(&self, st: &mut StepState) {
        todo!("MonitorEngine.Targets.cs:598-604")
    }

    /// 改名（spec §5.4）：刪掉舊網址的快取，所有網址用新名稱重組並立即重送。
    fn handle_rename(&self, st: &mut StepState, repo_id: i64, old_full_name: &str) -> Result<()> {
        todo!("MonitorEngine.Targets.cs:607-635")
    }

    /// 連續兩輪不見：移出監看、從主清單移除並刪除本地 run 紀錄（spec §5.4）。靜音與強制納入保留在 DB。
    fn remove_repo(&self, st: &mut StepState, repo_id: i64) -> Result<()> {
        // repos 用 shift_remove。逐一對照 C# 清掉的集合；target_retries、overrides、watched、recovery_baselines 不清。
        todo!("MonitorEngine.Targets.cs:638-685")
    }

    fn forget_pull_request_seeds(&self, st: &mut StepState, repo_id: i64) {
        todo!("MonitorEngine.Targets.cs:687-693")
    }

    // ── E3 ────────────────────────────────────────────────────────

    /// workflow 清單（E3），也是 stale repo 的首次檢查（Q7）：寫入後重新分類；stale 檢查有 workflow 時再用 E4 看本地有沒有 90 天內的 run。
    async fn process_workflows(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        todo!("MonitorEngine.Targets.cs:700-769")
    }

    /// 暫停模式下第一次查到 workflow 清單、監看中的 repo：接著送一次 E4 與 E7，這次刷新才拿得到 runs 與 PR（spec §6.2、§6.6）。
    /// 暫停時不排任何週期性輪詢，這次 E3 只會來自全量刷新（F5 等）或你的操作，是排 E4 之前的前置檢查（有 workflow 才 E4，spec §5.3）；
    /// E4／E7 回來之後照暫停模式的規則不再排。等錯誤重試的目標不提前。
    fn refresh_after_first_workflow_check(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<()> {
        todo!("MonitorEngine.Targets.cs:776-787")
    }

    // ── E4、E6 ────────────────────────────────────────────────────

    /// 主要輪詢（E4 第 1 頁）。
    async fn process_runs(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        todo!("MonitorEngine.Targets.cs:792-845")
    }

    /// 單筆 run（E6）：完成（要重查的失敗 run 除外）或回 404 就停止；404 只標成已不存在，不觸發 §5.4。有操作後追蹤時（第二階段 spec §6.2）
    /// 每次回應（200、304）先判斷結束條件、再累計回應與判斷放棄，沒結束就照追蹤的間隔重排，已完成的 run 也一樣。
    async fn process_run_detail(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        todo!("MonitorEngine.Targets.cs:851-906")
    }

    // ── E7 ────────────────────────────────────────────────────────

    /// 開啟中 PR（E7）：403／404 只停這個 repo 的 PR 追蹤，E4 照常（spec §4.2 E7）。
    async fn process_pull_requests(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        todo!("MonitorEngine.Targets.cs:911-959")
    }

    /// E7 回 200 或 304 之後（本地的 PR 清單就是目前的清單）挑出要用 head_sha 補抓的 PR（spec §7.2），每個 head sha 只抓一次。
    ///
    /// 304 也要挑：排入的補抓被暫停、靜音或重新啟動移出排程之後，E7 帶 ETag 只會回 304，只看 200 就再也排不回去。
    /// 已經抓過的 sha 由 pr_seed 表擋下（重啟後也一樣）；等權限錯誤重試的補抓不提前。
    fn ensure_pull_request_seeds(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<()> {
        todo!("MonitorEngine.Targets.cs:968-993")
    }

    // ── 補抓 ──────────────────────────────────────────────────────

    /// 預設分支補抓（E5）：只留 head_repository.id == repo.id 且不是 pull_request 開頭事件的 run（spec §4.2 E5）；
    /// 查不到決定性結論時 `SEED_RECHECK` 後再查。補抓回來的結果照 §9.3 的時間界線判定：界線之前完成的只記 suppressed（spec §7.2）。
    async fn process_default_branch_seed(
        &self,
        st: &mut StepState,
        target: &PollTarget,
        cancel: &Cancel,
    ) -> Result<i32> {
        todo!("MonitorEngine.Targets.cs:1001-1035")
    }

    /// PR 分支補抓（E4 加 head_sha）：每個 head sha 只抓一次。本地原本沒有的失敗 run（pull_request 事件以外），時間界線不早於補抓排入的時間：
    /// 在那之前就完成的，是因為你開了 PR 才變成追蹤中，不發通知（spec §9.1「追蹤範圍本身的變動不會發通知」、handoff Task 12 Q12）；
    /// 排入之後才完成的照常判定。pull_request 事件的 run、成功（N2 不限追蹤範圍）與本地已經記過的 run 照 §9.3 的界線（spec §7.2）。
    async fn process_pull_request_seed(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        todo!("MonitorEngine.Targets.cs:1042-1071")
    }

    // ── run 的寫入與完成觀察 ──────────────────────────────────────

    /// 寫入一批 run（資料與快取項同一個交易），再做完成觀察（spec §9.1）：通知、ETA 樣本、取消「完成時通知我」。
    ///
    /// `new_run_baseline`：PR 分支補抓：本地原本沒有的失敗 run（pull_request 事件以外），時間界線不早於這個時間（補抓排入的時間）。
    /// 其他 run 與其他來源（含 E5）照 §9.3 的界線。
    ///
    /// 完成觀察在寫入之前判斷、寫入之後才規劃通知：寫入之後 attempt 已經是完成，之後的回應（304 或 200）都看不出這次完成，
    /// 所以這批觀察先放進 `pending_completions`，規劃到一半失敗時留著，下一次處理這個 repo 時再試，不會永久漏掉。
    fn apply_runs(
        &self,
        st: &mut StepState,
        repo: &Arc<RepoInfo>,
        page: Vec<RunInfo>,
        is_latest_page: bool,
        cache_entry: Option<&HttpCacheEntry>,
        new_run_baseline: Option<DateTimeOffset>,
    ) -> Result<()> {
        // 去重後的順序是每個 id 第一次出現的位置；同分（attempt 與 updated_at 都相同）留先出現的那一份。
        todo!("MonitorEngine.Targets.cs:1086-1165")
    }

    /// 立即重查這個 repo 的 PR 清單（spec §6.1、Q25）；PR 追蹤停用、不在監看或正在等錯誤重試時不排。
    fn request_pull_request_list(&self, st: &mut StepState, repo_id: i64) {
        todo!("MonitorEngine.Targets.cs:1171-1178")
    }

    /// 失敗的 pull_request 事件 run 第一次被看到時，本地的 PR 清單還沒有它的分支：這筆 run 是因為 PR 才產生的，
    /// 完成時 PR 一定已經開著，只是本地清單還沒更新（spec §6.1 這時會立即重查）。先等這次 E7 回來再判斷是否追蹤中，
    /// 否則 N1 會永久漏發（spec §9.1：之後 attempt 已經是完成，不會再被觀察到）。
    fn awaits_pull_request_list(
        &self,
        st: &StepState,
        repo: &RepoInfo,
        run: &RunInfo,
        state: &RunState,
        tracked: bool,
        data: &RepoData,
    ) -> bool {
        todo!("MonitorEngine.Targets.cs:1185-1192")
    }

    /// 這個 repo 的 E7 有了確定的結果（200、304、403／404）：等它的完成觀察可以規劃了。
    fn release_awaiting_pull_requests(&self, st: &mut StepState, repo_id: i64) {
        todo!("MonitorEngine.Targets.cs:1195-1205")
    }

    /// 做完這個 repo 排著的完成觀察：ETA 樣本、通知（spec §9.1～§9.3）、取消「完成時通知我」。
    /// 一筆一筆做、做完才移除：某一筆失敗時前面的不受影響，失敗的那筆留到下一次處理這個 repo 時再試。
    /// 重試不會重複通知：已經寫進 notified 的由去重鍵擋下（spec §9.2）。
    ///
    /// 等 E7 的觀察（[`Self::awaits_pull_request_list`]）留到 E7 有結果才做；E7 已經不在排程裡（暫停移除、不再監看、PR 追蹤停用）時
    /// 不再等，照現有資料判斷。等過的觀察用當下的追蹤鍵重新判斷是否追蹤中，時間界線仍是觀察當下決定的那一個。
    pub(super) fn plan_pending_completions(&self, st: &mut StepState, repo_id: i64) -> Result<()> {
        // 規劃途中（set_watched → ensure_run_details）不會改 pending_completions，但要先複製那一筆才拿得到 &mut st。
        todo!("MonitorEngine.Targets.cs:1216-1231")
    }

    /// 這個 repo 的 E7 還會送（已排入或正在處理）。
    fn pull_request_list_coming(&self, st: &StepState, repo_id: i64) -> bool {
        todo!("MonitorEngine.Targets.cs:1234-1238")
    }

    fn with_current_tracking(&self, st: &mut StepState, pending: PendingCompletion) -> Result<PendingCompletion> {
        todo!("MonitorEngine.Targets.cs:1240-1250")
    }

    fn plan_completion(&self, st: &mut StepState, pending: &PendingCompletion) -> Result<()> {
        todo!("MonitorEngine.Targets.cs:1252-1279")
    }

    /// 沒見過的 status／conclusion 寫一次 error.log（每個值只記一次，spec §7.1）。
    fn log_unknown_state(&self, st: &mut StepState, run: &RunInfo) {
        // 訊息裡的 null 印成空字串（C# 的字串插補）。
        todo!("MonitorEngine.Targets.cs:1285-1292")
    }

    /// `delay` 之後的單調時間戳。
    pub(super) fn future_timestamp(&self, delay: TimeSpan) -> i64 {
        // 經過 f64 秒數再捨去，同 C#：間隔乘過 k 之後不是整數秒，兩邊要捨到同一個 tick。
        self.time.timestamp() + (delay.total_seconds() * TimeSpan::TICKS_PER_SECOND as f64) as i64
    }
}

fn is_tracked_run(keys: &[KeyEvaluation], run_id: i64) -> bool {
    todo!("MonitorEngine.Targets.cs:1167-1168")
}

/// 這筆 run 本地最新的一次 attempt（同樣大時取第一筆）。
fn latest_attempt(data: &RepoData, run_id: i64) -> Option<&RunAttemptRecord> {
    todo!("MonitorEngine.Targets.cs:1281-1282")
}

/// workflow 名稱的退回規則（spec §10.5）：run.name → E3 的名稱 → path 的檔名。
pub(super) fn workflow_display_name(run: &RunInfo, workflows: &[WorkflowInfo]) -> String {
    todo!("MonitorEngine.Targets.cs:1295-1304")
}
