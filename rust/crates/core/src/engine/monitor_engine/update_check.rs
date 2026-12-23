//! 檢查新版本（E15；MonitorEngine.UpdateCheck.cs）。到期只看 UTC 牆上時間（`update_check_rules`），單調時鐘只決定什麼時候在本機判斷一次，判斷本身不連網。
//! 請求走輪詢那條線（`send_next`：睡眠、驗證中、未登入、離線都擋在前面，也經過節流），但不經過 `call` 與 `observe`：
//! 結果不影響「!」角標、離線、限流、未登入、5xx、版本錯誤、額度與最後更新時間。
//! 這裡的狀態都是步驟專用。引擎不寫設定檔：上次檢查時間與已通知版本由 `on_update_check_recorded` 交給 App 存。

use std::sync::atomic::Ordering;

use super::{MonitorEngine, is_stopping};
use crate::auth::AuthStatus;
use crate::cancel::Cancel;
use crate::engine::state::StepState;
use crate::engine::{UpdateCheckRecord, engine_text};
use crate::error::{attempt, attempt_async};
use crate::github::{ApiOutcome, ApiResult, HttpCacheEntry};
use crate::models::ReleaseInfo;
use crate::updates::{SemVersion, UpdateDecisionKind, update_check_rules};
use crate::{CoreError, Result, hook_scope, tuning};

const UPDATE_CHECK_CONTEXT: &str = "檢查新版本";

impl MonitorEngine {
    /// 讀 `check_for_updates` 旗標，不讀設定的複本：按下儲存之後就不會再有新請求；請求進行中才關閉時，處理結果也看得到。
    pub(super) fn update_check_enabled(&self) -> bool {
        self.shared.check_for_updates.load(Ordering::Acquire)
    }

    pub(super) fn update_check_ready(&self, st: &StepState) -> bool {
        st.update_check_pending && self.update_check_enabled()
    }

    /// 在本機判斷一次要不要送：每 `UPDATE_CHECK_LOCAL_INTERVAL` 一次，喚醒、解鎖、驗證成功之後也各一次。
    /// 這裡的錯誤只寫 log，不能影響這一步接下來的輪詢。
    pub(super) fn evaluate_update_check(&self, st: &mut StepState) {
        hook_scope!("EvaluateUpdateCheck");
        let evaluated = attempt(|| {
            self.decide_update_check(st);
            Ok(())
        });
        if let Err(error) = evaluated {
            self.log_update_check_exception(&error);
        }
    }

    fn decide_update_check(&self, st: &mut StepState) {
        let hourly = st
            .update_last_eval_at
            .is_none_or(|last| self.time.elapsed_since(last) >= tuning::UPDATE_CHECK_LOCAL_INTERVAL);
        if !hourly && !st.update_eval_requested {
            return;
        }

        st.update_eval_requested = false;
        if hourly {
            // 解鎖、喚醒觸發的判斷不推遲每小時的節奏。
            st.update_last_eval_at = Some(self.time.timestamp());
        }

        st.update_check_pending = false;
        if !self.update_check_enabled() {
            return;
        }

        if self.current_version.is_none() {
            self.log_bad_current_once(st);
            return;
        }

        // 跳過，不算嘗試；喚醒與驗證成功時都會再判斷一次。
        if st.suspended || st.needs_verify || self.auth.status() != AuthStatus::Ok {
            return;
        }

        let now = self.time.utc_now();
        let due = update_check_rules::evaluate(now, st.update_last_check_utc, st.update_last_failed_utc);
        st.update_last_failed_utc = due.last_failed_utc;
        if !due.due {
            return;
        }

        // 引擎知道送了也不會成功：不送，但算一次嘗試，最快 1 小時後才再送。
        if self.offline.is_offline() || self.throttle.is_paused() || self.version_error() {
            self.note_update_attempt_failed(st);
            return;
        }

        st.update_check_pending = true;
    }

    /// 一定要帶 token 送：沒有 token 時私有 repo 回 404，而 404 算完成，錯誤會被靜默吞掉。
    /// 回傳送出的請求數，一定是 1。
    pub(super) async fn send_update_check(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        let checked = attempt_async(async {
            let conditional = update_check_rules::should_send_etag(st.update_last_check_utc);
            let token = self.auth.token();
            let result = self.api.get_latest_release(token.as_deref(), conditional, cancel).await?;
            self.record_followed_redirect(&result);

            // 請求進行中才關閉選項：已送出的收不回來，結果整個丟棄。
            if self.update_check_enabled() {
                self.apply_update_check_result(st, &result);
            }

            Ok(())
        })
        .await;
        match checked {
            Err(error) if is_stopping(&error, cancel) => return Err(error),
            Err(error) => {
                self.log_update_check_exception(&error);
                if self.update_check_enabled() {
                    self.note_update_attempt_failed(st);
                }
            }
            Ok(()) => {}
        }

        Ok(1)
    }

    fn apply_update_check_result(&self, st: &mut StepState, result: &ApiResult<ReleaseInfo>) {
        hook_scope!("ApplyUpdateCheckResult");
        if !update_check_rules::is_completed(result.outcome) {
            self.log_update_check_failure(st, result);
            self.note_update_attempt_failed(st);
            return;
        }

        // 收到回應當下就記，不等通知送出：通知前程式結束時，最多 3 天後回 200 再通知，不會遺失。
        st.update_last_check_utc = Some(self.time.utc_now());
        st.update_last_failed_utc = None;
        st.update_last_logged_outcome = None;
        self.raise_update_record(st);

        if result.outcome == ApiOutcome::Ok
            && let Some(release) = &result.value
            && let Some(current) = &self.current_version
        {
            self.apply_release(st, current, release, result.cache_entry.as_ref());
        }
    }

