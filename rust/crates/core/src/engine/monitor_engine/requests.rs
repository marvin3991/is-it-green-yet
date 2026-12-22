//! 送出請求、401 流程、全域的回應處理（額度、限流、離線、5xx、版本），以及排程的間隔與優先序（MonitorEngine.Requests.cs）。

use std::sync::Arc;

use super::{MonitorEngine, is_stopping};
use crate::Result;
use crate::cancel::Cancel;
use crate::engine::PollTarget;
use crate::engine::state::{Outcome, PauseText, SentWith, StepState, Token};
use crate::error::attempt_async;
use crate::github::{ApiResult, RateLimitKind, RateLimitSnapshot};
use crate::models::RepoInfo;
use crate::polling::RequestPriority;
use crate::time::{DateTimeOffset, TimeSpan};

/// 連線層錯誤沒有狀態碼，`GitHubClient` 記成 0（不合法的網址也是 0，代表請求根本沒有送出）。
pub(super) const NO_RESPONSE: i32 = 0;

/// x-ratelimit-resource 的主額度（spec §6.4 只看 core）。
const CORE_RESOURCE: &str = "core";

// ── 送出 ──────────────────────────────────────────────────────────
impl MonitorEngine {
    /// 依序：版本錯誤或睡眠中不送 → 離線時只送 E10 探測 → 需要驗證就送 E1 → 未登入不送 → 啟動時的 E10 →
    /// 已登入時「重新檢查」的 E1 → 到期的檢查新版本 → 一個到期的輪詢目標。
    /// 送出前在同一個鎖裡問節流器、記下送出（spec §6.3）；有使用者操作在等節流器時讓它先送。
    pub(super) async fn send_next(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        // catch：只包 verify_account 那一次（取消照常往外傳）。report_unexpected("驗證帳號")，
        // 還在等驗證就 on_verify_failed，回 1。其他目標的錯誤在 run_target 裡攔。
        todo!("MonitorEngine.Requests.cs:67-170")
    }

    /// 節流器放行、沒有使用者操作在等、`take` 也拿到東西時，記下送出並回 `true`。
    /// `take` 在節流器的鎖裡、而且只在其他條件都成立時才呼叫（從排程取出目標）。
    pub(super) fn try_reserve(&self, take: impl FnOnce() -> bool) -> bool {
        todo!("MonitorEngine.Requests.cs:173-185")
    }

    /// 401 換到新 token 後的重送：節流器放行時記下送出並回 `true`（同一個鎖裡，spec §6.3）。
    /// 請求已經送到一半，不讓給等待中的使用者操作；兩者照節流器的視窗各自放行。
    fn try_reserve_retry(&self) -> bool {
        todo!("MonitorEngine.Requests.cs:189-201")
    }

    /// 處理一個目標；任何錯誤都寫 error.log，該目標依錯誤退避後重排，迴圈繼續（spec §15）。
    ///
    /// 處理完之後補做這個 repo 上一次沒做完的完成觀察（見 `plan_pending_completions`）。
    /// 不論結果（成功、304 或錯誤），都從進行中的命令列刷新的這一批移除（第二階段 spec §10.5 第 4 點）；
    /// 完整重抓例外：同一個目標接著排下一頁，這一輪結束才算處理完。
    async fn run_target(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        // catch：process_target 加 plan_pending_completions（取消照常往外傳）。
        // report_unexpected("處理輪詢目標 " + 種類)，reschedule_after_unexpected，回 1
        // finally：current 清成 None、從 cli_refresh 移除（取消與失敗時也要）。
        todo!("MonitorEngine.Requests.cs:209-242")
    }

