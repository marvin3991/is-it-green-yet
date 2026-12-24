use std::sync::Arc;

use iigy_core::discovery::SkipReason;
use iigy_core::engine::{ActionBlock, EngineCommand, MonitorSnapshot, RepoStatusRow};
use iigy_core::github::WriteAction;
use iigy_core::models::RepoOverride;
use iigy_core::time::TimeSpan;
use iigy_core::tuning;
use iigy_presenter::main_window::run_menu::{RunCommand, RunMenuEntry, RunMenuItem, RunMenuView};

use super::support::{World, actions, failed, in_progress, repo, snapshot, succeeded, writable};

fn menu(world: &World) -> RunMenuView {
    world.view().run_menu.expect("menu")
}

fn commands(menu: &RunMenuView) -> Vec<Option<RunCommand>> {
    let command = |entry: &RunMenuEntry| match entry {
        RunMenuEntry::Item(item) => Some(item.command),
        RunMenuEntry::Separator => None,
    };
    menu.entries.iter().map(command).collect()
}

fn item(menu: &RunMenuView, command: RunCommand) -> RunMenuItem {
    let found = menu.entries.iter().find_map(|entry| match entry {
        RunMenuEntry::Item(item) if item.command == command => Some(item.clone()),
        _ => None,
    });
    found.unwrap_or_else(|| panic!("{command:?}"))
}

/// spec §10.9：寫入功能關閉時沒有分隔線，也沒有寫入的項目。
#[test]
fn 成功的run的選單() {
    use RunCommand as C;
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    assert!(world.main.open_run_menu(1));
    let menu = menu(&world);
    assert_eq!(commands(&menu), [C::OpenRun, C::OpenCommit, C::CopyRunUrl, C::MuteRepo].map(Some));
    assert!(!menu.has_check_column);
    assert_eq!(item(&menu, C::MuteRepo).text, "靜音此 repo");
}

#[test]
fn 失敗的run可以複製失敗log() {
    let mut world = World::showing(snapshot(vec![failed(1)]));
    assert!(world.main.open_run_menu(1));
    assert!(commands(&menu(&world)).contains(&Some(RunCommand::CopyFailedLog)));
}

/// 畫面上是勾號，報讀名稱加上「已標記」。有項目可以勾選時才留勾選欄。
#[test]
fn 未完成的run可以標記完成時通知() {
    let mut world = World::showing(snapshot(vec![in_progress(1)]));
    assert!(world.main.open_run_menu(1));
    let before = item(&menu(&world), RunCommand::ToggleWatch);
    assert_eq!((before.checked, before.accessible_name), (false, "這筆完成時通知我"));
    assert!(menu(&world).has_check_column);

    assert!(world.main.run_command(&world.host, RunCommand::ToggleWatch).is_none());
    // 選單開著的期間跟著快照更新；再點一次取消。
    world.apply(MonitorSnapshot { watched_run_ids: Arc::new([1].into()), ..snapshot(vec![in_progress(1)]) });
    let after = item(&menu(&world), RunCommand::ToggleWatch);
    assert_eq!((after.checked, after.text), (true, "這筆完成時通知我"));
    assert_eq!(after.accessible_name, "這筆完成時通知我，已標記");
    assert!(world.main.run_command(&world.host, RunCommand::ToggleWatch).is_none());
    let watched = |watched| EngineCommand::SetWatched { run_id: 1, watched };
    assert_eq!(world.host.take_posted(), [watched(true), watched(false)]);
}

/// 第二階段 spec §9.1：停用的項目用 tooltip 與報讀說明寫出原因；可以用的沒有。
#[test]
fn 寫入項目的啟用與停用原因() {
    let mut world = World::new();
    let blocked = actions(|actions| actions.cancel = ActionBlock::Completed);
    world.apply(MonitorSnapshot { actions: Arc::new([(1, blocked)].into()), ..writable(vec![failed(1)]) });
    assert!(world.main.open_run_menu(1));
    let menu = menu(&world);
    let write = |action| Some(RunCommand::Write(action));
    let expected =
        [None, write(WriteAction::RerunFailedJobs), write(WriteAction::RerunAll), write(WriteAction::Cancel)];
    assert!(commands(&menu).ends_with(&expected));

    let cancel = item(&menu, RunCommand::Write(WriteAction::Cancel));
    assert_eq!((cancel.text, cancel.enabled), ("取消這次執行", false));
    assert_eq!(cancel.disabled_reason.as_deref(), Some("已完成"));
    let rerun = item(&menu, RunCommand::Write(WriteAction::RerunAll));
    assert_eq!((rerun.enabled, rerun.disabled_reason), (true, None));
}

