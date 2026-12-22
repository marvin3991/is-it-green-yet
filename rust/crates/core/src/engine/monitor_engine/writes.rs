//! 寫入專用的送出路徑（MonitorEngine.Writes.cs；第二階段 spec §5.3、§5.4）：送出前再檢查、等使用者操作那一條與節流器
//! （截止時間、寫入間隔）、只送一次（唯一的例外是 401 換到新 token 重送一次）、結果分類（§3.3、§5.2）、待確認的重跑，
//! 以及交給操作後追蹤（§6）。
//!
//! [`MonitorEngine::send_write`] 在使用者操作那一條工作上跑，和輪詢的步驟同時進行：只讀 `SharedState` 與有鎖的服務，
//! 要改步驟狀態（待確認的操作、排 E6、發布時釋放）一律排進 `user_effects`；只有 pending_reruns 直接寫進 DB（§5.3 第 2 點）。

use std::collections::HashMap;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use tokio_util::sync::CancellationToken;

use super::{MonitorEngine, is_stopping};
use crate::auth::AuthStatus;
use crate::cancel::{Cancel, or_cancelled};
use crate::data::PendingRerun;
use crate::engine::state::{
    NO_WRITE_CALL, PendingAction, REPO_LIST_TARGET, StepState, UserWaiting, WriteCheck, WriteProgress, WriteRequest,
};
use crate::engine::{
    ActionBlock, NotSentReason, PollTarget, RunActions, TargetKind, WriteOutcome, WriteResult, engine_text,
};
use crate::error::{attempt, attempt_async};
use crate::github::{ActionsWriter, ApiOutcome, ApiResult, WriteAction, WriteRejectReason};
use crate::models::RepoInfo;
use crate::polling::RequestPriority;
use crate::time::{DateTimeOffset, TimeSpan};
use crate::{Result, tuning};

/// §3.3 第 9 列：寫入回 400、410 是「被拒：其他」，但和第 11 列不同，不寫 error.log。
const BAD_REQUEST_STATUS: i32 = 400;
const GONE_STATUS: i32 = 410;

/// error.log 裡寫入回應錯誤（§3.3 第 11 列）那一筆的標題。
const WRITE_ERROR_CONTEXT: &str = "寫入回應錯誤";

impl MonitorEngine {
    /// 送出一個寫入（第二階段 spec §5.1～§5.4）。`expected_attempt` 是確認對話框上顯示的那一次嘗試；
    /// repo 與這筆 run 的最新狀態由引擎自己查，不信任 App 手上可能已過時的資料。
    ///
    /// 流程：檢查 → 記下送出中 → 等使用者操作那一條與節流器（最多 `MUTATIVE_MAX_QUEUE_WAIT`，
    /// 寫入之間至少隔 `MUTATIVE_REQUEST_SPACING`；放行前在節流器的鎖內再檢查一次）→ 送出一次 → 分類。
    /// 截止時間只管排隊，不傳給送出（逾時交給 `GitHubClient` 的 `HTTP_TIMEOUT`）。不重送；唯一的例外是 401 而且重新取得的 token 不同，
    /// 用新的截止時間重新排隊再送一次（P1 §13.2）。程式結束時被取消、送出前的未預期錯誤都回「未送出」，不往外丟；
    /// 請求可能已經送出之後才發生的回「結果不確定」。
    ///
    /// 引擎已經釋放時回 `Err(Disposed)`。
    pub async fn send_write(
        &self,
        action: WriteAction,
        repo_id: i64,
        run_id: i64,
        expected_attempt: i32,
        cancel: &Cancel,
    ) -> Result<WriteResult> {
        self.check_disposed()?;
        let cancel = &cancel.link(&self.shared.lifetime);
        let request = WriteRequest { action, repo_id, run_id, expected_attempt };

        // 第 1 步：即時狀態與目前的查表（還沒有自己的送出中）。
        if let WriteCheck::Stop(reason, block) = self.check_write(&request, NO_WRITE_CALL) {
            return Ok(self.with_sequence(not_sent_result(action, reason, block)));
        }

        // 第 2 步：記下送出中；同一筆 run 已經有寫入在送就不送。
        let call_id = self.try_mark_in_flight(run_id);
        if call_id == NO_WRITE_CALL {
            return Ok(self.with_sequence(not_sent_result(action, NotSentReason::InFlight, None)));
        }

        let mut progress = WriteProgress::new();
        let result = self.send_and_classify(&request, call_id, &mut progress, cancel).await;
        let handed_off = result.outcome != WriteOutcome::NotSent;
        if handed_off {
            // 第 7 步：還佔著使用者操作那一條時寫，程式結束時 dispose 會等到寫完，結束前一刻送出的重跑也不漏記。
            if is_rerun(action) && matches!(result.outcome, WriteOutcome::Accepted | WriteOutcome::Uncertain) {
                self.remember_pending_rerun(&request, progress.sent_at_utc);
            }

            self.hand_off(&request, call_id, &result, &progress);
        }

        let result = self.with_sequence(result);
        drop(progress.slot.take());

        // 交給下一步的等那一步發布快照之後才移除（release_published_writes）；其他路徑在這裡移除。
        if !handed_off {
            self.release_in_flight(run_id, call_id);
        }

        Ok(result)
    }