    /// 送出一次請求；收到 401 時依 spec §13.2 重新取得 token，值改變才用新值重送一次，重送仍 401 就進入未登入。
    /// 回傳結果與實際送出的請求數（1 或 2）。
    ///
    /// `request` 是送出一次請求的函式，參數是這次要用的 token；最多呼叫兩次。
    ///
    /// 重送也要經過節流器（spec §6.3 任何 60 秒視窗內的每個請求都算、§6.4 全域暫停期間所有請求都不送）。
    /// 不放行時不在步驟裡等（指令、快照不能卡住）：這次只回 401，呼叫端把目標排成現在到期，之後放行時才用新 token 送出；
    /// 那一次就是「重送」，仍 401 時直接進入未登入，不再重取（`deferred_retry_token`）。
    pub(super) async fn call<T, F>(
        &self,
        st: &mut StepState,
        request: impl Fn(Token) -> F,
        repo_id: Option<i64>,
        cancel: &Cancel,
    ) -> Result<(ApiResult<T>, i32)>
    where
        F: Future<Output = Result<ApiResult<T>>>,
    {
        todo!("MonitorEngine.Requests.cs:253-304")
    }

    /// 收到 401 就記一筆（兩條工作都會呼叫，spec §3.1）：之前送出的 E1 回來時用它判斷那次成功還算不算數。
    /// `token` 是收到 401 的那個請求送出時用的 token。
    pub(super) fn note_if_unauthorized<T>(&self, result: &ApiResult<T>, token: Option<&Arc<str>>) {
        todo!("MonitorEngine.Requests.cs:308-323")
    }

    /// 到目前為止收到過幾次 401；送出 E1 之前記下。
    pub(super) fn unauthorized_seen(&self) -> i64 {
        self.shared.verify.lock().seen
    }

    /// 用 `sent` 的 token 送出的 E1 回 200：送出之後兩條工作都沒有再用這一把 token 收到 401、目前的 token 也仍是那一把，才標成已驗證。
    /// E1 還在路上時 token 被撤銷，另一條工作先收到 401、重取又拿回同一把而進入未登入時，這次成功不能把狀態改回 Ok，
    /// 否則會接著用被拒的 token 送出（spec §13.2）。比對與標記在同一個鎖裡，和記下 401 不會交錯。
    /// 送出之後才回來的其他 token 的 401（例如換 token 之前送出的使用者操作）不否定這一把：從未登入換到新 token 時，
    /// 那種 401 不能讓這次成功不算數，否則拿著有效的 token 卻停在未登入（spec §13.2 第 3 點「成功就恢復輪詢」）。
    pub(super) fn try_mark_verified(&self, sent: &SentWith) -> bool {
        todo!("MonitorEngine.Requests.cs:341-350")
    }

    /// `GitHubClient` 照 301 的 Location 重送時，一次呼叫實際送出兩個 api.github.com 請求：補記一筆進每分鐘的視窗（spec §6.3 每個請求都算）。
    ///
    /// 轉址是在 `GitHubClient` 裡跟隨的，送出前沒辦法先問節流器，所以視窗剛好滿的時候可能多出這一個；之後的請求照補記後的數量等待。
    /// 連續多次轉址（最多 `MAX_REDIRECTS`）也只補記一筆：[`ApiResult`] 只帶最後的位置。
    pub(super) fn record_followed_redirect<T>(&self, result: &ApiResult<T>) {
        todo!("MonitorEngine.Requests.cs:359-368")
    }

    /// 要用目前的 token 重送一次時回 `true`。
    pub(super) async fn on_unauthorized(&self, rejected_token: Option<&Arc<str>>, cancel: &Cancel) -> Result<bool> {
        match attempt_async(self.auth.on_unauthorized(rejected_token.map(AsRef::as_ref), cancel)).await {
            Err(error) if !is_stopping(&error, cancel) => {
                // AuthManager 已經進入未登入；只記下錯誤。
                self.report_unexpected("重新取得 token", &error);
                Ok(false)
            }
            result => result,
        }
    }

    /// 用新 token 重送仍收到 401（spec §13.2 第 2 點）：不再重取 token，直接進入未登入；
    /// 恢復交給定期重新檢查（值改變才用 E1 驗證一次）與「重新檢查」按鈕。
    pub(super) async fn refuse_token(&self, rejected_token: Option<&Arc<str>>, cancel: &Cancel) -> Result<()> {
        match attempt_async(self.auth.refuse(rejected_token.map(AsRef::as_ref), cancel)).await {
            Err(error) if !is_stopping(&error, cancel) => {
                self.report_unexpected("進入未登入", &error);
                Ok(())
            }
            result => result,
        }
    }
}

