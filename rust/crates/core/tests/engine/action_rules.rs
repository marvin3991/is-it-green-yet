//! ActionRulesTests.cs。

use iigy_core::engine::action_rules::{ActionContext, evaluate};
use iigy_core::engine::{ActionBlock, CancellingInfo, RunActions};
use iigy_core::models::{RunInfo, WorkflowInfo};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::fake_data;

const RUN_ID: i64 = 9001;

/// 共通條件都不成立、沒有送出中、沒有待確認的重跑、不在取消中。
const CLEAR: ActionContext = ActionContext {
    global_block: ActionBlock::None,
    in_flight: false,
    rerun_pending: false,
    cancelling: None,
    cancel_grace_elapsed: false,
};

fn now() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 29), (2, 0, 0), TimeSpan::ZERO)
}

fn cancel_accepted() -> CancellingInfo {
    CancellingInfo { accepted_at_utc: now() - TimeSpan::from_mins(1), force_sent: false }
}

fn run(status: Option<&str>, conclusion: Option<&str>) -> RunInfo {
    let created_at = now() - TimeSpan::from_days(1);
    RunInfo {
        id: RUN_ID,
        repo_id: fake_data::REPO_ID,
        workflow_id: fake_data::WORKFLOW_ID,
        workflow_name: Some(fake_data::WORKFLOW_NAME.to_owned()),
        path: fake_data::WORKFLOW_PATH.to_owned(),
        run_number: 42,
        run_attempt: 1,
        display_title: "Fix login button".to_owned(),
        event: "push".to_owned(),
        status: status.map(str::to_owned),
        conclusion: conclusion.map(str::to_owned),
        head_branch: Some("main".to_owned()),
        head_sha: fake_data::MAIN_SHA.to_owned(),
        head_repo_id: fake_data::REPO_ID,
        head_repo_full_name: Some(fake_data::REPO_NAME.to_owned()),
        head_repo_html_url: Some(format!("https://github.com/{}", fake_data::REPO_NAME)),
        actor_id: Some(fake_data::MY_ID),
        actor_login: Some(fake_data::MY_LOGIN.to_owned()),
        triggering_actor_login: Some(fake_data::MY_LOGIN.to_owned()),
        pull_request_numbers: Vec::new(),
        run_started_at: Some(created_at),
        created_at,
        updated_at: created_at,
        html_url: format!("https://github.com/{}/actions/runs/{RUN_ID}", fake_data::REPO_NAME),
    }
}

fn failed() -> RunInfo {
    run(Some("completed"), Some("failure"))
}

fn running() -> RunInfo {
    run(Some("in_progress"), None)
}

fn workflow(state: &str) -> WorkflowInfo {
    WorkflowInfo {
        repo_id: fake_data::REPO_ID,
        id: fake_data::WORKFLOW_ID,
        name: fake_data::WORKFLOW_NAME.to_owned(),
        path: fake_data::WORKFLOW_PATH.to_owned(),
        state: state.to_owned(),
        html_url: format!("https://github.com/{}/blob/main/{}", fake_data::REPO_NAME, fake_data::WORKFLOW_PATH),
    }
}

/// 本地有 active 的 workflow 時的結果。
fn check(run: &RunInfo, context: ActionContext) -> RunActions {
    evaluate(run, Some(&workflow("active")), now(), &context)
}

fn assert_all_blocked(actions: RunActions, block: ActionBlock) {
    assert_eq!(actions.rerun_failed_jobs, block);
    assert_eq!(actions.rerun_all, block);
    assert_eq!(actions.cancel, block);
    assert_eq!(actions.force_cancel, block);
    assert!(!actions.show_force_cancel);
}

// ── 依 run 狀態（第二階段 spec §7.1 表格，每一格一列）──────────────

