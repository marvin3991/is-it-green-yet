use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::engine::MonitorSnapshot;
use iigy_core::filtering::RunRow;
use iigy_core::models::{RepoInfo, RunInfo};
use iigy_presenter::main_window::run_menu::RunCommand;
use iigy_presenter::main_window::{MainEffect, RowPart};

use super::support::{World, repo, row, run, snapshot, succeeded};

fn opened(effect: Option<MainEffect>) -> String {
    match effect {
        Some(MainEffect::OpenLink(uri)) => uri.to_string(),
        other => panic!("{other:?}"),
    }
}

/// spec §10.5、§10.6。
#[test]
fn 列上的連結各開到自己的頁面() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    for (part, expected) in [
        (RowPart::Repo, "https://github.com/octo-org/sample-app/actions"),
        (RowPart::Trigger, "https://github.com/octo-org/sample-app/commit/dcf27ad4e5f60718293a4b5c6d7e8f9012345678"),
        (RowPart::Branch, "https://github.com/octo-org/sample-app/tree/main"),
    ] {
        assert_eq!(opened(world.main.open_row_link(&world.host, 1, part)), expected);
    }
}

#[test]
fn 不可點的觸發說明沒有連結() {
    let scheduled = row(RunInfo { event: "schedule".into(), ..run(1, "completed", Some("success")) });
    let mut world = World::showing(snapshot(vec![scheduled]));
    assert_eq!((world.row(1).trigger_text.as_str(), world.row(1).trigger_link.is_none()), ("排程", true));
    assert!(world.main.open_row_link(&world.host, 1, RowPart::Trigger).is_none());
    assert_eq!(world.snackbar(), None);
}

/// spec §10.5：fork 顯示 owner:branch；不知道 fork 的網址時 chip 停用，不能開到本 repo 的同名分支。
#[test]
fn 不知道來源網址的fork分支不能點() {
    let fork = RunInfo {
        head_repo_id: 999,
        head_repo_full_name: Some("bob/sample-app".into()),
        ..run(1, "completed", Some("success"))
    };
    let mut world = World::showing(snapshot(vec![row(fork)]));
    let shown = world.row(1);
    assert_eq!((shown.branch_text.as_str(), shown.branch_link.is_none()), ("bob:main", true));
    assert!(world.main.open_row_link(&world.host, 1, RowPart::Branch).is_none());
}

/// spec §10.7：API 資料不應被當成任意網址開啟。
#[test]
fn 不是github的網址不開啟並寫記錄() {
    for (url, written) in [
        ("https://evil.example/x", "不開啟：https://evil.example/x"),
        ("http://github.com/x", "不開啟：http://github.com/x"),
        ("https://github.com:444/x", "不開啟：https://github.com:444/x"),
        // 解析不了的網址：同 C# 版，記錄裡是空的。
        ("not a url", "不開啟：\r\n"),
    ] {
        let bad = row(RunInfo { html_url: url.into(), ..run(1, "completed", Some("success")) });
        let mut world = World::showing(snapshot(vec![bad]));
        assert!(world.main.open_run(&world.host, 1).is_none(), "{url}");
        assert_eq!(world.snackbar().as_deref(), Some("這個連結不是 https://github.com/ 的網址，沒有開啟。"));
        let log = world.host.error_log_text();
        assert!(log.contains("開啟連結") && log.contains(written), "{url}: {log}");
    }
}

/// repo 的 html_url 不能用時，連結還在，點了提示不開啟（C# 的空相對 Uri）。
#[test]
fn repo網址解析不了時連結還在但不會開啟() {
    let broken = Arc::new(RepoInfo { html_url: String::new(), ..repo() });
    let mut world = World::showing(snapshot(vec![RunRow { repo: broken, ..succeeded(1) }]));
    for part in [RowPart::Repo, RowPart::Trigger, RowPart::Branch] {
        assert!(world.main.open_row_link(&world.host, 1, part).is_none());
        assert!(world.snackbar().is_some(), "{part:?}");
    }
}

#[test]
fn 瀏覽器開不起來時寫記錄並提示() {
    let mut world = World::new();
    let error = CoreError::Os { code: 1155, message: "no application".into() };
    world.main.finish_open_link(&world.host, Ok(()));
    assert_eq!(world.snackbar(), None);
    world.main.finish_open_link(&world.host, Err(error));
    assert_eq!(world.snackbar().as_deref(), Some("無法開啟瀏覽器，詳細內容已記錄到 error.log。"));
    assert!(world.host.error_log_text().contains("開啟連結失敗"));
}

#[test]
fn 選單的開啟項目() {
    let pulls = Arc::new([(1, vec![17, 18])].into());
    let pull = row(RunInfo { event: "pull_request".into(), ..run(1, "completed", Some("success")) });
    let mut world = World::showing(MonitorSnapshot { pull_request_numbers: pulls, ..snapshot(vec![pull]) });
    assert_eq!(world.row(1).trigger_tooltip.as_deref(), Some("Pull request #17、#18"));
    assert!(world.main.open_run_menu(1));
    for (command, expected) in [
        (RunCommand::OpenRun, "actions/runs/1"),
        (RunCommand::OpenPullRequest, "pull/17"),
        (RunCommand::OpenCommit, "commit/dcf27ad4e5f60718293a4b5c6d7e8f9012345678"),
    ] {
        let uri = opened(world.main.run_command(&world.host, command));
        assert_eq!(uri, format!("https://github.com/octo-org/sample-app/{expected}"));
    }
}

#[test]
fn 已經不在畫面上的列點了不做事() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    assert!(world.main.open_run(&world.host, 9).is_none());
    assert!(world.main.open_row_link(&world.host, 9, RowPart::Repo).is_none());
    assert!(world.main.run_command(&world.host, RunCommand::OpenRun).is_none(), "選單沒有開過");
    assert_eq!(world.snackbar(), None);
}
