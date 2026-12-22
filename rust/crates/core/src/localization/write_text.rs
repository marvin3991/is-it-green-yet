//! 寫入操作的畫面文字（WriteText.cs；第二階段 spec §9.1～§9.4、§9.6）：選單項目、停用原因、確認對話框、送出中、結果與「取消中」。
//! 純函式，語言一律明確傳入。
//!
//! 每個列舉值都有自己的一項，不寫 `_ =>`：新增列舉值卻沒有加文字時編譯不過，不會落到通用的說法。

use std::borrow::Cow;

use super::{AppLanguage, TextTable, format, of};
use crate::engine::{ActionBlock, NotSentReason, WriteOutcome, WriteResult};
use crate::github::{WriteAction, WriteRejectReason};
use crate::{is_blank, tuning};

/// 權限不足的 403 沒有帶 X-Accepted-GitHub-Permissions 時寫出的權限：四個寫入端點都要 fine-grained 的 Actions: write
/// （第二階段 spec §3.1 [W1]、[W6]），寫法同那個標頭（例如 `actions=write`）。
const ACTIONS_WRITE_PERMISSION: &str = "actions=write";

/// 對話框裡的分行與分段（同其他錯誤訊息的寫法，例如 `startup_failed`）。
const LINE_BREAK: &str = "\n";
const PARAGRAPH_BREAK: &str = "\n\n";

/// 沒有狀態碼（連線層錯誤）時記 0（同 `GitHubClient`）。
const NO_STATUS_CODE: i32 = 0;

/// 確認對話框上寫明是哪一筆 run（第二階段 spec §9.2）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmTarget {
    pub repo_full_name: String,
    /// 畫面上的 workflow 名稱（同清單第二行）。
    pub workflow: String,
    pub run_number: i32,
    /// 第幾次嘗試；確認後當成 `expected_attempt` 送出（第二階段 spec §5.1）。
    pub attempt: i32,
    /// 畫面上的分支（fork 是 `owner:branch`）；沒有 head_branch 時是 `None`。
    pub branch: Option<String>,
}

/// 確認對話框的文字（第二階段 spec §9.2），在開啟當下用目前語言組好；開著時切換語言不更新。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmText {
    pub title: &'static str,
    /// repo · workflow #run_number，換行後是第幾次嘗試與分支。
    pub target: String,
    pub body: String,
    /// 右邊執行按鈕的文字。
    pub confirm_label: &'static str,
    /// 左邊「不要」的文字。
    pub cancel_label: &'static str,
    /// 執行按鈕用 Danger 樣式（取消類）；否則用 Accent（重跑類）。
    pub danger: bool,
}

/// 寫入結果要顯示的文字（第二階段 spec §9.4）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultText {
    /// 用錯誤對話框顯示（被拒、結果不確定）；否則用訊息條（已受理、未送出）。
    pub as_dialog: bool,
    pub text: String,
}

/// run 選單的項目文字（第二階段 spec §9.1）。
pub fn menu_label(action: WriteAction, language: AppLanguage) -> &'static str {
    let text = of(language);
    match action {
        WriteAction::RerunFailedJobs => text.menu_rerun_failed_jobs,
        WriteAction::RerunAll => text.menu_rerun_all,
        WriteAction::Cancel => text.menu_cancel_run,
        WriteAction::ForceCancel => text.menu_force_cancel,
    }
}

/// 停用的原因（第二階段 spec §7 的原因代碼），放在停用項目的 tooltip 與報讀說明。[`ActionBlock::None`]（可以用）是空字串。
/// 缺少權限時加上「到設定頁按『檢查連線』可以重新檢查」（第二階段 spec §4.3）。
pub fn block(block: ActionBlock, language: AppLanguage) -> Cow<'static, str> {
    let text = of(language);
    let reason = match block {
        ActionBlock::None => "",
        ActionBlock::InFlight => text.action_block_in_flight,
        ActionBlock::MissingPermission => {
            return [text.action_block_missing_permission, text.action_block_check_connection_hint].concat().into();
        }
        ActionBlock::NotLoggedIn => text.action_block_not_logged_in,
        ActionBlock::VersionError => text.action_block_version_error,
        ActionBlock::Offline => text.action_block_offline,
        ActionBlock::RateLimitPaused => text.action_block_rate_limit_paused,
        ActionBlock::NotCompleted => text.action_block_not_completed,
        ActionBlock::Completed => text.action_block_completed,
        ActionBlock::NoRerunnableJobs => text.action_block_no_rerunnable_jobs,
        ActionBlock::NoFailedJobs => text.action_block_no_failed_jobs,
        ActionBlock::AwaitingApproval => text.action_block_awaiting_approval,
        ActionBlock::RerunPending => text.action_block_rerun_pending,
        ActionBlock::WorkflowDisabled => text.action_block_workflow_disabled,
        ActionBlock::TooOld => {
            return format(text.action_block_too_old, &[&tuning::RERUN_WINDOW_DAYS.to_string()]).into();
        }
        ActionBlock::RerunLimit => text.action_block_rerun_limit,
        ActionBlock::CancelPending => text.action_block_cancel_pending,
        ActionBlock::ForceNotYet => {
            let minutes = tuning::CANCEL_GRACE_BEFORE_FORCE.total_minutes().to_string();
            return format(text.action_block_force_not_yet, &[&minutes]).into();
        }
    };
    reason.into()
}

