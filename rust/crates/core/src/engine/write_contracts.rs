//! 寫入功能在引擎與 App 之間的型別（WriteContracts.cs；第二階段 spec §5.2、§7）。

use crate::github::{WriteAction, WriteRejectReason};
use crate::time::DateTimeOffset;

/// 一次寫入的結果分類（第二階段 spec §5.2）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WriteOutcome {
    /// 伺服器回 2xx；進入操作後追蹤。
    Accepted,
    /// 伺服器有回應但沒有執行（5xx 除外），原因在 `Rejected`；進入操作後追蹤。
    Rejected,
    /// 送出前就停下，請求沒有離開本機，原因在 `NotSent`；不進入操作後追蹤。
    NotSent,
    /// 請求可能已經生效：沒拿到回應（逾時、連線中斷、程式結束時被取消），或伺服器回 5xx（帶 `StatusCode`）；
    /// 進入操作後追蹤。
    Uncertain,
}

/// 「未送出」的原因（第二階段 spec §5.2 的表，順序同表），最後加上送出前的未預期例外。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NotSentReason {
    /// 寫入功能的開關是關的。
    WritesDisabled,
    NotLoggedIn,
    VersionError,
    /// 限流的全域暫停中（不是自動更新的「暫停」）。
    RateLimitPaused,
    Offline,
    /// 第二階段 spec §4 事先停用的情況。
    MissingPermission,
    /// 依第二階段 spec §7 這筆 run 現在不能做這個動作，原因代碼在 `Block`。
    Unavailable,
    /// 這筆 run 最新的 run_attempt 和確認對話框上的那一次不同。
    AttemptChanged,
    /// 同一筆 run 已經有一個寫入在送。
    InFlight,
    /// 找不到 repo 或 run：對話框開著時 repo 被靜音、略過、移出，或 run 已不存在。
    NotFound,
    /// 等待超過 `MutativeMaxQueueWait`（第二階段 spec §5.3）。
    QueueTimeout,
    /// App 結束時被取消；App 不顯示（同複製 log）。
    ShuttingDown,
    /// 送出前發生未預期的例外（已寫 error.log）。
    Unexpected,
}

/// 一列的某個動作能不能用（第二階段 spec §7）；`None` 是可以，其他是不能用的原因代碼。
/// 原因不放文字，由 App 轉成目前語言的文字，換介面語言時才能立即更新。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionBlock {
    None,

    // ── 共通條件（§7.2）：任一成立，四個動作都不能用 ──
    /// 這筆 run 已有操作在送出中。
    InFlight,
    /// 帳號的 scope 不夠、repo 沒有寫入權，或寫入已被停用（第二階段 spec §4）。
    MissingPermission,
    NotLoggedIn,
    VersionError,
    Offline,
    /// 限流的全域暫停中；自動更新的「暫停」不擋。
    RateLimitPaused,

    // ── 依 run 狀態（§7.1）──
    /// 還沒完成（未完成或等待），不能重跑。
    NotCompleted,
    /// 已完成，不能取消。
    Completed,
    /// 啟動失敗，可能根本沒有 job，不能重跑失敗的 job。
    NoRerunnableJobs,
    /// 結論是 success、skipped、neutral、stale 或不認得的值，沒有失敗的 job。
    NoFailedJobs,
    /// `action_required`：等待核准，只能到網頁上處理。
    AwaitingApproval,

    // ── 只限重跑（§7.3）──
    /// 已送出重跑，等待 GitHub 更新（還沒看到新的 attempt）。
    RerunPending,
    /// workflow 不是 active。
    WorkflowDisabled,
    /// created_at 超過 `RerunWindowDays` 天。
    TooOld,
    /// run_attempt ≥ `MaxReruns` + 1：可能已達重跑上限。
    RerunLimit,

    // ── 只限取消（§7.4、§6.4）──
    /// 已送出取消：一般取消在取消中時是這個；強制取消送出後，強制取消也是這個。
    CancelPending,
    /// 強制取消的出現條件（第二階段 spec §6.4）不成立：不在取消中、取消受理還沒超過 `CancelGraceBeforeForce`，
    /// 或 run 已經完成。
    ForceNotYet,
}

/// 一筆 run 的四個動作能不能用（第二階段 spec §7）。快照的 `actions` 以 run id 為鍵，
/// 同一份也是寫入送出前再檢查一次的可操作性查表（第二階段 spec §5.3）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunActions {
    pub repo_id: i64,
    /// 建立快照時這筆 run 最新的 run_attempt；送出前和確認對話框上的那一次比對。
    pub run_attempt: i32,
    pub rerun_failed_jobs: ActionBlock,
    pub rerun_all: ActionBlock,
    pub cancel: ActionBlock,
    /// 選單要不要出現「強制取消」（第二階段 spec §6.4）。
    pub show_force_cancel: bool,
    pub force_cancel: ActionBlock,
}

/// 「取消中」的 run（第二階段 spec §6.3）：只在記憶體，看到 status == completed 才清除。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CancellingInfo {
    /// 取消受理的時間（UTC），給 App 顯示用。
    pub accepted_at_utc: DateTimeOffset,
    /// 已經送出強制取消。
    pub force_sent: bool,
}

/// 引擎回給 App 的寫入結果（第二階段 spec §5.2、§9.4）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteResult {
    pub action: WriteAction,
    pub outcome: WriteOutcome,
    /// 伺服器回應的狀態碼；沒有回應（未送出、沒拿到回應的結果不確定）時是 0，5xx 的結果不確定帶狀態碼。
    pub status_code: i32,
    /// `Rejected` 時的原因（第二階段 spec §3.3）。
    pub rejected: Option<WriteRejectReason>,
    /// `NotSent` 時的原因。
    pub not_sent: Option<NotSentReason>,
    /// `NotSentReason::Unavailable` 時第二階段 spec §7 的原因代碼。
    pub block: Option<ActionBlock>,
    /// 伺服器回應的 message，原樣顯示。
    pub server_message: Option<String>,
    /// 權限不足時的 X-Accepted-GitHub-Permissions，組出缺少哪個權限的說明。
    pub accepted_permissions: Option<String>,
    /// 回傳當下最後一份已發布快照的 `sequence`；App 收到比它新的快照之前，這筆 run 的寫入項目維持停用。
    pub snapshot_sequence: i64,
}

impl WriteResult {
    /// 只有動作與結果，其他欄位都是空的。
    pub const fn new(action: WriteAction, outcome: WriteOutcome) -> Self {
        Self {
            action,
            outcome,
            status_code: 0,
            rejected: None,
            not_sent: None,
            block: None,
            server_message: None,
            accepted_permissions: None,
            snapshot_sequence: 0,
        }
    }
}
