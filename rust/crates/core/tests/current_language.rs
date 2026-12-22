//! CurrentLanguageTests.cs：沒有語言參數的多載（App 用的）跟著共用的目前語言（`localization::current`）。
//! App 切換語言後，下一次產生的文字就是新的語言。
//!
//! 這裡會改整個行程共用的值，所以自己一個測試執行檔，不和 `suite` 的測試同時跑；這個檔案裡的測試也一次只跑一個。
//!
//! 沒有移植：`不認得的語言當成預設值`（列舉不會有別的值）。
#![allow(non_snake_case)]

use std::fs;
use std::sync::Arc;

use iigy_core::app_paths::AppPaths;
use iigy_core::auth::{CredentialStore, PatTokenProvider, TokenProvider};
use iigy_core::cancel::Cancel;
use iigy_core::discovery::{SkipReason, repo_discovery};
use iigy_core::display::DisplayFormatter;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::models::{ConnectionIssue, OverallState, RunInfo};
use iigy_core::notifications::{NotificationKind, NotificationQueue, PlannedNotification};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::{StatusSummary, run_state_mapper, status_aggregator};
use iigy_core::{CoreError, Result, tuning};
use iigy_test_support::{ManualClock, TempWorkspace};
use parking_lot::{Mutex, MutexGuard};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// 目前語言是英文，離開時改回繁體中文。
struct English(#[allow(dead_code, reason = "握著就好")] MutexGuard<'static, ()>);

impl English {
    fn new() -> Self {
        let guard = ONE_AT_A_TIME.lock();
        localization::set_current(AppLanguage::English);
        Self(guard)
    }
}

impl Drop for English {
    fn drop(&mut self) {
        localization::set_current(AppLanguage::TraditionalChinese);
    }
}

fn now() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO)
}

fn run(id: i64, run_number: i32, event: &str) -> RunInfo {
    RunInfo {
        id,
        repo_id: 1,
        workflow_id: 1,
        workflow_name: Some("CI".to_owned()),
        path: ".github/workflows/ci.yml".to_owned(),
        run_number,
        run_attempt: 1,
        display_title: "t".to_owned(),
        event: event.to_owned(),
        status: Some("completed".to_owned()),
        conclusion: Some("success".to_owned()),
        head_branch: Some("main".to_owned()),
        head_sha: "sha".to_owned(),
        head_repo_id: 1,
        head_repo_full_name: Some("o/r".to_owned()),
        head_repo_html_url: None,
        actor_id: Some(1),
        actor_login: Some("alice".to_owned()),
        triggering_actor_login: Some("alice".to_owned()),
        pull_request_numbers: Vec::new(),
        run_started_at: Some(now()),
        created_at: now(),
        updated_at: now(),
        html_url: format!("https://github.com/o/r/actions/runs/{id}"),
    }
}

#[test]
fn Core各單元沒有語言參數的多載跟著目前語言() {
    let _english = English::new();
    let formatter = DisplayFormatter::new(ManualClock::new(now()));
    let summary = StatusSummary {
        state: OverallState::Failure,
        pending_count: 1,
        failing_count: 2,
        stale_repo_count: 0,
        issues: ConnectionIssue::NONE,
    };

    assert_eq!(run_state_mapper::map(Some("completed"), Some("timed_out")).label, "Failed (timed out)");
    assert_eq!(formatter.start_time(now()), "Just now");
    assert_eq!(DisplayFormatter::queued(TimeSpan::from_secs(5)), "Queued 5s");
    assert_eq!(DisplayFormatter::trigger(&run(1, 1, "schedule"), None).text, "Scheduled");
    assert_eq!(
        status_aggregator::tray_tooltip(&summary, None, None),
        "IsItGreenYet\n1 in progress · 2 failed · Not updated yet"
    );
    assert_eq!(repo_discovery::skip_reason_text(SkipReason::Archived), "Archived");
}

/// 什麼都沒有存的認證管理員。
struct EmptyStore;

impl CredentialStore for EmptyStore {
    fn read(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn write(&self, _: &str, _: &str) -> Result<()> {
        unreachable!("only reads")
    }

    fn delete(&self, _: &str) -> Result<()> {
        unreachable!("only reads")
    }
}

#[test]
fn token的原因與提示跟著目前語言() {
    let _english = English::new();
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    let provider = PatTokenProvider::new(Arc::new(EmptyStore));

    let result = runtime.block_on(provider.get_token(&Cancel::none())).expect("token result");

    assert_eq!(result.problem.as_deref(), Some("No PAT saved"));

    let time = ManualClock::new(now());
    let queue = NotificationQueue::new(time.clone());
    let run = Arc::new(run(9, 3, "push"));
    queue.add(&[PlannedNotification {
        state: run_state_mapper::map_run(&run),
        run,
        repo_full_name: "o/r".to_owned(),
        kind: NotificationKind::MyRunSucceeded,
    }]);
    time.advance(tuning::NOTIFICATION_MERGE_WINDOW);

    let toast = queue.try_flush(TimeSpan::from_secs(1), TimeSpan::from_secs(1)).expect("toast");
    assert_eq!(toast.title, "Succeeded: o/r · CI #3");
}

#[test]
fn 建立資料夾失敗的訊息跟著目前語言() {
    let _english = English::new();
    let workspace = TempWorkspace::new();

    // 同名的檔案擋住資料夾。
    let blocked = workspace.file("blocked");
    fs::write(&blocked, "").expect("file");
    let paths = AppPaths::new(&blocked);

    let english = paths.ensure_created(localization::current()).expect_err("blocked");
    let chinese = paths.ensure_created(AppLanguage::TraditionalChinese).expect_err("blocked");

    let blocked = blocked.display();
    assert!(
        english
            .to_string()
            .starts_with(&format!("Couldn't create the folder \"{blocked}\", so the app can't save data. Reason: "))
    );
    assert!(chinese.to_string().starts_with(&format!("無法建立資料夾「{blocked}」，程式無法儲存資料。原因：")));
    assert!(matches!(english.inner(), Some(CoreError::Io(_))));
}
