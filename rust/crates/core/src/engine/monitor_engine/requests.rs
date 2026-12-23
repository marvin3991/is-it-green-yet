//! 送出請求、401 流程、全域的回應處理（額度、限流、離線、5xx、版本），以及排程的間隔與優先序（MonitorEngine.Requests.cs）。

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::post_action::shorter;
use super::repos::{clamp, run_detail_candidates};
use super::{MonitorEngine, is_stopping};
use crate::auth::AuthStatus;
use crate::cancel::Cancel;
use crate::engine::state::{
    LanguageText, NoticeKind, OFFLINE_PROBE_TARGET, Outcome, PauseBanner, PauseText, QuotaSample, REPO_LIST_TARGET,
    SentWith, StepState, Token,
};
use crate::engine::{BannerInfo, PollTarget, TargetKind, engine_text};
use crate::error::{attempt, attempt_async};
use crate::github::{ApiOutcome, ApiResult, GitHubClient, RateLimitKind, RateLimitSnapshot};
use crate::models::{RepoInfo, RunCategory};
use crate::polling::{RequestPriority, error_backoff, last_activity, periodic, repo_runs_interval, stretch_factor};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tracking::{KeyKind, category_of};
use crate::{Result, is_blank, tuning};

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
        if self.version_error() || st.suspended {
            return Ok(0);
        }

        if self.offline.is_offline() {
            if !self.try_reserve(|| st.scheduler.try_take_if_due(&OFFLINE_PROBE_TARGET)) {
                return Ok(0);
            }

            return self.run_target(st, &OFFLINE_PROBE_TARGET, cancel).await;
        }

        if st.needs_verify {
            // 等驗證期間 token 不見了（重新檢查或使用者操作收到 401 時重新取得 token 卻拿不到）：不送不帶憑證的 E1。
            if self.auth.token().is_none() {
                self.abandon_verify(st);
                return Ok(0);
            }

            if st.verify_at.is_some_and(|at| self.time.elapsed_since(at) < TimeSpan::ZERO) {
                return Ok(0);
            }

            if !self.try_reserve(|| true) {
                return Ok(0);
            }

            return match attempt_async(self.verify_account(st, cancel)).await {
                Err(error) if !is_stopping(&error, cancel) => {
                    // 處理 E1 時失敗（例如送出前讀 http_cache 失敗）：和 E1 的連線失敗一樣退避後再送（spec §15 每一輪各自 try/catch、§6.4），
                    // 不會因為還在等驗證就不等待、每一步都重試並寫一筆 error.log。
                    self.report_unexpected("驗證帳號", &error);
                    if st.needs_verify {
                        self.on_verify_failed(st);
                    }

                    Ok(1)
                }
                result => result,
            };
        }

        if self.auth.status() != AuthStatus::Ok {
            return Ok(0);
        }

        if st.startup_rate_limit_pending {
            if !self.try_reserve(|| true) {
                return Ok(0);
            }

            st.startup_rate_limit_pending = false;
            return self.startup_rate_limit(st, cancel).await;
        }

        if st.recheck_pending {
            if !self.try_reserve(|| true) {
                return Ok(0);
            }

            st.recheck_pending = false;
            return self.recheck_account(st, cancel).await;
        }

        if self.update_check_ready(st) {
            if !self.try_reserve(|| true) {
                return Ok(0);
            }

            st.update_check_pending = false;
            return self.send_update_check(st, cancel).await;
        }

        let mut next = None;
        self.try_reserve(|| {
            next = st.scheduler.take_next_due();
            next.is_some()
        });
        match next {
            Some(target) => self.run_target(st, &target, cancel).await,
            None => Ok(0),
        }
    }

    /// 節流器放行、沒有使用者操作在等、`take` 也拿到東西時，記下送出並回 `true`。
    /// `take` 在節流器的鎖裡、而且只在其他條件都成立時才呼叫（從排程取出目標）。
    pub(super) fn try_reserve(&self, take: impl FnOnce() -> bool) -> bool {
        let _gate = self.shared.throttle_gate.lock();
        if self.shared.user_waiting.load(Ordering::Acquire) > 0
            || self.throttle.time_until_allowed().is_some()
            || !take()
        {
            return false;
        }

        self.throttle.record_sent();
        true
    }

    /// 401 換到新 token 後的重送：節流器放行時記下送出並回 `true`（同一個鎖裡，spec §6.3）。
    /// 請求已經送到一半，不讓給等待中的使用者操作；兩者照節流器的視窗各自放行。
    fn try_reserve_retry(&self) -> bool {
        let _gate = self.shared.throttle_gate.lock();
        if self.throttle.time_until_allowed().is_some() {
            return false;
        }

        self.throttle.record_sent();
        true
    }

    /// 處理一個目標；任何錯誤都寫 error.log，該目標依錯誤退避後重排，迴圈繼續（spec §15）。
    ///
    /// 處理完之後補做這個 repo 上一次沒做完的完成觀察（見 `plan_pending_completions`）。
    /// 不論結果（成功、304 或錯誤），都從進行中的命令列刷新的這一批移除（第二階段 spec §10.5 第 4 點）；
    /// 完整重抓例外：同一個目標接著排下一頁，這一輪結束才算處理完。
    async fn run_target(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        st.current = Some(target.clone());
        st.last_sent.insert(target.clone(), self.time.timestamp());
        st.unanswered.remove(target);
        let processed = attempt_async(async {
            let sent = self.process_target(st, target, cancel).await?;
            if let Some(repo_id) = target.repo_id {
                self.plan_pending_completions(st, repo_id)?;
            }

            Ok(sent)
        })
        .await;
        let result = match processed {
            // 再包一層：下面的收尾連這裡失敗時也要做。
            Err(error) if !is_stopping(&error, cancel) => attempt(|| {
                self.report_unexpected(&format!("處理輪詢目標 {}", target.kind.name()), &error);
                self.reschedule_after_unexpected(st, target);
                Ok(1)
            }),
            processed => processed,
        };

        st.current = None;
        if (*target != REPO_LIST_TARGET || st.round.is_none())
            && let Some(refresh) = &mut st.cli_refresh
        {
            refresh.remaining.remove(target);
        }
        result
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
        let token = self.auth.token();
        st.last_call_sent = SentWith { token: token.clone(), unauthorized_seen: self.unauthorized_seen() };
        let result = request(token.clone()).await?;
        self.record_followed_redirect(&result);
        self.observe(st, &result, repo_id, token.as_ref())?;
        self.note_if_unauthorized(&result, token.as_ref());

        // 延後的重送有了 HTTP 回應（連線失敗不算，下一次送出仍是那一次重送）。
        let deferred_retry = token.is_some() && token == st.deferred_retry_token;
        if deferred_retry && result.status_code != NO_RESPONSE {
            st.deferred_retry_token = None;
        }

        if result.outcome != ApiOutcome::Unauthorized {
            return Ok((result, 1));
        }

        if deferred_retry {
            self.refuse_token(token.as_ref(), cancel).await?;
            return Ok((result, 1));
        }

        if !self.on_unauthorized(token.as_ref(), cancel).await? {
            return Ok((result, 1));
        }

        let retry_token = self.auth.token();
        if !self.try_reserve_retry() {
            st.deferred_retry_token = retry_token;
            return Ok((result, 1));
        }

        st.last_call_sent = SentWith { token: retry_token.clone(), unauthorized_seen: self.unauthorized_seen() };
        let retry = request(retry_token.clone()).await?;
        self.record_followed_redirect(&retry);
        self.observe(st, &retry, repo_id, retry_token.as_ref())?;
        self.note_if_unauthorized(&retry, retry_token.as_ref());
        if retry.outcome == ApiOutcome::Unauthorized {
            self.refuse_token(retry_token.as_ref(), cancel).await?;
        }

        Ok((retry, 2))
    }

    /// 收到 401 就記一筆（兩條工作都會呼叫，spec §3.1）：之前送出的 E1 回來時用它判斷那次成功還算不算數。
    /// `token` 是收到 401 的那個請求送出時用的 token。
    pub(super) fn note_if_unauthorized<T>(&self, result: &ApiResult<T>, token: Option<&Arc<str>>) {
        if result.outcome != ApiOutcome::Unauthorized {
            return;
        }

        let mut verify = self.shared.verify.lock();
        verify.seen += 1;
        if let Some(token) = token {
            let seen = verify.seen;
            verify.at.insert(Arc::clone(token), seen);
        }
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
        let verify = self.shared.verify.lock();
        let rejected_since_sent =
            sent.token.as_ref().and_then(|token| verify.at.get(token)).is_some_and(|at| *at > sent.unauthorized_seen);
        !rejected_since_sent && self.auth.mark_verified(sent.token.as_deref())
    }

    /// `GitHubClient` 照 301 的 Location 重送時，一次呼叫實際送出兩個 api.github.com 請求：補記一筆進每分鐘的視窗（spec §6.3 每個請求都算）。
    ///
    /// 轉址是在 `GitHubClient` 裡跟隨的，送出前沒辦法先問節流器，所以視窗剛好滿的時候可能多出這一個；之後的請求照補記後的數量等待。
    /// 連續多次轉址（最多 `MAX_REDIRECTS`）也只補記一筆：[`ApiResult`] 只帶最後的位置。
    pub(super) fn record_followed_redirect<T>(&self, result: &ApiResult<T>) {
        if result.moved_to.as_ref().is_some_and(GitHubClient::is_api_host) {
            let _gate = self.shared.throttle_gate.lock();
            self.throttle.record_sent();
        }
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
        self.record_scopes(result, token);
        if result.outcome == ApiOutcome::NetworkError {
            if self.offline.on_network_error() {
                self.enter_offline(st);
            }

            return Ok(());
        }

        if result.outcome == ApiOutcome::OtherError && result.status_code == NO_RESPONSE {
            // 網址不合法，請求根本沒有送出。
            return Ok(());
        }

        let was_offline = self.offline.is_offline();
        self.offline.on_success();
        if was_offline {
            self.on_back_online(st)?;
        }

        // 只有 2xx 或 304 打斷「連續 5xx」（spec §6.4）；4xx、限流、版本錯誤既不累加也不歸零。
        if result.outcome == ApiOutcome::ServerError {
            self.server_errors.on_server_error();
        } else if result.is_success() {
            self.server_errors.on_other_response();
        }

        self.record_rate_limit(st, result.rate_limit.as_ref());
        if result.is_success() {
            st.last_success_utc = Some(self.time.utc_now());
        }

        if result.deprecated {
            self.notice_deprecated(st);
        }

        if let Some(sso) = result.sso.as_deref().filter(|sso| !is_blank(sso)) {
            self.notice_sso(st, sso);
        }

        match result.outcome {
            ApiOutcome::RateLimited => {
                self.apply_rate_limit(result.limit_kind, result.retry_wait, result.has_retry_after);
            }
            ApiOutcome::VersionError => self.enter_version_error(result.status_code),
            ApiOutcome::Forbidden
                if !result.insufficient_permission && repo_id.is_some_and(|id| self.forbidden_burst.record(id)) =>
            {
                self.apply_forbidden_burst();
            }
            _ => {}
        }
        Ok(())
    }

    /// 全域暫停（spec §6.4 第 1、2 列）：主額度用 reset − Date；有 retry-after 依它；都沒有時依次級限流的退避等級。
    /// 輪詢與使用者操作都可能呼叫。
    pub(super) fn apply_rate_limit(
        &self,
        kind: Option<RateLimitKind>,
        retry_wait: Option<TimeSpan>,
        has_retry_after: bool,
    ) {
        let (wait, text) = if kind == Some(RateLimitKind::Primary) {
            (retry_wait.unwrap_or(tuning::MIN_RATE_LIMIT_WAIT), PauseText::PrimaryLimit)
        } else if let Some(given) = retry_wait.filter(|_| has_retry_after) {
            (given, PauseText::SecondaryLimitWithRetryAfter)
        } else {
            let wait = self.secondary.on_limited();
            let level = self.secondary.level();
            let persistent = self.secondary.persistent();
            (wait, PauseText::SecondaryLimitWithoutRetryAfter { level, persistent })
        };

        let reason = if kind == Some(RateLimitKind::Primary) { "primary rate limit" } else { "secondary rate limit" };
        self.pause_all(wait, reason, text);
    }

    /// §6.4 第 5 列：可能是沒寫明的次級限流，全域暫停 `MIN_RATE_LIMIT_WAIT` 一次（不倍增），寫 error.log（Q23）。
    fn apply_forbidden_burst(&self) {
        self.deps.error_log.write_message("全域暫停", &engine_text::forbidden_burst_log());
        self.pause_all(tuning::MIN_RATE_LIMIT_WAIT, "forbidden burst", PauseText::ForbiddenBurst);
    }

    /// 暫停、橫幅與 api.log 的註記都在 `banners` 的鎖裡：使用者操作可能在另一條工作上同時呼叫，
    /// 不能和 [`Self::note_pause_ended`] 交錯成「仍在暫停中卻寫了 resumed、橫幅也被清掉」。
    /// 橫幅的文字用目前設定的語言；`text` 留著，換語言時重建（`apply_language`）。
    fn pause_all(&self, wait: TimeSpan, reason: &str, text: PauseText) {
        // 防禦：reset 或 retry-after 異常大時，暫停可達數十年，App 內又解除不了，只能重新啟動。全部的暫停都經過這裡。
        let wait = if wait > tuning::MAX_RATE_LIMIT_WAIT {
            let message = engine_text::rate_limit_wait_capped_log(wait, reason);
            self.deps.error_log.write_message("全域暫停", &message);
            tuning::MAX_RATE_LIMIT_WAIT
        } else {
            wait
        };

        let mut banners = self.shared.banners.lock();
        self.throttle.pause_for(wait, reason);

        // 已經有更長的暫停時保留原本的（RequestThrottle::pause_for 的規則），橫幅也跟著保留。
        let remaining = self.throttle.pause_remaining().unwrap_or(wait);
        let until = self.time.utc_now() + remaining;
        if banners.pause.as_ref().is_none_or(|pause| remaining <= wait || pause.until < until) {
            let banner_text = text.format(&self.local_time(until), self.language());
            let banner = BannerInfo::new(text.banner_kind(), banner_text, Some(until));
            banners.pause = Some(PauseBanner { banner, until, text });
        }

        self.deps.api_log.note(&format!("paused until {} ({reason})", pause_note_time(self.time.to_local(until))));
        banners.pause_noted = true;
    }

    /// 全域暫停結束時在 api.log 記一行（spec §14.4）。
    /// 在鎖裡確認暫停真的結束了才清掉橫幅、寫 resumed（見 [`Self::pause_all`]）。
    pub(super) fn note_pause_ended(&self) {
        let mut banners = self.shared.banners.lock();
        if !banners.pause_noted || self.throttle.is_paused() {
            return;
        }

        banners.pause_noted = false;
        banners.pause = None;
        self.deps.api_log.note("resumed");
    }

    fn enter_version_error(&self, status_code: i32) {
        if self.version_error() {
            return;
        }

        // 400／410：停止所有輪詢，等你更新程式（spec §4.1）。
        self.shared.version_error.store(true, Ordering::Release);
        self.deps.error_log.write_message(
            "API 版本錯誤",
            &format!("GitHub 回應 {status_code}，停止所有輪詢（X-GitHub-Api-Version: {}）", tuning::API_VERSION),
        );
    }

    pub(super) fn notice_deprecated(&self, st: &mut StepState) {
        if st.deprecated_noticed {
            return;
        }

        st.deprecated_noticed = true;
        self.deps.error_log.write_message(
            "API 版本即將停止支援",
            &format!("回應帶有 Deprecation 或 Sunset header（X-GitHub-Api-Version: {}）", tuning::API_VERSION),
        );
        self.set_notice(NoticeKind::Deprecated, |language| engine_text::deprecated(language).to_owned());
    }

    /// X-GitHub-SSO：spec §4.4 要一次性提示，但沒有對應的橫幅種類，只寫 error.log 一次。
    fn notice_sso(&self, st: &mut StepState, value: &str) {
        if st.sso_noticed {
            return;
        }

        st.sso_noticed = true;
        self.deps.error_log.write_message("SAML SSO", &format!("回應帶有 X-GitHub-SSO：{value}"));
    }

    fn enter_offline(&self, st: &mut StepState) {
        // 離線：停止所有輪詢，改用 E10 探測，從 OFFLINE_PROBE_INITIAL 起倍增到 OFFLINE_PROBE_MAX（spec §6.4）。
        st.offline_probe_delay = tuning::OFFLINE_PROBE_INITIAL;
        st.scheduler.schedule(OFFLINE_PROBE_TARGET, st.offline_probe_delay, RequestPriority::Probe);
    }

    fn on_back_online(&self, st: &mut StepState) -> Result<()> {
        st.scheduler.remove(&OFFLINE_PROBE_TARGET);
        st.offline_probe_delay = tuning::OFFLINE_PROBE_INITIAL;
        st.verify_at = None;
        self.full_refresh(st)?;
        Ok(())
    }

    /// core 額度：最近一次的快照給摘要列，`QUOTA_SAMPLE_WINDOW` 內的樣本給低額度倍率 k。
    pub(super) fn record_rate_limit(&self, st: &mut StepState, snapshot: Option<&RateLimitSnapshot>) {
        let Some(snapshot) = snapshot.filter(|snapshot| snapshot.resource.as_deref() == Some(CORE_RESOURCE)) else {
            return;
        };

        st.rate_limit = Some(snapshot.clone());
        if let (Some(remaining), Some(limit)) = (snapshot.remaining, snapshot.limit)
            && limit > 0
        {
            let at = self.time.timestamp();
            st.quota_samples.push(QuotaSample { at, remaining, limit, reset: snapshot.reset_epoch });
        }
    }

    /// 低額度拉長倍率 k（spec §6.4）：`QUOTA_SAMPLE_WINDOW` 內、和最新樣本同一個 reset 視窗的最小 remaining ÷ limit。
    pub(super) fn stretch(&self, st: &mut StepState) -> f64 {
        st.quota_samples.retain(|sample| self.time.elapsed_since(sample.at) <= tuning::QUOTA_SAMPLE_WINDOW);
        let Some(latest) = st.quota_samples.last() else {
            return stretch_factor(None);
        };

        // 同樣小的取最早的那一筆（MinBy 與 min_by_key 都是），它的 limit 才是分母。
        let same_window = st.quota_samples.iter().filter(|sample| sample.reset == latest.reset);
        let minimum = same_window.min_by_key(|sample| sample.remaining).unwrap_or(latest);
        stretch_factor(Some(f64::from(minimum.remaining) / f64::from(minimum.limit)))
    }

    /// 本地時間的 `HH:mm`。
    pub(super) fn local_time(&self, utc: DateTimeOffset) -> String {
        engine_text::short_time(self.time.to_local(utc))
    }
}