    /// 第 3～6 步：排隊、送出（必要時 401 重送一次）、分類。任何錯誤都轉成結果，不往外丟。
    async fn send_and_classify<'a>(
        &'a self,
        request: &WriteRequest,
        call_id: i64,
        progress: &mut WriteProgress<'a>,
        cancel: &Cancel,
    ) -> WriteResult {
        let sent = attempt_async(self.queue_and_send(request, call_id, progress, cancel)).await;
        let reason = match sent {
            Ok(result) => return result,
            Err(error) if is_stopping(&error, cancel) => NotSentReason::ShuttingDown,
            // 釋放引擎期間才發生的錯誤：當成取消，不寫 error.log、不提示（同複製 log）。
            Err(_) if self.is_disposed() => NotSentReason::ShuttingDown,
            Err(error) => {
                self.report_unexpected("送出寫入", &error);
                self.wake();
                NotSentReason::Unexpected
            }
        };
        if progress.may_have_executed {
            uncertain_result(request.action)
        } else {
            not_sent_result(request.action, reason, None)
        }
    }

    async fn queue_and_send<'a>(
        &'a self,
        request: &WriteRequest,
        call_id: i64,
        progress: &mut WriteProgress<'a>,
        cancel: &Cancel,
    ) -> Result<WriteResult> {
        let slot = self.wait_for_write_slot(request, call_id, progress, true, cancel).await?;
        if let WriteCheck::Stop(reason, block) = slot {
            return Ok(not_sent_result(request.action, reason, block));
        }

        let mut sent_token = self.auth.token();
        let mut response = self.send_once(request, progress, sent_token.as_ref(), cancel).await?;
        if is_unauthorized(response.as_ref()) && self.on_unauthorized(sent_token.as_ref(), cancel).await? {
            // 401 代表伺服器沒有執行；換到新 token：用新的截止時間重新排隊，再送一次（P1 §13.2 第 1 點）。
            // 這一次沒送出時，兩個請求都沒有被執行，結果就是這一次「未送出」的原因。
            let retry_slot = self.wait_for_write_slot(request, call_id, progress, false, cancel).await?;
            if let WriteCheck::Stop(reason, block) = retry_slot {
                return Ok(not_sent_result(request.action, reason, block));
            }

            sent_token = self.auth.token();
            response = self.send_once(request, progress, sent_token.as_ref(), cancel).await?;
            if is_unauthorized(response.as_ref()) {
                // 重送仍 401：直接進入未登入，不再重取 token（P1 §13.2 第 2 點）。
                self.refuse_token(sent_token.as_ref(), cancel).await?;
            }
        }

        Ok(match (response, &progress.repo) {
            (Some(response), Some(repo)) => self.classify_write(request, &response, sent_token.as_ref(), repo),
            _ => uncertain_result(request.action),
        })
    }

    /// 第 3 步：等使用者操作那一條（`acquire_gate`）與節流器，兩者加起來最多 `MUTATIVE_MAX_QUEUE_WAIT`。
    ///
    /// 截止時間用 `TimeProvider` 的計時器，只管這裡的等待：放行時就丟掉，不會取消已經送出的請求。
    /// 截止時回「排隊太久」；程式結束或呼叫端取消回「程式正在結束」。
    async fn wait_for_write_slot<'a>(
        &'a self,
        request: &WriteRequest,
        call_id: i64,
        progress: &mut WriteProgress<'a>,
        acquire_gate: bool,
        cancel: &Cancel,
    ) -> Result<WriteCheck> {
        let deadline = CancellationToken::new();
        let waiting = &cancel.link(&deadline);
        let slot = cancel_after(
            async {
                if acquire_gate {
                    progress.slot = Some(self.acquire_user_slot(waiting).await?);
                }

                self.wait_for_throttle(request, call_id, progress, waiting).await
            },
            self.time.delay(tuning::MUTATIVE_MAX_QUEUE_WAIT),
            &deadline,
        )
        .await;
        match slot {
            Err(error) if is_stopping(&error, cancel) => Ok(WriteCheck::Stop(NotSentReason::ShuttingDown, None)),
            Err(error) if error.is_cancelled() && deadline.is_cancelled() => {
                Ok(WriteCheck::Stop(NotSentReason::QueueTimeout, None))
            }
            slot => slot,
        }
    }

    /// 等節流器放行：每一次都先在節流器的鎖內再檢查一次（§5.3 第 3 點），每分鐘上限與寫入間隔都放行時才記下送出
    /// （`record_sent` 與 `record_mutative_sent` 在同一個鎖裡，spec §6.3）。全域暫停不等，直接回「限流暫停中」。
    /// 等待期間照 `wait_for_user_slot` 讓輪詢讓路（spec §6.3 第 1 級），也不空轉。
    async fn wait_for_throttle(
        &self,
        request: &WriteRequest,
        call_id: i64,
        progress: &mut WriteProgress<'_>,
        cancel: &Cancel,
    ) -> Result<WriteCheck> {
        let _waiting = UserWaiting::enter(self);
        loop {
            cancel.check()?;
            let wait = {
                let _gate = self.shared.throttle_gate.lock();
                let check = self.check_write(request, call_id);
                let WriteCheck::Ready(repo) = &check else { return Ok(check) };

                // 兩者取較久的；都放行時是 None（None 比任何時間都小）。
                let window = self.throttle.time_until_allowed();
                let spacing = self.throttle.time_until_mutative_allowed();
                let Some(wait) = window.max(spacing) else {
                    self.throttle.record_sent();
                    self.throttle.record_mutative_sent();
                    progress.released(Arc::clone(repo), self.time.utc_now(), self.time.timestamp());
                    return Ok(check);
                };
                wait
            };

            if wait <= TimeSpan::ZERO {
                tokio::task::yield_now().await;
                continue;
            }

            or_cancelled(self.time.delay(wait), cancel).await?;
        }
    }

    /// 送出前的檢查（第 1 步與每一次放行前在節流器的鎖內），第一個成立的就是結果（§5.2「未送出」的原因、§5.4）。
    /// 全域狀態與送出中一律用即時值。run 狀態類的原因讀 `Lookups::run_states`：公開查表（`actions`）在送出中
    /// （包含自己）或全域狀態期間組出時，四個動作都被共通代碼蓋掉，看不到已完成、待確認的重跑這類原因（§5.3 第 3.1 點、第 4 點）。
    /// 兩份查表都要有這筆 run、屬於同一個 repo、嘗試編號相同才算數（Rust 版兩份在同一次換掉，一定來自同一份快照）。
    /// `call_id`：自己這次寫入的代號（第 1 步還沒有，是 `NO_WRITE_CALL`）：送出中排除自己這一筆。
    fn check_write(&self, request: &WriteRequest, call_id: i64) -> WriteCheck {
        let stop = |reason| WriteCheck::Stop(reason, None);
        if !self.settings().allow_write_actions {
            return stop(NotSentReason::WritesDisabled);
        }

        // 同 user_stop_reason 的兩種情況：未登入不送任何 API（P1 §13.2）、版本錯誤（P1 §4.1）。
        if self.auth.token().is_none() || self.auth.status() == AuthStatus::Unauthorized {
            return stop(NotSentReason::NotLoggedIn);
        }

        if self.version_error() {
            return stop(NotSentReason::VersionError);
        }

        if self.throttle.is_paused() {
            return stop(NotSentReason::RateLimitPaused);
        }

        if self.offline.is_offline() {
            return stop(NotSentReason::Offline);
        }

        if self.global_block(request.repo_id) == ActionBlock::MissingPermission {
            return stop(NotSentReason::MissingPermission);
        }

        let lookups = self.shared.lookups.lock().clone();
        let run_of = |actions: &HashMap<i64, RunActions>| {
            actions.get(&request.run_id).copied().filter(|run| run.repo_id == request.repo_id)
        };
        let (Some(repo), Some(published), Some(run_state)) =
            (lookups.repos.get(&request.repo_id), run_of(&lookups.actions), run_of(&lookups.run_states))
        else {
            return stop(NotSentReason::NotFound);
        };

        if published.run_attempt != request.expected_attempt || run_state.run_attempt != request.expected_attempt {
            return stop(NotSentReason::AttemptChanged);
        }

        if self.is_in_flight(request.run_id, call_id) {
            return stop(NotSentReason::InFlight);
        }

        // run 狀態查表是用不算送出中、沒有共通條件的 context 組出的：不是 None 的就是 run 狀態類的原因。
        match block_of(&run_state, request.action) {
            ActionBlock::None => WriteCheck::Ready(Arc::clone(repo)),
            block => WriteCheck::Stop(NotSentReason::Unavailable, Some(block)),
        }
    }

    /// 第 4、5 步：用 `sent_token` 送出一次，`cancel` 只有引擎的生命週期與呼叫端的（逾時交給 `GitHubClient` 的 `HTTP_TIMEOUT`）。
    /// 有回應時照使用者操作的規則處理額度狀態（限流全域暫停、額度樣本、Deprecation、scope）並記下 401。
    ///
    /// 回傳回應；寫入那一層丟出取消以外的錯誤時回 `None`（已寫 error.log）。錯誤本身分不出是不是交給傳輸層之後才發生，
    /// 保守當成請求可能已經送出：結果不確定，由操作後追蹤確認。
    /// 送出前被取消時回 `Err(Cancelled)`：`GitHubClient` 只在交給傳輸層之前這樣回，之後的取消是 NetworkError。
    async fn send_once(
        &self,
        request: &WriteRequest,
        progress: &mut WriteProgress<'_>,
        sent_token: Option<&Arc<str>>,
        cancel: &Cancel,
    ) -> Result<Option<ApiResult<()>>> {
        let sent = attempt_async(async {
            let repo = progress.repo.as_ref().expect("the throttle has released this write");
            self.api.write(sent_token.map(AsRef::as_ref), request.action, repo, request.run_id, cancel).await
        })
        .await;
        let response = match sent {
            Ok(response) => response,
            Err(error) if error.is_cancelled() => return Err(error),
            Err(error) => {
                progress.may_have_executed = true;
                if !self.is_disposed() {
                    self.report_unexpected("送出寫入", &error);
                    self.wake();
                }

                return Ok(None);
            }
        };

        // 401 代表伺服器沒有執行（P1 §13.2）；其他回應（含交給傳輸層之後的逾時與連線中斷）都可能已經生效。
        if response.outcome != ApiOutcome::Unauthorized {
            progress.may_have_executed = true;
        }

        self.observe_user_result(&response, sent_token);
        self.note_if_unauthorized(&response, sent_token);
        Ok(Some(response))
    }

    /// 第 6 步：§3.3 的分類。權限不足的 403 停用這個 repo 的寫入（§4.3）；5xx 與表上沒列的狀態碼（第 11 列）寫 error.log，
    /// message 在 `ErrorLog` 落地前整筆經過 `SecretRedactor`。5xx 可能已經生效（§3.2），結果不確定，不是被拒。
    fn classify_write(
        &self,
        request: &WriteRequest,
        response: &ApiResult<()>,
        sent_token: Option<&Arc<str>>,
        repo: &RepoInfo,
    ) -> WriteResult {
        let action = request.action;
        let status_code = response.status_code;
        match response.outcome {
            ApiOutcome::Ok => return WriteResult { status_code, ..WriteResult::new(action, WriteOutcome::Accepted) },

            // GitHubClient 的寫入 NetworkError 一定已經交給傳輸層（逾時、連線中斷、送出後被取消）：可能已經生效（§5.2）。
            ApiOutcome::NetworkError => return uncertain_result(action),

            ApiOutcome::ServerError => {
                // GitHub 處理太久會自己回 5xx，後端可能已經執行（§3.2）：和 may_have_executed 一致，回結果不確定，
                // 重跑因此記成待確認（§6.2）。帶狀態碼與 message，App 才不會說成「沒有收到回應」。
                self.log_write_error(action, repo, response);
                return WriteResult {
                    status_code,
                    server_message: response.message.clone(),
                    ..uncertain_result(action)
                };
            }

            _ => {}
        }

        let reason = response.write_rejected.unwrap_or(WriteRejectReason::Other);

        // 送出期間換了 token 就不停用（§4.3 第 2 點）。
        if reason == WriteRejectReason::InsufficientPermission && self.auth.token().as_ref() == sent_token {
            self.mark_write_denied(request.repo_id, sent_token.map(AsRef::as_ref));
        }

        if reason == WriteRejectReason::Other && !matches!(status_code, BAD_REQUEST_STATUS | GONE_STATUS) {
            self.log_write_error(action, repo, response);
        }

        WriteResult {
            status_code,
            rejected: Some(reason),
            server_message: response.message.clone(),
            accepted_permissions: response.accepted_permissions.clone(),
            ..WriteResult::new(action, WriteOutcome::Rejected)
        }
    }

    /// §3.3 第 11 列的 error.log：動作、repo 全名、狀態碼、message。
    fn log_write_error(&self, action: WriteAction, repo: &RepoInfo, response: &ApiResult<()>) {
        let message = response.message.as_deref();
        let text = engine_text::write_error_log(action, &repo.full_name, response.status_code, message);
        self.deps.error_log.write_message(WRITE_ERROR_CONTEXT, &text);
    }

    /// 第 7 步：重跑的已受理與結果不確定直接寫進 pending_reruns（§5.3 第 2 點，不經 `user_effects`）。寫入失敗只寫 error.log。
    fn remember_pending_rerun(&self, request: &WriteRequest, sent_at_utc: DateTimeOffset) {
        let row = PendingRerun {
            run_id: request.run_id,
            repo_id: request.repo_id,
            previous_attempt: request.expected_attempt,
            requested_at: sent_at_utc,
            notify: true,
        };
        if let Err(error) = attempt(|| self.cache.upsert_pending_rerun(&row)) {
            self.report_unexpected("寫入待確認的重跑", &error);
        }
    }

    /// 第 8 步：有回應的寫入交給下一步（§6.2 第 1、2 點）。排入之後送出中由那一步發布快照時移除。
    fn hand_off(&self, request: &WriteRequest, call_id: i64, result: &WriteResult, progress: &WriteProgress<'_>) {
        let pending = PendingAction {
            run_id: request.run_id,
            repo_id: request.repo_id,
            action: request.action,
            outcome: result.outcome,
            previous_attempt: request.expected_attempt,
            sent_at_utc: progress.sent_at_utc,
            sent_timestamp: progress.sent_timestamp,
        };
        let moved = result.rejected == Some(WriteRejectReason::Moved);
        self.enqueue_user_effect(move |engine, st| {
            engine.on_write_answered(st, &pending, call_id, moved);
            Ok(())
        });
        self.wake();
    }

    /// 步驟裡套用寫入的結果：排進「發布時釋放」、記下待確認的操作（操作後追蹤）、用使用者操作的優先序排一次 E6。
    fn on_write_answered(&self, st: &mut StepState, pending: &PendingAction, call_id: i64, moved: bool) {
        // 最先排進「發布時釋放」：後面任何一步失敗，送出中也會在下一次 build_snapshot 發布時移除，不會一直留著。
        st.release_on_publish.insert(pending.run_id, call_id);
        self.record_post_action(st, pending);
        let detail = PollTarget::item(TargetKind::RunDetail, pending.repo_id, pending.run_id);
        st.scheduler.schedule_now(detail, RequestPriority::User);
        if moved {
            // 寫入不跟隨轉址（§3.2）：排一次 repo 完整重抓，清單更新成新名稱後你再按一次就會送到正確的位置。
            st.scheduler.schedule_now(REPO_LIST_TARGET, RequestPriority::User);
        }
    }

    /// 第 9 步：`build_snapshot` 組出的快照已經換上查表，「發布時釋放」的寫入從送出中移除（只移除代號相同的那一筆）。
    /// 由 `publish_snapshot` 呼叫；沿用上一份內容的快照不呼叫。
    pub(super) fn release_published_writes(&self, st: &mut StepState) {
        for (run_id, call_id) in st.release_on_publish.drain() {
            self.release_in_flight(run_id, call_id);
        }
    }

    /// 第 10 步：帶上回傳當下最後一份已發布快照的序號。
    fn with_sequence(&self, result: WriteResult) -> WriteResult {
        WriteResult { snapshot_sequence: self.shared.snapshot_sequence.load(Ordering::Acquire), ..result }
    }
}

