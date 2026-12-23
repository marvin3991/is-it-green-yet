//! 操作後追蹤（MonitorEngine.PostAction.cs；第二階段 spec §6、§8.1）：有回應的寫入之後用 E6 確認伺服器的實際狀態。重跑等到新的 attempt
//! （放棄條件、重新啟動後接著追、結束時轉成「完成時通知我」或直接發 N3）；取消等到完成（「取消中」與強制取消的等待）；
//! 被拒與取消的結果不確定只查一次 E6。
//!
//! 三種追蹤分開記（controller 的 ruling）：同一筆 run 可以同時有待確認的重跑與取消中，後來的寫入不會蓋掉另一種的
//! 送出前 attempt、通知旗標與放棄的計數。全部步驟專用：使用者操作只經由 `on_write_answered`（`user_effects`）
//! 交進來，唯一的例外是寫入路徑直接寫 DB 的 pending_reruns（§5.3 第 2 點）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::MonitorEngine;
use crate::data::PendingRerun;
use crate::discovery::{RepoClassification, SkipReason};
use crate::engine::state::{CancelTracking, PendingAction, RerunTracking, StepState};
use crate::engine::{CancellingInfo, PollTarget, TargetKind, WriteOutcome, action_rules};
use crate::error::attempt;
use crate::github::WriteAction;
use crate::models::{RefreshMode, RunInfo};
use crate::polling::interval_policy;
use crate::time::TimeSpan;
use crate::tracking::run_state_mapper;
use crate::{Result, tuning};

/// 啟動時略過 pending_reruns 讀不懂的一列時 error.log 的標題，後面接「（run N）」。
const PENDING_RERUN_SKIPPED_CONTEXT: &str = "略過讀不懂的待確認重跑";

impl MonitorEngine {
    /// 步驟裡套用一筆有回應的寫入（`on_write_answered`）：依動作與結果記進對應的追蹤（§6.2 第 1 點的表、§6.3）。
    pub(super) fn record_post_action(&self, st: &mut StepState, pending: &PendingAction) {
        use WriteAction::{Cancel, ForceCancel, RerunAll, RerunFailedJobs};
        use WriteOutcome::{Accepted, Uncertain};

        match (pending.action, pending.outcome) {
            (RerunFailedJobs | RerunAll, Accepted | Uncertain)
                if self.stopped_tracking_since_send(st, pending.repo_id) =>
            {
                // repo 在送出之後、套用之前被移除（remove_repo）或停止監看（on_stop_monitoring）：不追蹤；
                // 寫入路徑寫的那一列也刪掉，不留孤兒資料（delete_repo）。
                self.delete_pending_rerun(pending.run_id);
            }

            (RerunFailedJobs | RerunAll, Accepted | Uncertain) => {
                // 同 pending_reruns 的資料列（remember_pending_rerun）：App 內重跑一律自動「完成時通知我」（§8.1）。
                let rerun = RerunTracking {
                    run_id: pending.run_id,
                    repo_id: pending.repo_id,
                    previous_attempt: pending.previous_attempt,
                    requested_at_utc: pending.sent_at_utc,
                    sent_timestamp: Some(pending.sent_timestamp),
                    responses: 0,
                    notify: true,
                    missing_rounds: 0,
                };
                st.reruns.insert(pending.run_id, rerun);

                // 寫入路徑已經寫過一次，這裡再寫進當下的資料庫（§6.2 第 6 點）：送出之後、套用之前改名重建過時，那一列跟著舊的資料庫移走，
                // 重建時記憶體裡又還沒有這一筆。先記憶體後 DB：這裡又讀到損毀時，下一次重建由 write_back_pending_reruns 寫回。
                if let Err(error) = attempt(|| self.cache.upsert_pending_rerun(&pending_row(&rerun))) {
                    self.report_unexpected("寫入待確認的重跑", &error);
                }
            }

            (Cancel | ForceCancel, Accepted) if self.stopped_tracking_since_send(st, pending.repo_id) => {
                // 同上：之後不再輪詢這個 repo、看不到完成，記成取消中就一直清不掉（§6.3）。取消中只在記憶體，不記就好。
            }

            (Cancel, Accepted) => {
                // 已經在取消中就保留原本的受理時間：5 分鐘不重算（§6.4）。
                st.cancels.entry(pending.run_id).or_insert(accepted_cancel(pending, false));
            }

            (ForceCancel, Accepted) => {
                // 保留取消（E13）受理的時間，沒有就用這一次的；強制取消不再出現（計畫的差異表第 4 列）。
                st.cancels
                    .entry(pending.run_id)
                    .and_modify(|cancelling| cancelling.force_sent = true)
                    .or_insert(accepted_cancel(pending, true));
            }

            _ => {
                // 被拒、取消的結果不確定：不標成取消中，也不是待確認的重跑（§6.2）。
                st.align_once.insert(pending.run_id, pending.repo_id);
            }
        }
    }