// ── 全域的回應處理 ────────────────────────────────────────────────
impl MonitorEngine {
    /// 每個輪詢回應都要做的全域處理：離線判定、5xx 角標、額度、最後更新時間、Deprecation、SSO、限流、版本錯誤、
    /// §6.4 第 5 列（60 秒內 3 個 repo 無法分類的 403），以及 token 的 scope（第二階段 spec §4.1）。
    /// `token` 是這個請求送出時用的 token。
    fn observe<T>(
        &self,
        st: &mut StepState,
        result: &ApiResult<T>,
        repo_id: Option<i64>,
        token: Option<&Arc<str>>,
    ) -> Result<()> {
        // 只有 2xx 或 304 打斷「連續 5xx」（spec §6.4）；4xx、限流、版本錯誤既不累加也不歸零。
        todo!("MonitorEngine.Requests.cs:421-487")
    }

    /// 全域暫停（spec §6.4 第 1、2 列）：主額度用 reset − Date；有 retry-after 依它；都沒有時依次級限流的退避等級。
    /// 輪詢與使用者操作都可能呼叫。
    pub(super) fn apply_rate_limit(
        &self,
        kind: Option<RateLimitKind>,
        retry_wait: Option<TimeSpan>,
        has_retry_after: bool,
    ) {
        // api.log 的原因："primary rate limit"、"secondary rate limit"
        todo!("MonitorEngine.Requests.cs:493-520")
    }

    /// §6.4 第 5 列：可能是沒寫明的次級限流，全域暫停 `MIN_RATE_LIMIT_WAIT` 一次（不倍增），寫 error.log（Q23）。
    fn apply_forbidden_burst(&self) {
        todo!("MonitorEngine.Requests.cs:523-528")
    }

    /// 暫停、橫幅與 api.log 的註記都在 `banners` 的鎖裡：使用者操作可能在另一條工作上同時呼叫，
    /// 不能和 [`Self::note_pause_ended`] 交錯成「仍在暫停中卻寫了 resumed、橫幅也被清掉」。
    /// 橫幅的文字用目前設定的語言；`text` 留著，換語言時重建（`apply_language`）。
    fn pause_all(&self, wait: TimeSpan, reason: &str, text: PauseText) {
        // 上限 MAX_RATE_LIMIT_WAIT。until 用牆鐘加上節流器的剩餘時間；已經有更長的暫停時保留原本的。
        // api.log："paused until 2026-10-24T10:05:00+08:00 (primary rate limit)"，本地時間，帶時差。
        todo!("MonitorEngine.Requests.cs:535-561")
    }

    /// 全域暫停結束時在 api.log 記一行（spec §14.4）。
    /// 在鎖裡確認暫停真的結束了才清掉橫幅、寫 resumed（見 [`Self::pause_all`]）。
    pub(super) fn note_pause_ended(&self) {
        todo!("MonitorEngine.Requests.cs:565-579")
    }

    fn enter_version_error(&self, status_code: i32) {
        // 400／410：停止所有輪詢，等你更新程式（spec §4.1）。
        todo!("MonitorEngine.Requests.cs:581-592")
    }

    pub(super) fn notice_deprecated(&self, st: &mut StepState) {
        todo!("MonitorEngine.Requests.cs:594-604")
    }

    /// X-GitHub-SSO：spec §4.4 要一次性提示，但沒有對應的橫幅種類，只寫 error.log 一次。
    fn notice_sso(&self, st: &mut StepState, value: &str) {
        todo!("MonitorEngine.Requests.cs:607-616")
    }

