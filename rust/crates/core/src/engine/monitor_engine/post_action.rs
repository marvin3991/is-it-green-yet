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
use crate::Result;
use crate::discovery::{RepoClassification, SkipReason};
use crate::engine::CancellingInfo;
use crate::engine::state::{CancelTracking, PendingAction, StepState};
use crate::models::RunInfo;
use crate::time::TimeSpan;

/// 啟動時略過 pending_reruns 讀不懂的一列時 error.log 的標題，後面接「（run N）」。
const PENDING_RERUN_SKIPPED_CONTEXT: &str = "略過讀不懂的待確認重跑";

impl MonitorEngine {
    /// 步驟裡套用一筆有回應的寫入（`on_write_answered`）：依動作與結果記進對應的追蹤（§6.2 第 1 點的表、§6.3）。
    pub(super) fn record_post_action(&self, st: &mut StepState, pending: &PendingAction) {
        // 先記憶體後 DB。已經在取消中就保留原本的受理時間：5 分鐘不重算（§6.4）。
        // catch：delete_pending_rerun（"刪除待確認的重跑"）與 upsert_pending_rerun（"寫入待確認的重跑"）各一個
        todo!("MonitorEngine.PostAction.cs:44-102")
    }

    /// 寫入送出之後這個 repo 被移除或停止監看，清除待確認操作的時機（[`Self::forget_repo_post_actions`]）已經過了。
    /// 重建資料庫後清單還沒抓回來的不算。
    fn stopped_tracking_since_send(&self, st: &StepState, repo_id: i64) -> bool {
        todo!("MonitorEngine.PostAction.cs:108-111")
    }

    /// 讀 DB 之後（`load_from_database`）：pending_reruns 的每一筆重新追蹤，監看中的 repo 立即排 E6（§6.2 第 6 點）。
    /// 讀回的沒有送出的單調時間戳（不能跨程序比較）、回應次數從 0 起算，放棄只看回應次數。
    /// 執行中重建資料庫時記憶體裡已經有的保留原樣（送出的時間戳與回應次數比較完整）；repo 還沒重新抓回來的，
    /// 等它的 E4 回來由 `ensure_run_details` 排 E6。
    /// 讀不懂的資料列略過並寫 error.log（不刪：同一筆 run 再送重跑時整列覆蓋），不讓初始化一直重試，其他列照常追。
    pub(super) fn restore_pending_reruns(&self, st: &mut StepState) -> Result<()> {
        todo!("MonitorEngine.PostAction.cs:126-141")
    }

    /// 執行中重建資料庫（`reset_after_database_recovery`）：記憶體裡待確認的重跑寫回新的資料庫，重新啟動後才接得上。
    /// 寫回失敗只回報：記憶體裡的追蹤照常保留，重建後面的重讀與重新排程照常做，監看不會因此停下。
    pub(super) fn write_back_pending_reruns(&self, st: &StepState) {
        // catch：整個迴圈一個（第一筆失敗就停）。report_unexpected("寫回待確認的重跑")
        todo!("MonitorEngine.PostAction.cs:147-160")
    }

    /// 看到 run 的最新狀態（`apply_runs`，E4、E5、E6 哪一個先看到都算；E6 回 304 時看本地的資料）：判斷結束條件（§6.2）。
    /// 取消看到已完成就不再是取消中；重跑看到新的 attempt，或 run 不再是已完成，就結束並刪資料列（§8.1：新的 attempt 未完成時
    /// 轉成「完成時通知我」）。
    /// 回傳重跑在這一次就看到新的 attempt 已經完成、要在這次完成觀察直接走 N3 的 run（§8.1 第 3 步）。
    pub(super) fn observe_post_actions(&self, st: &mut StepState, runs: &[Arc<RunInfo>]) -> Result<HashSet<i64>> {
        // 重跑的「完成」用判定類別、不用 status 字串：status 本身是 startup_failure 的 run 算已完成（§7.1），不能當成重跑已經開始。
        todo!("MonitorEngine.PostAction.cs:168-208")
    }

    /// E6 有回應（200 或 304），結束條件已經判斷過之後：只查一次的結束；待確認的重跑累計回應次數，達到放棄條件就放棄並刪資料列，
    /// 不通知（§6.2 的放棄條件、§8.1 第 4 步）。回應次數只算 E6（同一筆 run），離線、限流等送不出去的期間不累計。
    pub(super) fn on_run_detail_answered(&self, st: &mut StepState, run_id: i64) {
        todo!("MonitorEngine.PostAction.cs:214-231")
    }

    /// E6 回 404：這筆 run 的所有待確認操作一起清除，pending_reruns 的資料列也刪掉（§6.2 第 5 點）。
    pub(super) fn forget_post_actions(&self, st: &mut StepState, run_id: i64) {
        todo!("MonitorEngine.PostAction.cs:234-242")
    }

    /// repo 停止監看或被移除：它底下所有 run 的待確認操作一起清除（§6.2）。
    pub(super) fn forget_repo_post_actions(&self, st: &mut StepState, repo_id: i64) {
        todo!("MonitorEngine.PostAction.cs:245-251")
    }

    /// 抓完一輪完整清單之後：repo 連續 `REMOVAL_CONFIRM_ROUNDS` 輪不在 `repos` 的待確認重跑一起清除
    /// （第二階段 spec §6.2，輪數同 spec §5.4）。重建資料庫時 `repos` 清空，這一輪沒列出的 repo 不會走 `remove_repo`；重新啟動後讀回的孤兒列也一樣。
    /// 只漏列一輪就清會掉「完成時通知我」的提示。輪數只記在記憶體，重新啟動後從 0 算。
    pub(super) fn forget_reruns_of_unknown_repos(&self, st: &mut StepState) {
        todo!("MonitorEngine.PostAction.cs:258-272")
    }

    /// 待確認的重跑結束、放棄或清除：移出記憶體並刪 pending_reruns 的資料列。刪除失敗只寫 error.log（下一次啟動讀回後會再判斷一次）。
    fn end_rerun(&self, st: &mut StepState, run_id: i64) {
        // reruns 用 shift_remove。catch：report_unexpected("刪除待確認的重跑")
        todo!("MonitorEngine.PostAction.cs:275-286")
    }

    /// 操作後追蹤的 E6 間隔（§6.2 的表），都不看自動更新模式；有多種時取最短的，沒有回 `None`。
    /// 重跑：`ACTIVE_REPO_INTERVAL` × k，不套鎖定下限。取消：受理後 `CANCEL_GRACE_BEFORE_FORCE` 內 `ACTIVE_REPO_INTERVAL` × k，之後 `QUIET_MAX` × k，
    /// 套鎖定下限。只查一次的：同一次性目標的重試（`QUIET_MAX` × k，套鎖定下限），只在 E6 失敗、要退避重送時用得到。
    pub(super) fn post_action_interval(&self, st: &mut StepState, run_id: i64) -> Option<TimeSpan> {
        todo!("MonitorEngine.PostAction.cs:312-338")
    }

    /// 取消（E13）受理已滿 `CANCEL_GRACE_BEFORE_FORCE`：用受理時的單調時間戳算（§6.4）。
    pub(super) fn cancel_grace_elapsed(&self, cancelling: &CancelTracking) -> bool {
        todo!("MonitorEngine.PostAction.cs:341-342")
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