// ── 排程 ──────────────────────────────────────────────────────────
impl MonitorEngine {
    /// 排到 `delay` 之後，記下這次的間隔（錯誤退避的「上次間隔」）；不是退避排的就不再算在錯誤退避中。
    pub(super) fn schedule(&self, st: &mut StepState, target: &PollTarget, delay: TimeSpan) -> Result<()> {
        st.last_delay.insert(target.clone(), delay);
        st.error_backoff.remove(target);
        let priority = self.priority_of(st, target)?;
        st.scheduler.schedule(target.clone(), delay, priority);
        Ok(())
    }

    /// 正常間隔改變（切換固定刷新秒數、標記完成時通知我）時，重排正在錯誤退避中的目標（spec §6.4）：
    /// 從上一次送出起算 max(新的正常間隔, 退避後的間隔)，不改「上次間隔」，退避等級不因此重設；成功一次才恢復正常間隔。
    /// 這個目標正在錯誤退避、已經照上面的規則重排時回 `true`。
    pub(super) fn reschedule_backoff(&self, st: &mut StepState, target: &PollTarget, normal: TimeSpan) -> Result<bool> {
        if !st.error_backoff.contains(target) {
            return Ok(false);
        }
        let (Some(&backoff), Some(&sent)) = (st.last_delay.get(target), st.last_sent.get(target)) else {
            return Ok(false);
        };

        let interval = backoff.max(normal);
        let delay = clamp(interval - self.time.elapsed_since(sent), interval);
        let priority = self.priority_of(st, target)?;
        st.scheduler.schedule(target.clone(), delay, priority);
        Ok(true)
    }

