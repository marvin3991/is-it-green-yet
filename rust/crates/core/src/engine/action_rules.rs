//! 每一列的四個寫入動作能不能用（ActionRules.cs；第二階段 spec §7）。
//!
//! 純函式：依序檢查，第一個成立的條件就是結果。status／conclusion 的字串比對同 `tracking::classify`（區分大小寫）。

use super::{ActionBlock, CancellingInfo, RunActions};
use crate::models::{RunInfo, WorkflowInfo};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tuning;

/// 建立快照時，一筆 run 在 run 狀態以外、會影響寫入動作的狀態（第二階段 spec §7）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionContext {
    /// §7.2 的共通條件（缺少權限、未登入、版本錯誤、離線、限流暫停）；都不成立是 [`ActionBlock::None`]。
    pub global_block: ActionBlock,
    /// 這筆 run 已有寫入在送出中（§5.3）。
    pub in_flight: bool,
    /// 已有待確認的重跑，還沒看到新的 attempt（§6.2）。
    pub rerun_pending: bool,
    /// 取消中（§6.3）；不在取消中是 `None`。
    pub cancelling: Option<CancellingInfo>,
    /// 取消受理已超過 [`tuning::CANCEL_GRACE_BEFORE_FORCE`]（§6.4）。
    pub cancel_grace_elapsed: bool,
}

const COMPLETED: &str = "completed";
const STARTUP_FAILURE: &str = "startup_failure";
const FAILURE: &str = "failure";
const TIMED_OUT: &str = "timed_out";
const CANCELLED: &str = "cancelled";
const ACTION_REQUIRED: &str = "action_required";

/// 第 1 次執行；重跑上限是它加上 [`tuning::MAX_RERUNS`] 次重跑（§7.3）。
const FIRST_ATTEMPT: i32 = 1;

const RERUN_WINDOW: TimeSpan = TimeSpan::from_days(tuning::RERUN_WINDOW_DAYS);

pub fn evaluate(
    run: &RunInfo,
    workflow: Option<&WorkflowInfo>,
    now_utc: DateTimeOffset,
    context: &ActionContext,
) -> RunActions {
    let finished = is_finished(run);
    let force_sent = context.cancelling.is_some_and(|cancelling| cancelling.force_sent);

    // 強制取消要不要出現另外算（§6.4）：共通條件成立時照樣出現、只是停用，例如取消超過 5 分鐘時離線。
    let show_force_cancel = context.cancelling.is_some() && !force_sent && context.cancel_grace_elapsed && !finished;

    // 共通條件（§7.2）：送出中優先，其次是其他共通條件；任一成立，四個動作都不能用。
    let common = if context.in_flight { ActionBlock::InFlight } else { context.global_block };
    if common != ActionBlock::None {
        return RunActions {
            repo_id: run.repo_id,
            run_attempt: run.run_attempt,
            rerun_failed_jobs: common,
            rerun_all: common,
            cancel: common,
            show_force_cancel,
            force_cancel: common,
        };
    }

    let force_cancel = if show_force_cancel {
        ActionBlock::None
    } else if force_sent {
        // 強制取消送出後不再出現，原因是「已送出取消」（第二階段實作計畫「和 spec 的差異與補充」第 4 列）。
        ActionBlock::CancelPending
    } else {
        ActionBlock::ForceNotYet
    };

    RunActions {
        repo_id: run.repo_id,
        run_attempt: run.run_attempt,
        rerun_failed_jobs: rerun(run, workflow, now_utc, context, true),
        rerun_all: rerun(run, workflow, now_utc, context, false),
        cancel: cancel(context, finished),
        show_force_cancel,
        force_cancel,
    }
}

/// 重跑失敗的 job（E11）或整個 run 重跑（E12）：§7.1 與 §7.3。
fn rerun(
    run: &RunInfo,
    workflow: Option<&WorkflowInfo>,
    now_utc: DateTimeOffset,
    context: &ActionContext,
    failed_jobs_only: bool,
) -> ActionBlock {
    let conclusion = run.conclusion.as_deref();
    if !is_finished(run) {
        return ActionBlock::NotCompleted;
    }

    if conclusion == Some(ACTION_REQUIRED) {
        return ActionBlock::AwaitingApproval;
    }

    if context.rerun_pending {
        return ActionBlock::RerunPending;
    }

    if failed_jobs_only {
        // 啟動失敗時可能根本沒有 job（P1 §10.9）。
        if run.status.as_deref() == Some(STARTUP_FAILURE) || conclusion == Some(STARTUP_FAILURE) {
            return ActionBlock::NoRerunnableJobs;
        }

        // cancelled 能不能重跑失敗的 job 官方頁沒寫，先開放（§7.1，實測 R7）。
        if !matches!(conclusion, Some(FAILURE | TIMED_OUT | CANCELLED)) {
            return ActionBlock::NoFailedJobs;
        }
    }

    // 本地沒有這個 workflow 時不擋，由伺服器決定。
    if workflow.is_some_and(|workflow| !workflow.is_active()) {
        return ActionBlock::WorkflowDisabled;
    }

    if now_utc - run.created_at > RERUN_WINDOW {
        return ActionBlock::TooOld;
    }

    if run.run_attempt >= tuning::MAX_RERUNS + FIRST_ATTEMPT { ActionBlock::RerunLimit } else { ActionBlock::None }
}

/// 取消（E13）：§7.1 與 §7.4。
fn cancel(context: &ActionContext, finished: bool) -> ActionBlock {
    if context.cancelling.is_some() {
        return ActionBlock::CancelPending;
    }

    if finished { ActionBlock::Completed } else { ActionBlock::None }
}

/// 已完成：status 是 completed，或 status 本身是 startup_failure（P1 判成失敗，§7.1 不歸到「未完成」）。
/// 取消中的結束條件也用它（`MonitorEngine` 的操作後追蹤，§6.3）。
pub fn is_finished(run: &RunInfo) -> bool {
    matches!(run.status.as_deref(), Some(COMPLETED | STARTUP_FAILURE))
}