/// 確認對話框（第二階段 spec §9.2）：標題、是哪一筆、說明的重點、左「不要」與右邊的執行按鈕。
/// 取消類的執行按鈕用 Danger 樣式，重跑類用 Accent。
pub fn confirm(action: WriteAction, target: &ConfirmTarget, language: AppLanguage) -> ConfirmText {
    let text = of(language);
    let max_reruns = tuning::MAX_RERUNS.to_string();
    let (title, body, button) = match action {
        WriteAction::RerunFailedJobs => (
            text.confirm_rerun_failed_jobs_title,
            format(text.confirm_rerun_failed_jobs_body, &[&max_reruns]),
            text.confirm_rerun_failed_jobs_button,
        ),
        WriteAction::RerunAll => (
            text.confirm_rerun_all_title,
            format(text.confirm_rerun_all_body, &[&max_reruns]),
            text.confirm_rerun_all_button,
        ),
        WriteAction::Cancel => {
            (text.confirm_cancel_run_title, text.confirm_cancel_run_body.to_owned(), text.confirm_cancel_run_button)
        }
        WriteAction::ForceCancel => (
            text.confirm_force_cancel_title,
            text.confirm_force_cancel_body.to_owned(),
            text.confirm_force_cancel_button,
        ),
    };

    ConfirmText {
        title,
        target: target_text(target, text),
        body,
        confirm_label: button,
        cancel_label: text.confirm_no,
        danger: is_cancel(action),
    }
}

/// 寫入結果的顯示（第二階段 spec §9.4）：已受理與未送出用訊息條，被拒與結果不確定用錯誤對話框。
/// 程式正在結束（未送出：[`NotSentReason::ShuttingDown`]）回 `None`，不顯示（同複製 log）。
pub fn result(result: &WriteResult, language: AppLanguage) -> Option<ResultText> {
    let text = of(language);
    let (as_dialog, text) = match result.outcome {
        WriteOutcome::Accepted => (false, accepted_text(result.action, text).to_owned()),
        WriteOutcome::Rejected => (true, rejected_text(result, text)),
        WriteOutcome::NotSent => (false, not_sent_text(result, language)?),
        WriteOutcome::Uncertain => (true, uncertain_text(result, text)),
    };
    Some(ResultText { as_dialog, text })
}

/// 確認之後、結果回來之前的訊息條（第二階段 spec §9.4）。
pub fn sending(language: AppLanguage) -> &'static str {
    of(language).write_sending
}

/// 「取消中」（第二階段 spec §9.3）：狀態的文字、tooltip、報讀名稱與時間欄共用。
pub fn cancelling(language: AppLanguage) -> &'static str {
    of(language).row_cancelling
}

/// repo · workflow #run_number，換行後是「第 N 次嘗試 · 分支 x」；沒有分支時只寫第幾次嘗試。
fn target_text(target: &ConfirmTarget, text: &TextTable) -> String {
    let run = format(text.confirm_target, &[&target.repo_full_name, &target.workflow, &target.run_number.to_string()]);
    let attempt = target.attempt.to_string();
    let attempt = match present(target.branch.as_deref()) {
        Some(branch) => format(text.confirm_attempt_branch, &[&attempt, branch]),
        None => format(text.row_attempt, &[&attempt]),
    };
    [run.as_str(), LINE_BREAK, &attempt].concat()
}

/// 已受理：重跑與取消各一句（強制取消同取消）。
fn accepted_text(action: WriteAction, text: &TextTable) -> &'static str {
    if is_cancel(action) { text.write_accepted_cancel } else { text.write_accepted_rerun }
}