    /// 寫入送出之後這個 repo 被移除或停止監看，清除待確認操作的時機（[`Self::forget_repo_post_actions`]）已經過了。
    /// 重建資料庫後清單還沒抓回來的不算。
    fn stopped_tracking_since_send(&self, st: &StepState, repo_id: i64) -> bool {
        match st.classes.get(&repo_id) {
            Some(class) => ends_post_actions(class),
            None => st.repo_list_fetched && !st.repos.contains_key(&repo_id),
        }
    }

    /// 讀 DB 之後（`load_from_database`）：pending_reruns 的每一筆重新追蹤，監看中的 repo 立即排 E6（§6.2 第 6 點）。
    /// 讀回的沒有送出的單調時間戳（不能跨程序比較）、回應次數從 0 起算，放棄只看回應次數。
    /// 執行中重建資料庫時記憶體裡已經有的保留原樣（送出的時間戳與回應次數比較完整）；repo 還沒重新抓回來的，
    /// 等它的 E4 回來由 `ensure_run_details` 排 E6。
    /// 讀不懂的資料列略過並寫 error.log（不刪：同一筆 run 再送重跑時整列覆蓋），不讓初始化一直重試，其他列照常追。
    pub(super) fn restore_pending_reruns(&self, st: &mut StepState) -> Result<()> {
        let rows = self.cache.get_pending_reruns(|run_id, error| {
            self.deps.error_log.write(&format!("{PENDING_RERUN_SKIPPED_CONTEXT}（run {run_id}）"), &error);
        })?;
        for row in rows {
            st.reruns.entry(row.run_id).or_insert(RerunTracking {
                run_id: row.run_id,
                repo_id: row.repo_id,
                previous_attempt: row.previous_attempt,
                requested_at_utc: row.requested_at,
                sent_timestamp: None,
                responses: 0,
                notify: row.notify,
                missing_rounds: 0,
            });
        }

        let monitored = st.reruns.values().filter(|rerun| st.is_monitored(rerun.repo_id));
        let targets: Vec<_> =
            monitored.map(|rerun| PollTarget::item(TargetKind::RunDetail, rerun.repo_id, rerun.run_id)).collect();
        for target in targets {
            let priority = self.priority_of(st, &target)?;
            st.scheduler.schedule_now(target, priority);
        }

        Ok(())
    }

    /// 執行中重建資料庫（`reset_after_database_recovery`）：記憶體裡待確認的重跑寫回新的資料庫，重新啟動後才接得上。
    /// 寫回失敗只回報：記憶體裡的追蹤照常保留，重建後面的重讀與重新排程照常做，監看不會因此停下。
    pub(super) fn write_back_pending_reruns(&self, st: &StepState) {
        let written =
            attempt(|| st.reruns.values().try_for_each(|rerun| self.cache.upsert_pending_rerun(&pending_row(rerun))));
        if let Err(error) = written {
            self.report_unexpected("寫回待確認的重跑", &error);
        }
    }

