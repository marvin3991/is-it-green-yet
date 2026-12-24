//! Display/DisplaySamples.cs：手寫假資料（假 repo `octo-org/sample-app`），各測試用 `..` 改需要的欄位。

use iigy_core::models::{PullRequestInfo, RepoCategory, RepoInfo, RunInfo};
use iigy_core::time::{DateTimeOffset, TimeSpan};

use crate::tracking::samples::{mins, some};

pub const REPO_ID: i64 = 100;
pub const FORK_REPO_ID: i64 = 200;
pub const REPO_HTML_URL: &str = "https://github.com/octo-org/sample-app";
pub const FORK_HTML_URL: &str = "https://github.com/fork-user/sample-app";

/// 40 碼的假 sha，前 7 碼同需求範例 `Commit dcf27ad`。
pub const SHA: &str = "dcf27ad4e5f60718293a4b5c6d7e8f9012345678";

pub const OTHER_SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn created_at() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (1, 0, 0), TimeSpan::ZERO)
}

pub fn repo() -> RepoInfo {
    RepoInfo {
        id: REPO_ID,
        full_name: "octo-org/sample-app".into(),
        name: "sample-app".into(),
        owner_id: 1,
        owner_login: "octo-org".into(),
        owner_type: "Organization".into(),
        is_private: false,
        is_fork: false,
        is_archived: false,
        is_disabled: false,
        default_branch: "main".into(),
        html_url: REPO_HTML_URL.into(),
        pushed_at: Some(created_at()),
        category: RepoCategory::Organization,
    }
}

/// 本 repo main 分支上 alice 觸發的 push run。
pub fn run() -> RunInfo {
    RunInfo {
        id: 5001,
        repo_id: REPO_ID,
        workflow_id: 11,
        workflow_name: some("CI"),
        path: ".github/workflows/ci.yml".into(),
        run_number: 128,
        run_attempt: 1,
        display_title: "Fix login".into(),
        event: "push".into(),
        status: some("completed"),
        conclusion: some("success"),
        head_branch: some("main"),
        head_sha: SHA.into(),
        head_repo_id: REPO_ID,
        head_repo_full_name: some("octo-org/sample-app"),
        head_repo_html_url: some(REPO_HTML_URL),
        actor_id: Some(9),
        actor_login: some("alice"),
        triggering_actor_login: some("alice"),
        pull_request_numbers: vec![],
        run_started_at: Some(created_at()),
        created_at: created_at(),
        updated_at: created_at() + mins(3),
        html_url: format!("{REPO_HTML_URL}/actions/runs/5001"),
    }
}

pub fn run_with_event(event: &str) -> RunInfo {
    RunInfo { event: event.into(), ..run() }
}

pub fn pull_request(number: i32, head_sha: &str, head_repo_id: Option<i64>) -> PullRequestInfo {
    let from_fork = head_repo_id == Some(FORK_REPO_ID);
    PullRequestInfo {
        repo_id: REPO_ID,
        number,
        head_repo_id,
        head_repo_full_name: some(if from_fork { "fork-user/sample-app" } else { "octo-org/sample-app" }),
        head_ref: "feature/login".into(),
        head_sha: head_sha.into(),
        html_url: format!("{REPO_HTML_URL}/pull/{number}"),
    }
}