    fn enter_offline(&self, st: &mut StepState) {
        // 離線：停止所有輪詢，改用 E10 探測，從 OFFLINE_PROBE_INITIAL 起倍增到 OFFLINE_PROBE_MAX（spec §6.4）。
        todo!("MonitorEngine.Requests.cs:618-623")
    }

    fn on_back_online(&self, st: &mut StepState) -> Result<()> {
        todo!("MonitorEngine.Requests.cs:625-631")
    }

    /// core 額度：最近一次的快照給摘要列，`QUOTA_SAMPLE_WINDOW` 內的樣本給低額度倍率 k。
    pub(super) fn record_rate_limit(&self, st: &mut StepState, snapshot: Option<&RateLimitSnapshot>) {
        todo!("MonitorEngine.Requests.cs:634-646")
    }

    /// 低額度拉長倍率 k（spec §6.4）：`QUOTA_SAMPLE_WINDOW` 內、和最新樣本同一個 reset 視窗的最小 remaining ÷ limit。
    pub(super) fn stretch(&self, st: &mut StepState) -> f64 {
        // 同樣小的取最早的那一筆（MinBy 回第一個；Rust 的 min_by_key 也是），它的 limit 才是分母。
        todo!("MonitorEngine.Requests.cs:649-661")
    }

    /// 本地時間的 `HH:mm`。
    pub(super) fn local_time(&self, utc: DateTimeOffset) -> String {
        crate::engine::engine_text::short_time(self.time.to_local(utc))
    }
}

// ── 排程 ──────────────────────────────────────────────────────────
impl MonitorEngine {
    /// 排到 `delay` 之後，記下這次的間隔（錯誤退避的「上次間隔」）；不是退避排的就不再算在錯誤退避中。
    pub(super) fn schedule(&self, st: &mut StepState, target: &PollTarget, delay: TimeSpan) -> Result<()> {
        todo!("MonitorEngine.Requests.cs:666-671")
    }

    /// 正常間隔改變（切換固定刷新秒數、標記完成時通知我）時，重排正在錯誤退避中的目標（spec §6.4）：
    /// 從上一次送出起算 max(新的正常間隔, 退避後的間隔)，不改「上次間隔」，退避等級不因此重設；成功一次才恢復正常間隔。
    /// 這個目標正在錯誤退避、已經照上面的規則重排時回 `true`。
    pub(super) fn reschedule_backoff(&self, st: &mut StepState, target: &PollTarget, normal: TimeSpan) -> Result<bool> {
        todo!("MonitorEngine.Requests.cs:678-688")
    }

    /// 被移出排程（暫停、靜音、重新分類）的目標排回去時，正在 5xx 等錯誤退避中的照退避排（同 [`Self::reschedule_backoff`]）：
    /// 不立即重送，退避等級也不重設（spec §6.4）。暫停模式下沒有正常間隔的目標只照退避後的間隔。
    /// 這個目標正在錯誤退避、已經重排時回 `true`；否則由呼叫端照原本的規則排。
    pub(super) fn restore_backoff(&self, st: &mut StepState, target: &PollTarget) -> Result<bool> {
        todo!("MonitorEngine.Requests.cs:695-696")
    }

    /// 週期性重排；暫停模式（間隔是 `None`）時不排。
    pub(super) fn reschedule(&self, st: &mut StepState, target: &PollTarget, interval: Option<TimeSpan>) -> Result<()> {
        todo!("MonitorEngine.Requests.cs:699-709")
    }

    /// spec §6.3 的基本優先序。
    pub(super) fn priority_of(&self, st: &mut StepState, target: &PollTarget) -> Result<RequestPriority> {
        todo!("MonitorEngine.Requests.cs:712-719")
    }