/// 等 `work` 完成；`timer` 先到時取消 `deadline`，由 `work` 自己看到取消、做完收尾再結束（所以不用 `cancel::race`，它會丟掉 `work`）。
/// 每次都先看 `timer`：同一刻才等到的算到期，同 C#（截止時間的計時器先建立，回呼也先執行）。
async fn cancel_after<T>(
    work: impl Future<Output = T>,
    timer: impl Future<Output = ()>,
    deadline: &CancellationToken,
) -> T {
    let mut work = pin!(work);
    let mut timer = pin!(timer);
    poll_fn(|cx| {
        if !deadline.is_cancelled() && timer.as_mut().poll(cx).is_ready() {
            deadline.cancel();
        }
        work.as_mut().poll(cx)
    })
    .await
}

fn is_unauthorized(response: Option<&ApiResult<()>>) -> bool {
    response.is_some_and(|response| response.outcome == ApiOutcome::Unauthorized)
}

fn not_sent_result(action: WriteAction, reason: NotSentReason, block: Option<ActionBlock>) -> WriteResult {
    WriteResult { not_sent: Some(reason), block, ..WriteResult::new(action, WriteOutcome::NotSent) }
}

const fn uncertain_result(action: WriteAction) -> WriteResult {
    WriteResult::new(action, WriteOutcome::Uncertain)
}

const fn is_rerun(action: WriteAction) -> bool {
    matches!(action, WriteAction::RerunFailedJobs | WriteAction::RerunAll)
}

const fn block_of(actions: &RunActions, action: WriteAction) -> ActionBlock {
    match action {
        WriteAction::RerunFailedJobs => actions.rerun_failed_jobs,
        WriteAction::RerunAll => actions.rerun_all,
        WriteAction::Cancel => actions.cancel,
        WriteAction::ForceCancel => actions.force_cancel,
    }
}