    /// 被移出排程（暫停、靜音、重新分類）的目標排回去時，正在 5xx 等錯誤退避中的照退避排（同 [`Self::reschedule_backoff`]）：
    /// 不立即重送，退避等級也不重設（spec §6.4）。暫停模式下沒有正常間隔的目標只照退避後的間隔。
    /// 這個目標正在錯誤退避、已經重排時回 `true`；否則由呼叫端照原本的規則排。
    pub(super) fn restore_backoff(&self, st: &mut StepState, target: &PollTarget) -> Result<bool> {
        if !st.error_backoff.contains(target) {
            return Ok(false);
        }

        let normal = self.normal_interval(st, target)?.unwrap_or(TimeSpan::ZERO);
        self.reschedule_backoff(st, target, normal)
    }

    /// 週期性重排；暫停模式（間隔是 `None`）時不排。
    pub(super) fn reschedule(&self, st: &mut StepState, target: &PollTarget, interval: Option<TimeSpan>) -> Result<()> {
        match interval {
            Some(delay) => self.schedule(st, target, delay),
            None => {
                st.scheduler.remove(target);
                Ok(())
            }
        }
    }

    /// spec §6.3 的基本優先序。
    pub(super) fn priority_of(&self, st: &mut StepState, target: &PollTarget) -> Result<RequestPriority> {
        match target.kind {
            TargetKind::Probe | TargetKind::OfflineProbe => Ok(RequestPriority::Probe),
            TargetKind::Runs => match target.repo_id.and_then(|id| st.repos.get(&id).cloned()) {
                Some(repo) => self.runs_priority(st, &repo),
                None => Ok(RequestPriority::RunsPoll),
            },
            TargetKind::RunDetail => Ok(RequestPriority::RunsPoll),
            TargetKind::PullRequests | TargetKind::PullRequestSeed => Ok(RequestPriority::PullRequests),
            TargetKind::RepoList | TargetKind::Workflows | TargetKind::DefaultBranchSeed | TargetKind::StaleCheck => {
                Ok(RequestPriority::Maintenance)
            }
        }
    }

