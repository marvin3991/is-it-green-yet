//! 三個佇列測試共用的手寫假資料（C# 的三個檔案各寫一份、內容相同）。

use std::sync::Arc;

use iigy_core::models::RunInfo;
use iigy_core::notifications::{NotificationKind, NotificationQueue, PlannedNotification, ToastContent, UpdateNotice};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::map_run;
use iigy_core::tuning;
use iigy_core::uri::Uri;
use iigy_test_support::ManualClock;

use crate::tracking::samples::{mins, now, some, template_run};

pub const REPO_FULL_NAME: &str = "octo-org/sample-app";

// 刻意和 tuning 的預設值不同，確認停留時間用的是呼叫端傳入的設定值。
pub const FAILURE_DURATION: TimeSpan = TimeSpan::from_secs(30);
pub const SUCCESS_DURATION: TimeSpan = TimeSpan::from_secs(7);

pub const WINDOW: TimeSpan = tuning::NOTIFICATION_MERGE_WINDOW;

pub fn start() -> DateTimeOffset {
    now()
}

/// feature/login 上 alice 觸發的失敗。
pub fn base_run() -> RunInfo {
    RunInfo {
        id: 1001,
        repo_id: 2001,
        workflow_id: 3001,
        run_number: 42,
        display_title: "修正登入流程".into(),
        status: some("completed"),
        conclusion: some("failure"),
        head_branch: some("feature/login"),
        head_sha: "0123456789abcdef0123456789abcdef01234567".into(),
        head_repo_id: 2001,
        actor_id: Some(502),
        run_started_at: Some(start() - mins(10)),
        created_at: start() - mins(10),
        updated_at: start() - mins(1),
        html_url: "https://github.com/octo-org/sample-app/actions/runs/1001".into(),
        ..template_run()
    }
}

pub fn new_queue() -> (Arc<ManualClock>, NotificationQueue) {
    let time = ManualClock::new(start());
    (time.clone(), NotificationQueue::new(time))
}

pub fn planned_run(run: RunInfo) -> PlannedNotification {
    PlannedNotification {
        state: map_run(&run),
        run: Arc::new(run),
        repo_full_name: REPO_FULL_NAME.into(),
        kind: NotificationKind::TrackedFailure,
    }
}

pub fn planned(id: i64, conclusion: &str) -> PlannedNotification {
    planned_run(RunInfo {
        id,
        run_number: id as i32,
        conclusion: some(conclusion),
        html_url: run_url(id).to_string(),
        ..base_run()
    })
}

pub fn run_url(id: i64) -> Uri {
    uri(&format!("https://github.com/octo-org/sample-app/actions/runs/{id}"))
}

pub fn uri(text: &str) -> Uri {
    Uri::parse(text).expect("valid url")
}

pub fn notice(version: &str) -> UpdateNotice {
    let url = uri(&format!("https://github.com/marvin3991/is-it-green-yet/releases/tag/v{version}"));
    UpdateNotice { version: version.into(), url }
}

pub fn flush(queue: &NotificationQueue) -> Option<ToastContent> {
    queue.try_flush(FAILURE_DURATION, SUCCESS_DURATION)
}

pub fn require_flush(queue: &NotificationQueue) -> ToastContent {
    flush(queue).expect("應該有提示")
}

pub fn urls(toast: &ToastContent) -> Vec<Uri> {
    toast.lines.iter().map(|line| line.url.clone().expect("有網址")).collect()
}

pub fn texts(toast: &ToastContent) -> Vec<&str> {
    toast.lines.iter().map(|line| line.text.as_str()).collect()
}