#[test]
fn 依run狀態的可操作性照spec的表格() {
    use ActionBlock::{AwaitingApproval, Completed, NoFailedJobs, NoRerunnableJobs, None as Allowed, NotCompleted};
    let table = [
        (Some("queued"), None, NotCompleted, NotCompleted, Allowed),
        (Some("in_progress"), None, NotCompleted, NotCompleted, Allowed),
        (Some("requested"), None, NotCompleted, NotCompleted, Allowed),
        (Some("pending"), None, NotCompleted, NotCompleted, Allowed),
        (Some("brand_new_status"), None, NotCompleted, NotCompleted, Allowed),
        (None, None, NotCompleted, NotCompleted, Allowed),
        (Some("waiting"), None, NotCompleted, NotCompleted, Allowed),
        (Some("completed"), Some("failure"), Allowed, Allowed, Completed),
        (Some("completed"), Some("timed_out"), Allowed, Allowed, Completed),
        (Some("completed"), Some("startup_failure"), NoRerunnableJobs, Allowed, Completed),
        (Some("startup_failure"), None, NoRerunnableJobs, Allowed, Completed),
        (Some("startup_failure"), Some("startup_failure"), NoRerunnableJobs, Allowed, Completed),
        (Some("completed"), Some("cancelled"), Allowed, Allowed, Completed),
        (Some("completed"), Some("success"), NoFailedJobs, Allowed, Completed),
        (Some("completed"), Some("skipped"), NoFailedJobs, Allowed, Completed),
        (Some("completed"), Some("neutral"), NoFailedJobs, Allowed, Completed),
        (Some("completed"), Some("stale"), NoFailedJobs, Allowed, Completed),
        (Some("completed"), Some("brand_new"), NoFailedJobs, Allowed, Completed),
        (Some("completed"), None, NoFailedJobs, Allowed, Completed),
        (Some("completed"), Some("action_required"), AwaitingApproval, AwaitingApproval, Completed),
    ];

    for (status, conclusion, rerun_failed_jobs, rerun_all, cancel) in table {
        // 不在取消中：強制取消一律不出現（§6.4 的條件不成立）。
        let expected = RunActions {
            repo_id: fake_data::REPO_ID,
            run_attempt: 1,
            rerun_failed_jobs,
            rerun_all,
            cancel,
            show_force_cancel: false,
            force_cancel: ActionBlock::ForceNotYet,
        };
        assert_eq!(check(&run(status, conclusion), CLEAR), expected, "{status:?} {conclusion:?}");
    }
}

#[test]
fn 結果帶出run所屬的repo與最新的run_attempt() {
    let actions = check(&RunInfo { run_attempt: 3, ..failed() }, CLEAR);

    assert_eq!(actions.repo_id, fake_data::REPO_ID);
    assert_eq!(actions.run_attempt, 3);
}

// ── 共通條件（§7.2）────────────────────────────────────────────────

#[test]
fn 送出中時四個動作都停用() {
    let in_flight = ActionContext { in_flight: true, ..CLEAR };

    assert_all_blocked(check(&failed(), in_flight), ActionBlock::InFlight);
    assert_all_blocked(check(&running(), in_flight), ActionBlock::InFlight);

    // 送出中排在其他共通條件之前。
    let offline = ActionContext { global_block: ActionBlock::Offline, ..in_flight };
    assert_all_blocked(check(&failed(), offline), ActionBlock::InFlight);
}

#[test]
fn 缺權限時四個動作都停用() {
    let missing = ActionContext { global_block: ActionBlock::MissingPermission, ..CLEAR };

    assert_all_blocked(check(&failed(), missing), ActionBlock::MissingPermission);
    assert_all_blocked(check(&running(), missing), ActionBlock::MissingPermission);
}

// ── 只限重跑（§7.3）──────────────────────────────────────────────

#[test]
fn status是startup_failure算已完成不是未完成() {
    let run = run(Some("startup_failure"), None);

    let actions = check(&run, CLEAR);
    assert_eq!(actions.rerun_failed_jobs, ActionBlock::NoRerunnableJobs);
    assert_eq!(actions.rerun_all, ActionBlock::None);
    assert_eq!(actions.cancel, ActionBlock::Completed);

    // 已完成的 run 不出現強制取消，即使本地還記著取消中而且超過 5 分鐘。
    let cancelling =
        check(&run, ActionContext { cancelling: Some(cancel_accepted()), cancel_grace_elapsed: true, ..CLEAR });
    assert!(!cancelling.show_force_cancel);
}

#[test]
fn workflow停用不能重跑() {
    let disabled = workflow("disabled_manually");

    let actions = evaluate(&failed(), Some(&disabled), now(), &CLEAR);
    assert_eq!(actions.rerun_failed_jobs, ActionBlock::WorkflowDisabled);
    assert_eq!(actions.rerun_all, ActionBlock::WorkflowDisabled);
    assert_eq!(actions.cancel, ActionBlock::Completed);

    // 未完成的照樣是「還沒完成」（第一個成立的條件）；本地沒有 workflow 清單時不擋，由伺服器決定。
    assert_eq!(evaluate(&running(), Some(&disabled), now(), &CLEAR).rerun_all, ActionBlock::NotCompleted);
    assert_eq!(evaluate(&failed(), None, now(), &CLEAR).rerun_all, ActionBlock::None);
}

