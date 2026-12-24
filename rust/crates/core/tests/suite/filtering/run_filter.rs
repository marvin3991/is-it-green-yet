//! Filtering/RunFilterTests.cs。

use std::collections::HashSet;
use std::sync::Arc;

use iigy_core::filtering::{RunFilterCriteria, RunRow, apply};
use iigy_core::models::{DisplayState, RepoCategory, RepoInfo, RunInfo};
use iigy_core::tracking::map_run;

use crate::tracking::samples::{mins, now, some, template_run};

fn repo(id: i64, name: &str) -> Arc<RepoInfo> {
    Arc::new(RepoInfo {
        id,
        full_name: format!("octo-org/{name}"),
        name: name.into(),
        owner_id: 1,
        owner_login: "octo-org".into(),
        owner_type: "Organization".into(),
        is_private: false,
        is_fork: false,
        is_archived: false,
        is_disabled: false,
        default_branch: "main".into(),
        html_url: format!("https://github.com/octo-org/{name}"),
        pushed_at: Some(now()),
        category: RepoCategory::Organization,
    })
}

/// 一列的資料：id、repo、workflow、event、status、conclusion、分支、actor、標題。
type Row<'a> =
    (i64, &'a Arc<RepoInfo>, &'a str, &'a str, &'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>, &'a str);

fn row((id, repo, workflow, event, status, conclusion, branch, actor, title): Row) -> RunRow {
    let run = RunInfo {
        id,
        repo_id: repo.id,
        workflow_id: 3000 + id,
        workflow_name: some(workflow),
        run_number: id as i32,
        display_title: title.into(),
        event: event.into(),
        status: some(status),
        conclusion: conclusion.map(str::to_owned),
        head_branch: branch.map(str::to_owned),
        head_repo_id: repo.id,
        head_repo_full_name: Some(repo.full_name.clone()),
        head_repo_html_url: Some(repo.html_url.clone()),
        actor_id: actor.map(|_| 500 + id),
        actor_login: actor.map(str::to_owned),
        triggering_actor_login: actor.map(str::to_owned),
        run_started_at: Some(now() - mins(id)),
        created_at: now() - mins(id),
        html_url: format!("{}/actions/runs/{id}", repo.html_url),
        ..template_run()
    };
    RunRow {
        state: map_run(&run),
        run: Arc::new(run),
        repo: Arc::clone(repo),
        workflow_name: workflow.into(),
        is_tracked_failure: false,
    }
}

/// 1 追蹤中的失敗、2 PR 的成功、3 排程進行中、4 等待核准、5 未追蹤的失敗、6 取消且分支與 actor 缺值、7 中英混合標題。
fn rows() -> Vec<RunRow> {
    const DONE: &str = "completed";
    let app = &repo(2001, "sample-app");
    let docs = &repo(2002, "sample-docs");
    let (main, alice, bob, carol) = (Some("main"), Some("alice"), Some("bob"), Some("carol"));
    let (failure, success) = (Some("failure"), Some("success"));
    let mut rows: Vec<RunRow> = [
        (1, app, "CI", "push", DONE, failure, main, alice, "Fix login"),
        (2, app, "Lint", "pull_request", DONE, success, Some("feature/login"), bob, "建置流程調整"),
        (3, docs, "CI", "schedule", "in_progress", None, main, alice, "Nightly build"),
        (4, docs, "Deploy", "workflow_dispatch", "waiting", None, Some("release/1.0"), carol, "部署到正式環境"),
        (5, app, "CI", "push", DONE, failure, Some("old-branch"), bob, "Old failure"),
        (6, docs, "CI", "push", DONE, Some("cancelled"), None, None, "Docs cleanup"),
        (7, app, "Release", "push", DONE, success, main, alice, "修正 CI 建置腳本"),
    ]
    .into_iter()
    .map(row)
    .collect();
    rows[0].is_tracked_failure = true;
    rows
}

fn ids(criteria: &RunFilterCriteria) -> Vec<i64> {
    apply(&rows(), criteria).iter().map(|row| row.run.id).collect()
}

fn set<const N: usize>(values: [&str; N]) -> HashSet<String> {
    values.map(str::to_owned).into()
}

fn search(text: &str) -> RunFilterCriteria {
    RunFilterCriteria { search_text: some(text), ..RunFilterCriteria::empty() }
}

#[test]
fn 同欄位OR() {
    let empty = RunFilterCriteria::empty;

    assert_eq!([2, 4], *ids(&RunFilterCriteria { workflows: set(["Lint", "Deploy"]), ..empty() }));
    let statuses = [DisplayState::Failure, DisplayState::Waiting].into();
    assert_eq!([1, 4, 5], *ids(&RunFilterCriteria { statuses, ..empty() }));
    assert_eq!([3, 4], *ids(&RunFilterCriteria { events: set(["schedule", "workflow_dispatch"]), ..empty() }));
}

#[test]
fn 跨欄位AND() {
    let criteria = RunFilterCriteria {
        workflows: set(["CI", "Release"]),
        branches: set(["main"]),
        actors: set(["alice", "carol"]),
        ..RunFilterCriteria::empty()
    };

    assert_eq!([1, 3, 7], *ids(&criteria));
    // 再加一欄 repo，必須同時符合。
    assert_eq!([3], *ids(&RunFilterCriteria { repos: set(["octo-org/sample-docs"]), ..criteria }));
}

#[test]
fn Workflow以名稱比對跨repo同名一起選到() {
    assert_eq!([1, 3, 5, 6], *ids(&RunFilterCriteria { workflows: set(["CI"]), ..RunFilterCriteria::empty() }));
}

#[test]
fn 搜尋不分大小寫含中英() {
    for (text, expected) in [
        ("Ci", vec![1, 3, 5, 6, 7]),
        ("ci", vec![1, 3, 5, 6, 7]),
        ("建置", vec![2, 7]),
        ("ci 建置", vec![7]),
        ("NIGHTLY", vec![3]),
    ] {
        assert_eq!(expected, ids(&search(text)), "{text}");
    }
}

#[test]
fn 搜尋比對repo標題workflow分支() {
    for (text, expected) in [
        ("sample-docs", vec![3, 4, 6]),
        ("Nightly", vec![3]),
        ("Deploy", vec![4]),
        ("release/1.0", vec![4]),
        ("feature/", vec![2]),
        // actor 與 event 不在搜尋範圍（spec §10.4 只比對四個欄位）。
        ("carol", vec![]),
        ("workflow_dispatch", vec![]),
    ] {
        assert_eq!(expected, ids(&search(text)), "{text}");
    }
}

#[test]
fn 只看需要注意() {
    // 追蹤中的失敗，加上所有未完成與等待核准的 run（Q13）；未追蹤的失敗、成功、取消不算。
    assert_eq!([1, 3, 4], *ids(&RunFilterCriteria { attention_only: true, ..RunFilterCriteria::empty() }));
}

#[test]
fn 只看需要注意可以和其他條件一起用() {
    let criteria = RunFilterCriteria { attention_only: true, repos: set(["octo-org/sample-docs"]), ..search("部署") };

    assert_eq!([4], *ids(&criteria));
}

#[test]
fn 空條件回原清單() {
    let rows = rows();

    assert!(apply(&rows, &RunFilterCriteria::empty()).into_iter().eq(&rows));
}

#[test]
fn 只有空白的搜尋文字視為沒有搜尋() {
    let rows = rows();

    for text in ["", "   "] {
        assert!(apply(&rows, &search(text)).into_iter().eq(&rows));
    }
}

#[test]
fn 搜尋文字去掉頭尾空白() {
    assert_eq!([3], *ids(&search("  Nightly  ")));
}

#[test]
fn 沒有分支或觸發者的列不符合該欄的篩選() {
    assert_eq!([1, 3, 7], *ids(&RunFilterCriteria { branches: set(["main"]), ..RunFilterCriteria::empty() }));
    assert_eq!([1, 3, 7], *ids(&RunFilterCriteria { actors: set(["alice"]), ..RunFilterCriteria::empty() }));
    // head_branch 是 None 的列在搜尋時不出錯。
    assert_eq!([6], *ids(&search("cleanup")));
}

#[test]
fn 已勾選但清單裡沒有的值只是沒有符合的列() {
    let criteria = RunFilterCriteria { repos: set(["octo-org/removed-repo"]), ..RunFilterCriteria::empty() };

    assert!(ids(&criteria).is_empty());
}

#[test]
fn 空清單回空結果() {
    assert!(apply(&[], &search("CI")).is_empty());
    assert!(apply(&[], &RunFilterCriteria::empty()).is_empty());
}