/// 被拒：§3.3 的分類各一句，伺服器有 message 時另起一段附上原文（不改寫）。
fn rejected_text(result: &WriteResult, text: &TextTable) -> String {
    // 引擎一定會帶原因（write_contracts）；沒有時同引擎的分類，當成「被拒：其他」。
    let reason = match result.rejected.unwrap_or(WriteRejectReason::Other) {
        WriteRejectReason::RateLimited => text.write_rejected_rate_limited.to_owned(),
        WriteRejectReason::Unauthorized => text.write_rejected_unauthorized.to_owned(),
        WriteRejectReason::InsufficientPermission => format(
            text.write_rejected_insufficient_permission,
            &[present(result.accepted_permissions.as_deref()).unwrap_or(ACTIONS_WRITE_PERMISSION)],
        ),
        WriteRejectReason::Forbidden => text.write_rejected_forbidden.to_owned(),
        WriteRejectReason::NotFound => text.write_rejected_not_found.to_owned(),
        WriteRejectReason::Conflict => text.write_rejected_conflict.to_owned(),
        WriteRejectReason::Unprocessable => text.write_rejected_unprocessable.to_owned(),
        WriteRejectReason::Moved => text.write_rejected_moved.to_owned(),
        WriteRejectReason::Other => format(text.write_rejected_generic, &[&status_text(result.status_code, text)]),
    };
    with_server_message(reason, result, text)
}

/// 結果不確定：沒拿到回應（狀態碼 0）是 §9.4 的原文；收到 5xx（§3.3 第 11 列）時寫出狀態碼，不說「沒有收到回應」，
/// 伺服器有 message 時同被拒另起一段附上原文。
fn uncertain_text(result: &WriteResult, text: &TextTable) -> String {
    if result.status_code == NO_STATUS_CODE {
        return text.write_uncertain.to_owned();
    }
    let explanation = format(text.write_uncertain_server_error, &[&status_text(result.status_code, text)]);
    with_server_message(explanation, result, text)
}

fn with_server_message(explanation: String, result: &WriteResult, text: &TextTable) -> String {
    match present(result.server_message.as_deref()) {
        Some(message) => {
            [explanation.as_str(), PARAGRAPH_BREAK, &format(text.write_server_message, &[message])].concat()
        }
        None => explanation,
    }
}

/// 未送出：第二階段 spec §5.2 的原因各一句；程式正在結束回 `None`。
fn not_sent_text(result: &WriteResult, language: AppLanguage) -> Option<String> {
    let text = of(language);

    // 引擎一定會帶原因（write_contracts）；沒有時當成送出前的未預期錯誤。
    let reason = match result.not_sent.unwrap_or(NotSentReason::Unexpected) {
        NotSentReason::WritesDisabled => text.write_not_sent_writes_disabled,
        NotSentReason::NotLoggedIn => text.write_not_sent_not_logged_in,
        NotSentReason::VersionError => text.write_not_sent_version_error,
        NotSentReason::RateLimitPaused => text.write_not_sent_rate_limit_paused,
        NotSentReason::Offline => text.write_not_sent_offline,
        NotSentReason::MissingPermission => text.write_not_sent_missing_permission,

        // 不能操作時引擎帶 §7 的原因代碼；沒帶（不該發生）時同未預期錯誤，不寫出空的原因。
        NotSentReason::Unavailable => match result.block {
            Some(reason) if reason != ActionBlock::None => {
                return Some(format(text.write_not_sent_unavailable, &[&block(reason, language)]));
            }
            _ => text.write_not_sent_unexpected,
        },
        NotSentReason::AttemptChanged => text.write_not_sent_attempt_changed,
        NotSentReason::InFlight => text.write_not_sent_in_flight,
        NotSentReason::NotFound => text.write_not_sent_not_found,
        NotSentReason::QueueTimeout => text.write_not_sent_queue_timeout,
        NotSentReason::ShuttingDown => return None,
        NotSentReason::Unexpected => text.write_not_sent_unexpected,
    };
    Some(reason.to_owned())
}

/// 取消類（E13、E14）或重跑類（E11、E12）：確認對話框的危險樣式與已受理的文字都看它。
const fn is_cancel(action: WriteAction) -> bool {
    match action {
        WriteAction::RerunFailedJobs | WriteAction::RerunAll => false,
        WriteAction::Cancel | WriteAction::ForceCancel => true,
    }
}

fn status_text(status_code: i32, text: &TextTable) -> String {
    if status_code == NO_STATUS_CODE {
        text.common_connection_failed.to_owned()
    } else {
        format(text.common_status_code, &[&status_code.to_string()])
    }
}

/// 沒有值與只有空白都當成沒有。
fn present(text: Option<&str>) -> Option<&str> {
    text.filter(|text| !is_blank(text))
}