#[test]
fn 剛好30天還能重跑而30天又1秒不行() {
    let edge = now() - TimeSpan::from_days(tuning::RERUN_WINDOW_DAYS);

    let actions = check(&RunInfo { created_at: edge, ..failed() }, CLEAR);
    assert_eq!(actions.rerun_failed_jobs, ActionBlock::None);
    assert_eq!(actions.rerun_all, ActionBlock::None);

    let old = check(&RunInfo { created_at: edge - TimeSpan::from_secs(1), ..failed() }, CLEAR);
    assert_eq!(old.rerun_failed_jobs, ActionBlock::TooOld);
    assert_eq!(old.rerun_all, ActionBlock::TooOld);
    assert_eq!(old.cancel, ActionBlock::Completed);
}

#[test]
fn run_attempt是50還能重跑而51不行() {
    let fifty = check(&RunInfo { run_attempt: tuning::MAX_RERUNS, ..failed() }, CLEAR);
    assert_eq!(fifty.rerun_failed_jobs, ActionBlock::None);
    assert_eq!(fifty.rerun_all, ActionBlock::None);

    let fifty_one = check(&RunInfo { run_attempt: tuning::MAX_RERUNS + 1, ..failed() }, CLEAR);
    assert_eq!(fifty_one.rerun_failed_jobs, ActionBlock::RerunLimit);
    assert_eq!(fifty_one.rerun_all, ActionBlock::RerunLimit);
}

#[test]
fn 已有待確認的重跑時兩種重跑都停用而取消照run狀態() {
    let actions = check(&failed(), ActionContext { rerun_pending: true, ..CLEAR });

    assert_eq!(actions.rerun_failed_jobs, ActionBlock::RerunPending);
    assert_eq!(actions.rerun_all, ActionBlock::RerunPending);
    assert_eq!(actions.cancel, ActionBlock::Completed);
}

// ── 只限取消（§7.4、§6.4）──────────────────────────────────────────

#[test]
fn 取消中時取消停用而強制取消要等5分鐘() {
    let cancelling = ActionContext { cancelling: Some(cancel_accepted()), ..CLEAR };

    let early = check(&running(), cancelling);
    assert_eq!(early.cancel, ActionBlock::CancelPending);
    assert!(!early.show_force_cancel);
    assert_eq!(early.force_cancel, ActionBlock::ForceNotYet);

    let late = check(&running(), ActionContext { cancel_grace_elapsed: true, ..cancelling });
    assert_eq!(late.cancel, ActionBlock::CancelPending);
    assert!(late.show_force_cancel);
    assert_eq!(late.force_cancel, ActionBlock::None);
}

#[test]
fn 強制取消送出後不再出現() {
    let force_sent = CancellingInfo { force_sent: true, ..cancel_accepted() };

    let actions =
        check(&running(), ActionContext { cancelling: Some(force_sent), cancel_grace_elapsed: true, ..CLEAR });

    assert!(!actions.show_force_cancel);
    assert_eq!(actions.force_cancel, ActionBlock::CancelPending);
    assert_eq!(actions.cancel, ActionBlock::CancelPending);
}

#[test]
fn 取消超過5分鐘時離線強制取消仍出現但停用() {
    let offline = ActionContext {
        global_block: ActionBlock::Offline,
        cancelling: Some(cancel_accepted()),
        cancel_grace_elapsed: true,
        ..CLEAR
    };

    let actions = check(&running(), offline);

    assert!(actions.show_force_cancel);
    assert_eq!(actions.force_cancel, ActionBlock::Offline);
    assert_eq!(actions.cancel, ActionBlock::Offline);
    assert_eq!(actions.rerun_all, ActionBlock::Offline);
}

#[test]
fn waiting可以取消() {
    let actions = check(&run(Some("waiting"), None), CLEAR);

    assert_eq!(actions.cancel, ActionBlock::None);
    assert_eq!(actions.rerun_failed_jobs, ActionBlock::NotCompleted);
    assert_eq!(actions.rerun_all, ActionBlock::NotCompleted);
}

#[test]
fn action_required只能開啟run() {
    let actions = check(&run(Some("completed"), Some("action_required")), CLEAR);

    assert_eq!(actions.rerun_failed_jobs, ActionBlock::AwaitingApproval);
    assert_eq!(actions.rerun_all, ActionBlock::AwaitingApproval);
    assert_eq!(actions.cancel, ActionBlock::Completed);
    assert!(!actions.show_force_cancel);
    assert_eq!(actions.force_cancel, ActionBlock::ForceNotYet);
}
