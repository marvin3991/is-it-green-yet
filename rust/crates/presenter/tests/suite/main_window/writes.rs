use std::sync::Arc;

use iigy_core::engine::{ActionBlock, MonitorSnapshot, NotSentReason, WriteOutcome, WriteResult};
use iigy_core::filtering::RunRow;
use iigy_core::github::{WriteAction, WriteRejectReason};
use iigy_core::models::RunInfo;
use iigy_core::{CoreError, Result};
use iigy_presenter::dialogs::{ConfirmDialogView, ConfirmTone};
use iigy_presenter::main_window::run_menu::RunCommand;
use iigy_presenter::main_window::{MainEffect, SendWriteRequest};

use super::support::{World, actions, failed, in_progress, row, run, writable};

/// 第 2 次嘗試、失敗。
fn retried() -> RunRow {
    row(RunInfo { run_attempt: 2, ..run(1, "completed", Some("failure")) })
}

fn click(world: &mut World, action: WriteAction) -> ConfirmDialogView {
    assert!(world.main.open_run_menu(1));
    world.main.close_run_menu();
    match world.main.run_command(&world.host, RunCommand::Write(action)) {
        Some(MainEffect::ShowConfirm(view)) => view,
        other => panic!("{other:?}"),
    }
}

fn confirm(world: &mut World) -> SendWriteRequest {
    match world.main.answer_confirm(true) {
        Some(MainEffect::SendWrite(request)) => request,
        other => panic!("{other:?}"),
    }
}

/// 已經按下執行、還沒有結果。
fn sending() -> World {
    let mut world = World::showing(writable(vec![retried()]));
    click(&mut world, WriteAction::RerunAll);
    confirm(&mut world);
    world
}

fn can_rerun(world: &World) -> bool {
    world.row(1).write_actions.as_ref().expect("write actions").rerun_all.enabled
}

fn result(outcome: WriteOutcome) -> WriteResult {
    WriteResult { snapshot_sequence: 1, ..WriteResult::new(WriteAction::RerunAll, outcome) }
}

fn finish(world: &mut World, result: Result<WriteResult>) -> Option<MainEffect> {
    world.main.finish_send_write(&world.host, 1, result)
}

/// 第二階段 spec §9.2。
#[test]
fn 確認對話框寫明是哪一筆() {
    let mut world = World::showing(writable(vec![retried()]));
    let view = click(&mut world, WriteAction::RerunAll);
    let target = "octo-org/sample-app · CI #41\n第 2 次嘗試 · 分支 main\n\n";
    assert!(view.message.starts_with(target), "{}", view.message);
    assert_eq!(view.confirm_tone, ConfirmTone::Accent);
    assert_eq!(world.snackbar(), None);

    let mut world = World::showing(writable(vec![in_progress(1)]));
    assert_eq!(click(&mut world, WriteAction::Cancel).confirm_tone, ConfirmTone::Danger);
}

#[test]
fn 按不要就不送也不標記() {
    let mut world = World::showing(writable(vec![retried()]));
    click(&mut world, WriteAction::RerunAll);
    assert!(world.main.answer_confirm(false).is_none());
    assert!(can_rerun(&world));
    assert_eq!(world.snackbar(), None);
    assert!(world.main.answer_confirm(true).is_none(), "已經回答過");
}

/// 對話框開著時這筆 run 被別人重跑：送出的仍是對話框上的那一次，由引擎比對。
#[test]
fn 送出的是按下當時的嘗試次數() {
    let mut world = World::showing(writable(vec![retried()]));
    click(&mut world, WriteAction::RerunFailedJobs);
    let again = row(RunInfo { run_attempt: 3, ..run(1, "completed", Some("failure")) });
    world.apply(writable(vec![again]));
    let request = confirm(&mut world);
    assert_eq!((request.action, request.repo_id, request.run_id), (WriteAction::RerunFailedJobs, 100, 1));
    assert_eq!(request.expected_attempt, 2);
}

/// 第二階段 spec §9.4：同一筆 run 的寫入項目在送出期間停用。
#[test]
fn 確認後標成送出中() {
    let world = sending();
    assert_eq!(world.snackbar().as_deref(), Some("正在送出…"));
    let actions = world.row(1).write_actions.clone().expect("write actions");
    for action in [&actions.rerun_failed_jobs, &actions.rerun_all, &actions.cancel] {
        assert_eq!((action.enabled, action.reason.as_deref()), (false, Some("送出中")));
    }
}