    /// 看到 run 的最新狀態（`apply_runs`，E4、E5、E6 哪一個先看到都算；E6 回 304 時看本地的資料）：判斷結束條件（§6.2）。
    /// 取消看到已完成就不再是取消中；重跑看到新的 attempt，或 run 不再是已完成，就結束並刪資料列（§8.1：新的 attempt 未完成時
    /// 轉成「完成時通知我」）。
    /// 回傳重跑在這一次就看到新的 attempt 已經完成、要在這次完成觀察直接走 N3 的 run（§8.1 第 3 步）。
    pub(super) fn observe_post_actions(&self, st: &mut StepState, runs: &[Arc<RunInfo>]) -> Result<HashSet<i64>> {
        let mut notify_on_completion = HashSet::new();
        for run in runs {
            // status 是 completed，或 status 本身是 startup_failure（同 §7.1 的「已完成」）。
            if st.cancels.contains_key(&run.id) && action_rules::is_finished(run) {
                st.cancels.shift_remove(&run.id);
            }

            let Some(rerun) = st.reruns.get(&run.id).copied() else { continue };

            // 用判定類別、不用 status 字串：status 本身是 startup_failure 的 run 算已完成（§7.1），不能當成重跑已經開始。
            let completed =
                run_state_mapper::category_of(run.status.as_deref(), run.conclusion.as_deref()).is_completed();
            if run.run_attempt <= rerun.previous_attempt && completed {
                continue;
            }

            self.end_rerun(st, run.id);
            if !rerun.notify {
                continue;
            }

            if completed {
                notify_on_completion.insert(run.id);
            } else {
                self.set_watched(st, run.id, true)?;
            }
        }

        Ok(notify_on_completion)
    }

    /// E6 有回應（200 或 304），結束條件已經判斷過之後：只查一次的結束；待確認的重跑累計回應次數，達到放棄條件就放棄並刪資料列，
    /// 不通知（§6.2 的放棄條件、§8.1 第 4 步）。回應次數只算 E6（同一筆 run），離線、限流等送不出去的期間不累計。
    pub(super) fn on_run_detail_answered(&self, st: &mut StepState, run_id: i64) {
        st.align_once.shift_remove(&run_id);
        let Some(rerun) = st.reruns.get_mut(&run_id) else { return };

        let responses = rerun.responses + 1;
        let timed_out =
            rerun.sent_timestamp.is_none_or(|sent| self.time.elapsed_since(sent) >= tuning::RERUN_CONFIRM_TIMEOUT);
        if responses >= tuning::RERUN_CONFIRM_MIN_RESPONSES && timed_out {
            self.end_rerun(st, run_id);
            return;
        }

        rerun.responses = responses;
    }

    /// E6 回 404：這筆 run 的所有待確認操作一起清除，pending_reruns 的資料列也刪掉（§6.2 第 5 點）。
    pub(super) fn forget_post_actions(&self, st: &mut StepState, run_id: i64) {
        st.align_once.shift_remove(&run_id);
        st.cancels.shift_remove(&run_id);
        if st.reruns.contains_key(&run_id) {
            self.end_rerun(st, run_id);
        }
    }

    /// repo 停止監看或被移除：它底下所有 run 的待確認操作一起清除（§6.2）。
    pub(super) fn forget_repo_post_actions(&self, st: &mut StepState, repo_id: i64) {
        for run_id in st.post_action_run_ids(repo_id) {
            self.forget_post_actions(st, run_id);
        }
    }

    /// 抓完一輪完整清單之後：repo 連續 `REMOVAL_CONFIRM_ROUNDS` 輪不在 `repos` 的待確認重跑一起清除
    /// （第二階段 spec §6.2，輪數同 spec §5.4）。重建資料庫時 `repos` 清空，這一輪沒列出的 repo 不會走 `remove_repo`；重新啟動後讀回的孤兒列也一樣。
    /// 只漏列一輪就清會掉「完成時通知我」的提示。輪數只記在記憶體，重新啟動後從 0 算。
    pub(super) fn forget_reruns_of_unknown_repos(&self, st: &mut StepState) {
        let mut gone = Vec::new();
        for rerun in st.reruns.values_mut() {
            rerun.missing_rounds = if st.repos.contains_key(&rerun.repo_id) { 0 } else { rerun.missing_rounds + 1 };
            if rerun.missing_rounds >= tuning::REMOVAL_CONFIRM_ROUNDS {
                gone.push(rerun.run_id);
            }
        }

        for run_id in gone {
            self.end_rerun(st, run_id);
        }
    }