    pub(super) fn runs_priority(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<RequestPriority> {
        todo!("MonitorEngine.Requests.cs:721")
    }

    /// 這個目標正常（沒有錯誤時）的間隔；暫停模式下的週期性目標回 `None`。
    pub(super) fn normal_interval(&self, st: &mut StepState, target: &PollTarget) -> Result<Option<TimeSpan>> {
        // 還沒抓完過的完整清單、還沒查過的 workflow 清單：失敗後的重試用安靜間隔的上限，第一次載入不必為一次 5xx 等一小時。
        // repo 已經不在時，Runs、RunDetail、PullRequests 也落到最後一項（一次性目標的重試）。
        todo!("MonitorEngine.Requests.cs:724-747")
    }

    /// spec §6.2 的間隔公式；回應帶 x-poll-interval 時取兩者較大（spec §4.1）。
    pub(super) fn runs_interval(
        &self,
        st: &mut StepState,
        repo: &Arc<RepoInfo>,
        poll_interval: Option<TimeSpan>,
    ) -> Result<Option<TimeSpan>> {
        todo!("MonitorEngine.Requests.cs:750-761")
    }

    /// repoRunning（spec §6.2）：最近一次 E4 第 1 頁裡的 run，加上追蹤中（各鍵的 latest）或被標記的 run，
    /// 有任何一筆是「未完成」類別。等待核准不算。
    fn repo_running(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<bool> {
        todo!("MonitorEngine.Requests.cs:771-779")
    }

    /// E6：追蹤中或被標記的用所屬 repo 的間隔，其他用 `QUIET_MAX`（spec §6.1）。有操作後追蹤的 run 照第二階段 spec §6.2 的表
    /// （`post_action_interval`，不看自動更新模式）；它同時也是 P1 的對象（本地未完成、不在第 1 頁）時取兩者較短的。
    /// 不是 P1 的對象、只因為算成失敗而重查的（`failing_recheck_candidates`）用 `FAILING_RUN_RECHECK`，暫停自動更新時不排；
    /// 同時有操作後追蹤時取兩者較短的。
    pub(super) fn run_detail_interval(
        &self,
        st: &mut StepState,
        repo: &Arc<RepoInfo>,
        run_id: i64,
    ) -> Result<Option<TimeSpan>> {
        todo!("MonitorEngine.Requests.cs:787-811")
    }

    /// 有 PR 鍵處於 failing 或 keyPending 時 `PULL_LIST_TTL_ACTIVE`，否則 `PULL_LIST_TTL`（Q25）。
    fn pull_list_ttl(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<TimeSpan> {
        todo!("MonitorEngine.Requests.cs:814-817")
    }

    // ── 錯誤 ──────────────────────────────────────────────────────

    /// 單一目標失敗後的重排（spec §6.4）：限流與 401 等全域狀態恢復後再送；權限錯誤每 `PERMISSION_RETRY_INTERVAL`；
    /// 5xx、422、JSON 錯誤等只讓這個目標退避（不短於正常間隔，上限 `REPO_ERROR_BACKOFF_MAX` × k），並寫 error.log。
    pub(super) fn handle_failure(&self, st: &mut StepState, target: &PollTarget, outcome: &Outcome) -> Result<()> {
        // normal_interval 在分支之前就算好：它可能讀 DB 失敗，順序要一樣。
        todo!("MonitorEngine.Requests.cs:825-893")
    }

    fn backoff(&self, st: &mut StepState, target: &PollTarget, normal: Option<TimeSpan>) -> Result<()> {
        todo!("MonitorEngine.Requests.cs:895-906")
    }

    /// 處理過程失敗：當成單一目標的錯誤退避（spec §15「Engine 每一輪各自 try/catch」）。
    fn reschedule_after_unexpected(&self, st: &mut StepState, target: &PollTarget) {
        // catch：整個方法。report_unexpected("重排輪詢目標 " + 種類)
        todo!("MonitorEngine.Requests.cs:909-931")
    }
}

/// 回應帶 x-poll-interval 時，該目標下次間隔取 max(自己的間隔, 標頭的值)（spec §4.1）；暫停模式（`None`）維持不排。
pub(super) fn with_poll_interval(interval: Option<TimeSpan>, poll_interval: Option<TimeSpan>) -> Option<TimeSpan> {
    interval.map(|value| poll_interval.map_or(value, |header| header.max(value)))
}