    pub(super) fn runs_priority(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<RequestPriority> {
        let running = self.repo_running(st, repo)?;
        Ok(if running { RequestPriority::RunningRepo } else { RequestPriority::RunsPoll })
    }

    /// 這個目標正常（沒有錯誤時）的間隔；暫停模式下的週期性目標回 `None`。
    pub(super) fn normal_interval(&self, st: &mut StepState, target: &PollTarget) -> Result<Option<TimeSpan>> {
        let k = self.stretch(st);
        let (mode, locked) = (st.refresh_mode, st.locked);
        let fixed = |interval| periodic(interval, mode, k, locked, false);
        let repo = target.repo_id.and_then(|id| st.repos.get(&id).cloned());
        match (target.kind, &repo) {
            (TargetKind::Probe, _) => Ok(periodic(tuning::PROBE_INTERVAL, mode, k, locked, true)),
            // 還沒抓完過的完整清單同下面還沒查過的 workflow 清單：失敗後的重試用安靜間隔的上限，第一次載入不必為一次 5xx 等一小時。
            (TargetKind::RepoList, _) if !st.repo_list_fetched => Ok(fixed(tuning::QUIET_MAX)),
            (TargetKind::RepoList, _) => Ok(fixed(tuning::REPO_LIST_REFRESH)),
            // 還沒查過的 workflow 清單是排 E4 之前的一次性檢查：失敗後的重試和其他一次性目標一樣用安靜間隔的上限。
            (TargetKind::Workflows, Some(repo)) if st.state_of(repo.id).workflows_checked_at.is_none() => {
                Ok(fixed(tuning::QUIET_MAX))
            }
            (TargetKind::Workflows, _) => Ok(fixed(tuning::WORKFLOWS_REFRESH)),
            (TargetKind::Runs, Some(repo)) => self.runs_interval(st, repo, None),
            (TargetKind::RunDetail, Some(repo)) => self.run_detail_interval(st, repo, target.item_id.unwrap_or(0)),
            (TargetKind::PullRequests, Some(repo)) => Ok(fixed(self.pull_list_ttl(st, repo)?)),
            (TargetKind::DefaultBranchSeed, _) => Ok(fixed(tuning::SEED_RECHECK)),
            // 一次性的目標失敗後的重試：沿用安靜間隔的上限。
            _ => Ok(fixed(tuning::QUIET_MAX)),
        }
    }

    /// spec §6.2 的間隔公式；回應帶 x-poll-interval 時取兩者較大（spec §4.1）。
    pub(super) fn runs_interval(
        &self,
        st: &mut StepState,
        repo: &Arc<RepoInfo>,
        poll_interval: Option<TimeSpan>,
    ) -> Result<Option<TimeSpan>> {
        let data = self.data(st, repo)?;
        let running = self.repo_running(st, repo)?;
        let last_activity = last_activity(data.runs().iter().map(AsRef::as_ref), repo.pushed_at);
        let now = self.time.utc_now();
        let k = self.stretch(st);
        let interval = repo_runs_interval(running, last_activity, now, st.refresh_mode, k, st.locked);
        Ok(with_poll_interval(interval, poll_interval))
    }

    /// repoRunning（spec §6.2）：最近一次 E4 第 1 頁裡的 run，加上追蹤中（各鍵的 latest）或被標記的 run，
    /// 有任何一筆是「未完成」類別。等待核准不算。
    fn repo_running(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<bool> {
        let data = self.data(st, repo)?;
        let page = st.latest_page_of(repo.id);
        let key_latest: HashSet<i64> = self.evaluate_keys(st, repo)?.iter().map(|key| key.latest.id).collect();
        Ok(data.runs().iter().any(|run| {
            (page.contains(&run.id) || key_latest.contains(&run.id) || st.watched.contains(&run.id))
                && category_of(run.status.as_deref(), run.conclusion.as_deref()) == RunCategory::Pending
        }))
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
        let post_action = self.post_action_interval(st, run_id);
        let page = st.latest_page_of(repo.id);
        let data = self.data(st, repo)?;
        if !run_detail_candidates(&data, &page).contains(&run_id) {
            if self.failing_recheck_candidates(st, repo, &page)?.contains(&run_id) {
                let k = self.stretch(st);
                let recheck = periodic(tuning::FAILING_RUN_RECHECK, st.refresh_mode, k, st.locked, false);
                return Ok(shorter(post_action, recheck));
            }

            if post_action.is_some() {
                return Ok(post_action);
            }
        }

        let tracked = st.watched.contains(&run_id)
            || self
                .evaluate_keys(st, repo)?
                .iter()
                .any(|key| key.latest.id == run_id || key.last_decisive_group_run_ids.contains(&run_id));
        let normal = if tracked {
            self.runs_interval(st, repo, None)?
        } else {
            let k = self.stretch(st);
            periodic(tuning::QUIET_MAX, st.refresh_mode, k, st.locked, false)
        };
        Ok(shorter(post_action, normal))
    }

    /// 有 PR 鍵處於 failing 或 keyPending 時 `PULL_LIST_TTL_ACTIVE`，否則 `PULL_LIST_TTL`（Q25）。
    fn pull_list_ttl(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<TimeSpan> {
        let active = self
            .evaluate_keys(st, repo)?
            .iter()
            .any(|key| key.kind == KeyKind::PullRequestBranch && (key.failing || key.pending));
        Ok(if active { tuning::PULL_LIST_TTL_ACTIVE } else { tuning::PULL_LIST_TTL })
    }

    // ── 錯誤 ──────────────────────────────────────────────────────

    /// 單一目標失敗後的重排（spec §6.4）：限流與 401 等全域狀態恢復後再送；權限錯誤每 `PERMISSION_RETRY_INTERVAL`；
    /// 5xx、422、JSON 錯誤等只讓這個目標退避（不短於正常間隔，上限 `REPO_ERROR_BACKOFF_MAX` × k），並寫 error.log。
    pub(super) fn handle_failure(&self, st: &mut StepState, target: &PollTarget, outcome: &Outcome) -> Result<()> {
        if !matches!(outcome.kind, ApiOutcome::Forbidden | ApiOutcome::NotFound) {
            st.unanswered.insert(target.clone());
        }

        let normal = self.normal_interval(st, target)?;
        match outcome.kind {
            ApiOutcome::RateLimited | ApiOutcome::Unauthorized => {
                // 暫停結束或重新登入後馬上重送。
                let priority = self.priority_of(st, target)?;
                st.scheduler.schedule_now(target.clone(), priority);
                Ok(())
            }

            // 用戶端逾時只算在離線判定，不算單一目標錯誤（spec §6.4）。
            ApiOutcome::NetworkError => self.reschedule(st, target, normal),

            ApiOutcome::VersionError => Ok(()),

            ApiOutcome::Forbidden => {
                if let Some(repo_id) = target.repo_id {
                    let outcome = outcome.clone();
                    let note: LanguageText = Arc::new(move |language| {
                        engine_text::forbidden(
                            outcome.insufficient_permission,
                            outcome.accepted_permissions.as_deref(),
                            outcome.accepted_oauth_scopes.as_deref(),
                            outcome.message.as_deref(),
                            language,
                        )
                    });
                    self.set_problem(st, repo_id, target.kind, Some(note), tuning::PERMISSION_RETRY_INTERVAL)?;
                } else if matches!(target.kind, TargetKind::Probe | TargetKind::RepoList) {
                    // 探測與清單也是錯誤狀態的目標：被暫停移出排程、切換刷新模式、全量刷新時照重試間隔，不提前重送（spec §6.1）。
                    st.target_retries.insert(target.clone(), tuning::PERMISSION_RETRY_INTERVAL);
                }

                self.reschedule_retry(st, target, tuning::PERMISSION_RETRY_INTERVAL)
            }

            ApiOutcome::NotFound => {
                // 會到這裡的 repo 目標只有 E5 與 PR 分支補抓（E4／E3 走 §5.4、E6 標成已不存在、E7 停 PR 追蹤）：
                // 記成錯誤狀態的目標（不顯示提示），被暫停、靜音移出排程再排回去時照 NOT_FOUND_RETRY_INTERVAL，不提前重送（spec §6.1）。成功時清掉。
                if let Some(repo_id) = target.repo_id {
                    self.set_problem(st, repo_id, target.kind, None, tuning::NOT_FOUND_RETRY_INTERVAL)?;
                } else if matches!(target.kind, TargetKind::Probe | TargetKind::RepoList) {
                    // 探測與清單同上面的 403。
                    st.target_retries.insert(target.clone(), tuning::NOT_FOUND_RETRY_INTERVAL);
                }

                self.reschedule_retry(st, target, tuning::NOT_FOUND_RETRY_INTERVAL)
            }

            ApiOutcome::Unprocessable
            | ApiOutcome::ParseError
            | ApiOutcome::RedirectError
            | ApiOutcome::ServerError
            | ApiOutcome::OtherError => {
                let kind = format!("{:?}", outcome.kind);
                let message =
                    engine_text::target_error_log(target, &kind, outcome.status_code, outcome.message.as_deref());
                self.deps.error_log.write_message("輪詢目標回應錯誤", &message);
                self.backoff(st, target, normal)
            }

            ApiOutcome::Ok | ApiOutcome::NotModified => self.backoff(st, target, normal),
        }
    }

    /// 403、404 之後照重試間隔重排（乘上 k、受鎖定下限約束）；暫停模式不排。
    fn reschedule_retry(&self, st: &mut StepState, target: &PollTarget, retry_interval: TimeSpan) -> Result<()> {
        let k = self.stretch(st);
        let interval = periodic(retry_interval, st.refresh_mode, k, st.locked, false);
        self.reschedule(st, target, interval)
    }

    fn backoff(&self, st: &mut StepState, target: &PollTarget, normal: Option<TimeSpan>) -> Result<()> {
        let Some(interval) = normal else {
            st.scheduler.remove(target);
            return Ok(());
        };

        let previous = st.last_delay.get(target).copied().unwrap_or_default();
        let k = self.stretch(st);
        self.schedule(st, target, error_backoff(interval, previous, k))?;
        st.error_backoff.insert(target.clone());
        Ok(())
    }

    /// 處理過程失敗：當成單一目標的錯誤退避（spec §15「Engine 每一輪各自 try/catch」）。
    fn reschedule_after_unexpected(&self, st: &mut StepState, target: &PollTarget) {
        let rescheduled = attempt(|| {
            if target.kind == TargetKind::OfflineProbe {
                st.scheduler.schedule(OFFLINE_PROBE_TARGET, st.offline_probe_delay, RequestPriority::Probe);
                return Ok(());
            }

            if target.kind == TargetKind::RepoList {
                st.round = None;
            }

            st.unanswered.insert(target.clone());
            let normal = self.normal_interval(st, target)?;
            self.backoff(st, target, normal)
        });
        if let Err(error) = rescheduled {
            self.report_unexpected(&format!("重排輪詢目標 {}", target.kind.name()), &error);
        }
    }
}

/// api.log 暫停註記裡的時間，格式同 api.log 每行開頭、不含毫秒（spec §14.4）：`2026-10-24T10:05:00+08:00`。`local` 已經換成本地時區。
fn pause_note_time(local: DateTimeOffset) -> String {
    const MINUTES_PER_HOUR: i64 = 60;

    let at = local.civil();
    let offset_minutes = local.offset().ticks() / TimeSpan::TICKS_PER_MINUTE;
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{sign}{:02}:{:02}",
        at.year,
        at.month,
        at.day,
        at.hour,
        at.minute,
        at.second,
        offset_minutes.abs() / MINUTES_PER_HOUR,
        offset_minutes.abs() % MINUTES_PER_HOUR,
    )
}

/// 回應帶 x-poll-interval 時，該目標下次間隔取 max(自己的間隔, 標頭的值)（spec §4.1）；暫停模式（`None`）維持不排。
pub(super) fn with_poll_interval(interval: Option<TimeSpan>, poll_interval: Option<TimeSpan>) -> Option<TimeSpan> {
    interval.map(|value| poll_interval.map_or(value, |header| header.max(value)))
}