/// 第二階段 spec §6.4。
#[test]
fn 強制取消只在引擎說可以出現時出現() {
    let mut world = World::new();
    let force = actions(|actions| {
        actions.show_force_cancel = true;
        actions.force_cancel = ActionBlock::None;
    });
    world.apply(MonitorSnapshot { actions: Arc::new([(1, force)].into()), ..writable(vec![in_progress(1)]) });
    assert!(world.main.open_run_menu(1));
    assert!(item(&menu(&world), RunCommand::Write(WriteAction::ForceCancel)).enabled);
}

/// 延後的重排強制套用、那筆 run 也不在快照裡了：開著的選單仍然是原本那一筆，不會換成別筆。
#[test]
fn 選單開著時那筆run消失也不會換成別筆() {
    let mut world = World::showing(snapshot(vec![succeeded(1), succeeded(2)]));
    assert!(world.main.open_run_menu(1));
    world.apply(snapshot(vec![succeeded(2)]));
    world.advance(tuning::REORDER_FREEZE_MAX + TimeSpan::from_secs(1));
    assert_eq!(world.row_ids(), [2]);
    assert!(world.view().run_menu.is_some());

    // 選單先關掉，項目的動作才執行。
    world.main.close_run_menu();
    assert!(world.main.run_command(&world.host, RunCommand::MuteRepo).is_none());
    assert_eq!(world.host.take_posted().len(), 1);
    assert_eq!(world.view().run_menu, None);
}

/// 同一筆 run 又出現時，選單仍作用在同一個 run id。
#[test]
fn 正在移除的列也可以開選單() {
    let mut world = World::showing(snapshot(vec![in_progress(1)]));
    world.main.set_pointer_over_row_button(true);
    world.apply(snapshot(vec![]));
    assert_eq!(world.row_ids(), [1]);
    assert!(world.main.open_run_menu(1));
    assert!(world.main.run_command(&world.host, RunCommand::ToggleWatch).is_none());
    assert_eq!(world.host.take_posted(), [EngineCommand::SetWatched { run_id: 1, watched: true }]);
}

#[test]
fn 開選單會選取那一列而不在畫面上的列不開() {
    let mut world = World::showing(snapshot(vec![succeeded(1), succeeded(2)]));
    assert!(world.main.open_run_menu(2));
    assert_eq!(world.view().run_list.selected_run_id, Some(2));
    world.main.close_run_menu();
    assert!(!world.main.open_run_menu(9));
    assert_eq!(world.view().run_menu, None);
    assert_eq!(world.view().run_list.selected_run_id, Some(2));
}

/// spec §10.9：保留原本的強制納入值。
#[test]
fn 靜音repo保留強制納入的設定() {
    let mut world = World::new();
    let status = RepoStatusRow {
        repo: Arc::new(repo()),
        monitored: true,
        reason: SkipReason::None,
        can_force_include: true,
        override_: RepoOverride { muted: false, force_included: true },
        problem_note: None,
    };
    world.apply(MonitorSnapshot { repos: Arc::new(vec![status]), ..snapshot(vec![succeeded(1)]) });
    assert!(world.main.open_run_menu(1));
    assert!(world.main.run_command(&world.host, RunCommand::MuteRepo).is_none());
    let value = RepoOverride { muted: true, force_included: true };
    assert_eq!(world.host.take_posted(), [EngineCommand::SetOverride { repo_id: 100, value }]);
    assert_eq!(world.snackbar().as_deref(), Some("已靜音 octo-org/sample-app，可到 repo 管理取消。"));
}

/// 快照剛好在按下之前停用或拿掉項目：不能用的不做事，不會送出引擎一定會擋下的寫入。
#[test]
fn 已經停用或不再出現的項目按了不做事() {
    let mut world = World::showing(writable(vec![failed(1)]));
    assert!(world.main.open_run_menu(1));
    let rerun = RunCommand::Write(WriteAction::RerunAll);
    let offline = actions(|actions| actions.rerun_all = ActionBlock::Offline);
    world.apply(MonitorSnapshot { actions: Arc::new([(1, offline)].into()), ..writable(vec![failed(1)]) });
    assert!(!item(&menu(&world), rerun).enabled);
    assert!(world.main.run_command(&world.host, rerun).is_none());
    assert!(world.main.run_command(&world.host, RunCommand::Write(WriteAction::ForceCancel)).is_none());
    assert!(world.main.run_command(&world.host, RunCommand::OpenPullRequest).is_none());

    // 別人重跑了：不再是失敗，沒有 log 可以複製，只能標記。
    world.apply(writable(vec![in_progress(1)]));
    assert!(world.main.run_command(&world.host, RunCommand::CopyFailedLog).is_none());
    assert_eq!(world.snackbar(), None);
    assert!(world.main.run_command(&world.host, rerun).is_some());
}