    fn apply_release(
        &self,
        st: &mut StepState,
        current: &SemVersion,
        release: &ReleaseInfo,
        entry: Option<&HttpCacheEntry>,
    ) {
        let tag = release.tag_name.as_deref();
        let decision = update_check_rules::decide(current, release, st.update_last_notified.as_deref());
        match decision.kind {
            UpdateDecisionKind::Notify => {
                // 這個回應的 ETag 不存，下一次回 200 時已經是「已通知過」才存：已通知版本由 App 非同步存檔，
                // 沒存到時（例如程式正在結束）要是回 304，就沒有內容可以再通知，這個版本會遺失。
                st.toasts.add_notice(decision.notice.expect("a notice to show"));
                st.toast_pending_since.get_or_insert_with(|| self.time.timestamp());
                return;
            }
            UpdateDecisionKind::BadTag => {
                self.deps.error_log.write_message(UPDATE_CHECK_CONTEXT, &engine_text::update_check_bad_tag_log(tag));
            }
            UpdateDecisionKind::BadUrl => {
                let message = engine_text::update_check_bad_url_log(tag, release.html_url.as_deref());
                self.deps.error_log.write_message(UPDATE_CHECK_CONTEXT, &message);
            }
            UpdateDecisionKind::NoUpdate | UpdateDecisionKind::AlreadyNotified => {}
        }

        // 內容沒變就回 304，不會重複判斷，也不會重複寫 log。
        self.save_update_etag(entry);
    }

    /// 失敗或跳過但算嘗試：下一次判斷剛好在下限滿的時候。先讀牆鐘再讀單調時鐘，單調時鐘滿 1 小時時牆鐘也滿了。
    fn note_update_attempt_failed(&self, st: &mut StepState) {
        st.update_last_failed_utc = Some(self.time.utc_now());
        st.update_last_eval_at = Some(self.time.timestamp());
        st.update_check_pending = false;
    }

    /// 選項關閉：排隊中的請求與通知都不做。下一次要等重新開啟之後的每小時判斷。
    /// 由 `flush_toasts` 在每一步結尾呼叫，不放在處理 `EngineCommand::SettingsChanged` 的地方：
    /// 步驟已經過了指令處理才關閉時，指令要到下一步才處理，排隊中的提示會先送出。
    pub(super) fn cancel_update_check(&self, st: &mut StepState) {
        st.update_check_pending = false;
        st.toasts.drop_notice();
    }

    /// 提示交給 App 之後（`on_toast`）才算通知過，才記已通知版本；鎖定中程式結束時，暫存的通知會消失。
    pub(super) fn on_update_notice_flushed(&self, st: &mut StepState) {
        if let Some(notice) = st.toasts.take_flushed_notice() {
            st.update_last_notified = Some(notice.version);
            self.raise_update_record(st);
        }
    }

    fn save_update_etag(&self, entry: Option<&HttpCacheEntry>) {
        hook_scope!("SaveUpdateEtag");
        let Some(entry) = entry else { return };
        if let Err(error) = attempt(|| self.cache.put_cache(entry)) {
            self.log_update_check_exception(&error);
        }
    }

    fn raise_update_record(&self, st: &StepState) {
        let record = UpdateCheckRecord {
            last_check_utc: st.update_last_check_utc,
            last_notified_version: st.update_last_notified.clone(),
        };
        self.raise(&self.shared.update_check_handlers, &record, "UpdateCheckRecorded 事件處理");
    }

    /// 限流與網路錯誤靜默，只有 api.log；其他失敗是未預期的，寫 error.log，同一種連續失敗只寫一次。
    fn log_update_check_failure(&self, st: &mut StepState, result: &ApiResult<ReleaseInfo>) {
        if matches!(result.outcome, ApiOutcome::RateLimited | ApiOutcome::NetworkError)
            || st.update_last_logged_outcome == Some(result.outcome)
        {
            return;
        }

        st.update_last_logged_outcome = Some(result.outcome);
        let message = engine_text::update_check_failed_log(&format!("{:?}", result.outcome), result.status_code);
        self.deps.error_log.write_message(UPDATE_CHECK_CONTEXT, &message);
    }

    fn log_bad_current_once(&self, st: &mut StepState) {
        if std::mem::replace(&mut st.update_bad_current_logged, true) {
            return;
        }

        let message = engine_text::update_check_bad_current_log(&self.deps.app_version);
        self.deps.error_log.write_message(UPDATE_CHECK_CONTEXT, &message);
    }

    /// cache.db 損毀要走重建（`report_unexpected`）；其他只寫 error.log，不跳橫幅，也不佔其他路徑跳橫幅的去重名額。
    fn log_update_check_exception(&self, error: &CoreError) {
        if error.is_database_corruption() {
            self.report_unexpected(UPDATE_CHECK_CONTEXT, error);
        } else {
            self.deps.error_log.write_without_banner(UPDATE_CHECK_CONTEXT, error);
        }
    }
}
