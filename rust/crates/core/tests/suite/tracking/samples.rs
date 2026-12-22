//! 這一區測試共用的手寫假資料；各測試用 `..` 改需要的欄位。

use iigy_core::models::RunInfo;
use iigy_core::time::{DateTimeOffset, TimeSpan};

/// 2026-10-24T02:00:00Z，大部分測試的「現在」。
pub fn now() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO)
}

pub fn secs(seconds: i64) -> TimeSpan {
    TimeSpan::from_secs(seconds)
}

pub fn mins(minutes: i64) -> TimeSpan {
    TimeSpan::from_mins(minutes)
}

pub fn hours(hours: i64) -> TimeSpan {
    TimeSpan::from_hours(hours)
}

pub fn days(days: i64) -> TimeSpan {
    TimeSpan::from_days(days)
}

pub fn some(text: &str) -> Option<String> {
    Some(text.to_owned())
}

/// 進行中、本 repo main 分支上 alice 觸發的 push run。
pub fn template_run() -> RunInfo {
    RunInfo {
        id: 101,
        repo_id: 1,
        workflow_id: 11,
        workflow_name: some("CI"),
        path: ".github/workflows/ci.yml".into(),
        run_number: 128,
        run_attempt: 1,
        display_title: "Fix login".into(),
        event: "push".into(),
        status: some("in_progress"),
        conclusion: None,
        head_branch: some("main"),
        head_sha: "dcf27ad".into(),
        head_repo_id: 1,
        head_repo_full_name: some("octo-org/sample-app"),
        head_repo_html_url: some("https://github.com/octo-org/sample-app"),
        actor_id: Some(9),
        actor_login: some("alice"),
        triggering_actor_login: some("alice"),
        pull_request_numbers: vec![],
        run_started_at: Some(now() - mins(5)),
        created_at: now() - mins(6),
        updated_at: now(),
        html_url: "https://github.com/octo-org/sample-app/actions/runs/101".into(),
    }
}