    /// 待確認的重跑結束、放棄或清除：移出記憶體並刪 pending_reruns 的資料列。刪除失敗只寫 error.log（下一次啟動讀回後會再判斷一次）。
    fn end_rerun(&self, st: &mut StepState, run_id: i64) {
        st.reruns.shift_remove(&run_id);
        self.delete_pending_rerun(run_id);
    }

    fn delete_pending_rerun(&self, run_id: i64) {
        if let Err(error) = attempt(|| self.cache.delete_pending_rerun(run_id)) {
            self.report_unexpected("刪除待確認的重跑", &error);
        }
    }

    /// 操作後追蹤的 E6 間隔（§6.2 的表），都不看自動更新模式；有多種時取最短的，沒有回 `None`。
    /// 重跑：`ACTIVE_REPO_INTERVAL` × k，不套鎖定下限。取消：受理後 `CANCEL_GRACE_BEFORE_FORCE` 內 `ACTIVE_REPO_INTERVAL` × k，之後 `QUIET_MAX` × k，
    /// 套鎖定下限。只查一次的：同一次性目標的重試（`QUIET_MAX` × k，套鎖定下限），只在 E6 失敗、要退避重送時用得到。
    pub(super) fn post_action_interval(&self, st: &mut StepState, run_id: i64) -> Option<TimeSpan> {
        if !st.has_post_action(run_id) {
            return None;
        }

        let k = self.stretch(st);
        let periodic = |base, locked| interval_policy::periodic(base, RefreshMode::Auto, k, locked, false);
        let mut interval = None;
        if st.reruns.contains_key(&run_id) {
            interval = shorter(interval, periodic(tuning::ACTIVE_REPO_INTERVAL, false));
        }

        if let Some(cancelling) = st.cancels.get(&run_id) {
            let base =
                if self.cancel_grace_elapsed(cancelling) { tuning::QUIET_MAX } else { tuning::ACTIVE_REPO_INTERVAL };
            interval = shorter(interval, periodic(base, st.locked));
        }

        if st.align_once.contains_key(&run_id) {
            interval = shorter(interval, periodic(tuning::QUIET_MAX, st.locked));
        }

        interval
    }

    /// 取消（E13）受理已滿 `CANCEL_GRACE_BEFORE_FORCE`：用受理時的單調時間戳算（§6.4）。
    pub(super) fn cancel_grace_elapsed(&self, cancelling: &CancelTracking) -> bool {
        self.time.elapsed_since(cancelling.accepted_timestamp) >= tuning::CANCEL_GRACE_BEFORE_FORCE
    }
}

/// 這個分類代表 repo 不再監看，待確認的操作不用再追。第 6 條（Stale）不算：重建後本地沒有 run，要等 E4 的首次檢查才知道。
/// 其他略過原因不是暫時的：第 7、8 條要 E3 真的回來才判定（重建後還沒查過不判定），第 4、5 條是強制納入已遺失。
pub(super) fn ends_post_actions(class: &RepoClassification) -> bool {
    !class.monitored && class.reason != SkipReason::Stale
}

/// 快照的 `MonitorSnapshot::cancelling`：取消中的 run 與受理時間（§6.3）。
pub(super) fn cancelling_runs(st: &StepState) -> HashMap<i64, CancellingInfo> {
    st.cancels.iter().map(|(run_id, cancel)| (*run_id, cancel.info())).collect()
}

/// 兩個間隔取較短的；`None` 是沒有這一種。
pub(super) fn shorter(first: Option<TimeSpan>, second: Option<TimeSpan>) -> Option<TimeSpan> {
    first.into_iter().chain(second).min()
}

const fn accepted_cancel(pending: &PendingAction, force_sent: bool) -> CancelTracking {
    CancelTracking {
        repo_id: pending.repo_id,
        accepted_at_utc: pending.sent_at_utc,
        accepted_timestamp: pending.sent_timestamp,
        force_sent,
    }
}

const fn pending_row(rerun: &RerunTracking) -> PendingRerun {
    PendingRerun {
        run_id: rerun.run_id,
        repo_id: rerun.repo_id,
        previous_attempt: rerun.previous_attempt,
        requested_at: rerun.requested_at_utc,
        notify: rerun.notify,
    }
}