/// 第二階段 spec §5.3 第 2 點：收到比寫入回傳時更新、而且不是送出中的快照才恢復。
#[test]
fn 已受理後等到更新的快照才恢復() {
    let mut world = sending();
    assert!(finish(&mut world, Ok(result(WriteOutcome::Accepted))).is_none());
    assert_eq!(world.snackbar().as_deref(), Some("已送出重跑。"));
    assert!(!can_rerun(&world));

    let at = |sequence| MonitorSnapshot { sequence, ..writable(vec![retried()]) };
    world.apply(at(1));
    assert!(!can_rerun(&world), "和回傳時同一份");
    let in_flight = actions(|actions| actions.rerun_all = ActionBlock::InFlight);
    world.apply(MonitorSnapshot { actions: Arc::new([(1, in_flight)].into()), ..at(2) });
    assert!(!can_rerun(&world), "引擎還沒從送出中移除");
    world.apply(at(3));
    assert!(can_rerun(&world));
}

#[test]
fn 結果回來之前已經有更新的快照時立即恢復() {
    let mut world = sending();
    world.apply(MonitorSnapshot { sequence: 2, ..writable(vec![retried()]) });
    assert!(!can_rerun(&world));
    finish(&mut world, Ok(result(WriteOutcome::Accepted)));
    assert!(can_rerun(&world));
}

/// 第二階段 spec §9.4：未送出用訊息條，被拒與結果不確定用錯誤對話框。
#[test]
fn 依結果用訊息條或錯誤對話框() {
    let mut world = sending();
    let offline = WriteResult { not_sent: Some(NotSentReason::Offline), ..result(WriteOutcome::NotSent) };
    assert!(finish(&mut world, Ok(offline)).is_none());
    assert_eq!(world.snackbar().as_deref(), Some("目前離線，沒有送出。"));

    let conflict = WriteResult {
        status_code: 409,
        rejected: Some(WriteRejectReason::Conflict),
        server_message: Some("already running".into()),
        ..result(WriteOutcome::Rejected)
    };
    for result in [conflict, result(WriteOutcome::Uncertain)] {
        let mut world = sending();
        let is_rejected = result.outcome == WriteOutcome::Rejected;
        let Some(MainEffect::ShowError(text)) = finish(&mut world, Ok(result)) else { panic!("no dialog") };
        assert_eq!(text.contains("already running"), is_rejected);
        assert_eq!(world.snackbar().as_deref(), Some("正在送出…"));
    }
}

/// 程式正在結束：不顯示（同複製失敗 log），標記清掉。
#[test]
fn 程式正在結束時不顯示結果() {
    let mut world = sending();
    let stopping = WriteResult { not_sent: Some(NotSentReason::ShuttingDown), ..result(WriteOutcome::NotSent) };
    assert!(finish(&mut world, Ok(stopping)).is_none());
    assert_eq!(world.snackbar().as_deref(), Some("正在送出…"));

    let mut world = sending();
    assert!(finish(&mut world, Err(CoreError::Cancelled)).is_none());
    assert!(can_rerun(&world));
    assert_eq!(world.host.error_log_text(), "");

    let mut world = sending();
    world.main.closed();
    assert!(finish(&mut world, Ok(result(WriteOutcome::Uncertain))).is_none());
}

#[test]
fn 對話框開著時程式結束就不送() {
    let mut world = World::showing(writable(vec![failed(1)]));
    click(&mut world, WriteAction::RerunAll);
    world.main.closed();
    assert!(world.main.answer_confirm(true).is_none());
}

/// 未預期的錯誤（含 panic）也要清掉送出中的標記，否則項目會一直停用。
#[test]
fn 未預期的錯誤清掉標記並提示() {
    let mut world = sending();
    assert!(finish(&mut world, Err(CoreError::Panic("boom".into()))).is_none());
    assert!(can_rerun(&world));
    assert_eq!(world.snackbar().as_deref(), Some("發生未預期的錯誤，已記錄到 error.log。"));
    assert!(world.host.error_log_text().contains("送出寫入"));
}
