//! 算成失敗的鍵，最後結論那一組裡最新的一筆失敗不在最近一次 E4 第 1 頁時，每 `FAILING_RUN_RECHECK` 用 E6 重查一次
//! （MonitorEngineFailingRecheckTests.cs；規格沒有這一項，見 docs/spec-deviations.md）：在 GitHub 上被刪掉的失敗 run 只有 E6 會回 404，
//! 不重查的話它一直是那個鍵的最後結論，一直算失敗。測試名稱沿用 C# 版的中文方法名。
#![allow(non_snake_case)]

use iigy_core::engine::EngineCommand;
use iigy_core::models::{OverallState, RefreshMode};
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::EngineHarness;
use iigy_test_support::engine_harness::start;
use iigy_test_support::fake_data::{self, FEATURE_SHA, Item, MAIN_SHA};

const SUCCESS_RUN_ID: i64 = 9001;
const FAILED_RUN_ID: i64 = 9002;

/// 較早那次成功的 commit，和失敗那次（`MAIN_SHA`）分在不同組。
const OLDER_SHA: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c";

/// 成功與最新的失敗之間，另一次失敗的 commit。
const MIDDLE_SHA: &str = "5a4b3c2d1e0f5a4b3c2d1e0f5a4b3c2d1e0f5a4b";

const PULL_NUMBER: i32 = 7;
const FEATURE_BRANCH: &str = "feature/login";

/// 每一步推進一個 `QUIET_MAX`：安靜的 repo 每一步至少送一次 E4。
const STEP: TimeSpan = tuning::QUIET_MAX;

const RECHECK: TimeSpan = tuning::FAILING_RUN_RECHECK;

/// 改動 GitHub 上的資料之後，第一次重查一定已經送出的時間：下一次 E4（`QUIET_MAX` 內）看到它不在第 1 頁，再過一個重查間隔；
/// 多留一個 `QUIET_MAX` 的餘裕。第二次重查最早在改動之後兩個重查間隔，不會落在這段時間裡。
fn first_recheck() -> TimeSpan {
    RECHECK + STEP * 2.0
}

#[tokio::test]
async fn 預設分支上被刪掉的失敗run查到404後不再算失敗() {
    let failed = failed_run();
    let h = start_failing(&failed).await;

    h.main.remove_run(&failed);
    h.advance_in_steps(first_recheck(), STEP).await;

    assert_eq!(h.github.count(&run_path(FAILED_RUN_ID)), 1);
    assert_eq!(state(&h), OverallState::Success);
    assert_eq!(h.last().summary.failing_count, 0);
    assert!(!listed(&h, FAILED_RUN_ID));

    // 404 之後不再重查。
    h.advance_in_steps(RECHECK * 2.0, STEP).await;
    assert_eq!(h.github.count(&run_path(FAILED_RUN_ID)), 1);
}

#[tokio::test]
async fn PR分支上被刪掉的失敗run查到404後不再算失敗() {
    const PR_RUN_ID: i64 = 9003;
    let failed = fake_data::run(PR_RUN_ID, 5, "completed", Some("failure"), minutes_ago(60))
        .branch(FEATURE_BRANCH)
        .sha(FEATURE_SHA)
        .event("pull_request")
        .pull_requests(&[PULL_NUMBER]);
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().extend([success_run(MAIN_SHA), failed.clone()]);
        h.main.pulls.lock().push(fake_data::pull(PULL_NUMBER, FEATURE_BRANCH, FEATURE_SHA));
    });
    h.drain().await;
    assert_eq!(state(&h), OverallState::Failure);

    h.main.remove_run(&failed);
    h.advance_in_steps(first_recheck(), STEP).await;

    assert_eq!(h.github.count(&run_path(PR_RUN_ID)), 1);
    assert_eq!(state(&h), OverallState::Success);
    assert!(!listed(&h, PR_RUN_ID));
}

/// 同一個鍵連續兩次失敗都刪掉：較新的查到 404 之後，換上來的較舊那筆立刻查，不再多等一個重查間隔。
#[tokio::test]
async fn 連續刪掉兩次失敗時下一筆立刻查() {
    const OLDER_FAILED_ID: i64 = 9004;
    let older_failed =
        fake_data::run(OLDER_FAILED_ID, 41, "completed", Some("failure"), minutes_ago(90)).sha(MIDDLE_SHA);
    let failed = failed_run();
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().extend([success_run(OLDER_SHA), older_failed.clone(), failed.clone()]);
    });
    h.drain().await;
    assert_eq!(state(&h), OverallState::Failure);

    h.main.remove_run(&failed);
    h.main.remove_run(&older_failed);
    h.advance_in_steps(first_recheck(), STEP).await;

    assert_eq!(h.github.count(&run_path(FAILED_RUN_ID)), 1);
    assert_eq!(h.github.count(&run_path(OLDER_FAILED_ID)), 1);
    assert_eq!(state(&h), OverallState::Success);
}

/// 同一個 commit 的一組裡有成功也有兩次失敗：只查最新的那筆失敗，成功的不查；它刪掉之後換同一組較舊的失敗立刻查，
/// 那筆還在，這一組仍算失敗。
#[tokio::test]
async fn 同一組只查最新的一筆失敗刪掉後換下一筆() {
    const SUCCESS_SAME_SHA_ID: i64 = 9005;
    const NEWEST_FAILED_ID: i64 = 9006;
    let failed = failed_run();
    let success_same_sha = fake_data::run(SUCCESS_SAME_SHA_ID, 43, "completed", Some("success"), minutes_ago(50));
    let newest_failed = fake_data::run(NEWEST_FAILED_ID, 44, "completed", Some("failure"), minutes_ago(40));
    let same_sha = [failed, success_same_sha, newest_failed.clone()];
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().push(success_run(OLDER_SHA));
        h.main.runs.lock().extend(same_sha.clone());
    });
    h.drain().await;
    assert_eq!(state(&h), OverallState::Failure);

    for run in same_sha {
        push_off_first_page(&h, &run);
    }

    h.advance_in_steps(first_recheck(), STEP).await;

    assert_eq!(h.github.count(&run_path(NEWEST_FAILED_ID)), 1);
    assert_eq!(h.github.count(&run_path(FAILED_RUN_ID)), 0);
    assert_eq!(h.github.count(&run_path(SUCCESS_SAME_SHA_ID)), 0);

    h.main.older_runs.lock().retain(|run| !run.is_same(&newest_failed));
    h.advance_in_steps(RECHECK, STEP).await;

    assert_eq!(h.github.count(&run_path(NEWEST_FAILED_ID)), 2);
    assert_eq!(h.github.count(&run_path(FAILED_RUN_ID)), 1);
    assert_eq!(h.github.count(&run_path(SUCCESS_SAME_SHA_ID)), 0);
    assert_eq!(state(&h), OverallState::Failure);
    assert!(!listed(&h, NEWEST_FAILED_ID));
}

/// 還在的失敗 run 只是被擠出第 1 頁：每小時查一次，不用 repo 的輪詢間隔，仍算失敗。
#[tokio::test]
async fn 不在第1頁但還在的失敗run每小時重查一次仍算失敗() {
    let failed = failed_run();
    let h = start_failing(&failed).await;

    push_off_first_page(&h, &failed);
    h.advance_in_steps(first_recheck(), STEP).await;

    assert_eq!(h.github.count(&run_path(FAILED_RUN_ID)), 1);
    assert_eq!(state(&h), OverallState::Failure);

    h.advance_in_steps(RECHECK, STEP).await;

    assert_eq!(h.github.count(&run_path(FAILED_RUN_ID)), 2);
    assert_eq!(state(&h), OverallState::Failure);
    assert!(listed(&h, FAILED_RUN_ID));
}

/// 重查拿到的是同一個已完成的失敗（第一次 200、之後 304）：不再通知一次。擋下來的是 spec §9.1 的完成觀察
/// （同一個 attempt 本地已經是完成，不算新的完成），還沒走到 §9.2 的去重。
#[tokio::test]
async fn 重查還在的失敗run不重複通知() {
    let failed = fake_data::run(FAILED_RUN_ID, 42, "in_progress", None, minutes_ago(1)).updated(start());
    let h = EngineHarness::create(|h| h.main.runs.lock().extend([success_run(OLDER_SHA), failed.clone()]));
    h.drain().await;
    h.advance(TimeSpan::from_secs(10)).await;
    fake_data::complete(&failed, "failure", h.clock.utc_now());
    h.advance(TimeSpan::from_secs(5)).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;
    assert_eq!(h.toasts().len(), 1);

    push_off_first_page(&h, &failed);
    h.advance_in_steps(first_recheck() + RECHECK, STEP).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    let path = run_path(FAILED_RUN_ID);
    let responses = h.github.responses();
    let statuses: Vec<_> = responses.iter().filter(|(sent, _)| *sent == path).map(|(_, status)| *status).collect();
    assert_eq!(statuses, [200, 304]);
    assert_eq!(h.toasts().len(), 1);
    assert_eq!(state(&h), OverallState::Failure);
}

/// E4 第 1 頁就看得到它還在，不另外查。
#[tokio::test]
async fn 在第1頁的失敗run不重查() {
    let h = start_failing(&failed_run()).await;

    h.advance_in_steps(RECHECK * 3.0, STEP).await;

    assert_eq!(h.github.count(&run_path(FAILED_RUN_ID)), 0);
    assert_eq!(state(&h), OverallState::Failure);
}

/// 只重查算成失敗的鍵：最後結論是成功的鍵就算不在第 1 頁也不查。
#[tokio::test]
async fn 成功的鍵不在第1頁也不重查() {
    let success = success_run(OLDER_SHA);
    let h = EngineHarness::create(|h| h.main.runs.lock().push(success.clone()));
    h.drain().await;
    assert_eq!(state(&h), OverallState::Success);

    push_off_first_page(&h, &success);
    h.advance_in_steps(RECHECK * 3.0, STEP).await;

    assert_eq!(h.github.count(&run_path(SUCCESS_RUN_ID)), 0);
    assert_eq!(state(&h), OverallState::Success);
}

/// 超過 `TRACKED_FAILURE_MAX_AGE_DAYS` 的失敗已經不算失敗（Q6），不在第 1 頁也不查。
#[tokio::test]
async fn 超過90天的失敗不重查() {
    let old = start() - TimeSpan::from_days(tuning::TRACKED_FAILURE_MAX_AGE_DAYS + 1);
    let failed = fake_data::run(FAILED_RUN_ID, 42, "completed", Some("failure"), old);
    let h = EngineHarness::create(|h| h.main.runs.lock().push(failed.clone()));
    h.drain().await;
    assert_eq!(h.last().summary.failing_count, 0);

    push_off_first_page(&h, &failed);
    h.advance_in_steps(RECHECK * 3.0, STEP).await;

    assert_eq!(h.github.count(&run_path(FAILED_RUN_ID)), 0);
    assert_eq!(h.last().summary.failing_count, 0);
}

/// 自動更新暫停時不自動送任何輪詢（spec §6.2），重查也不送。
#[tokio::test]
async fn 暫停自動更新時不重查() {
    let failed = failed_run();
    let h = EngineHarness::create(|h| {
        h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused);
        h.main.runs.lock().extend([success_run(OLDER_SHA), failed.clone()]);
    });
    h.drain().await;
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(state(&h), OverallState::Failure);

    h.main.remove_run(&failed);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    h.advance_in_steps(RECHECK * 3.0, STEP).await;

    assert_eq!(h.github.count(&run_path(FAILED_RUN_ID)), 0);
    assert_eq!(state(&h), OverallState::Failure);
}

// ── 輔助 ───────────────────────────────────────────────────────────

/// 預設分支上：較早的成功（第 1 頁）與較新的失敗，總狀態是失敗。
async fn start_failing(failed: &Item) -> EngineHarness {
    let h = EngineHarness::create(|h| h.main.runs.lock().extend([success_run(OLDER_SHA), failed.clone()]));
    h.drain().await;
    assert_eq!(state(&h), OverallState::Failure);
    assert_eq!(h.last().summary.failing_count, 1);
    h
}

/// 還在 GitHub 上，只是被擠出 E4 第 1 頁。
fn push_off_first_page(h: &EngineHarness, run: &Item) {
    h.main.remove_run(run);
    h.main.older_runs.lock().push(run.clone());
}

fn state(h: &EngineHarness) -> OverallState {
    h.last().summary.state
}

/// 主清單上有沒有這筆 run。
fn listed(h: &EngineHarness, run_id: i64) -> bool {
    h.last().rows.iter().any(|row| row.run.id == run_id)
}

fn run_path(run_id: i64) -> String {
    format!("/repos/octo-org/sample-app/actions/runs/{run_id}")
}

fn minutes_ago(minutes: i64) -> DateTimeOffset {
    start() - TimeSpan::from_mins(minutes)
}

fn success_run(sha: &str) -> Item {
    fake_data::run(SUCCESS_RUN_ID, 40, "completed", Some("success"), minutes_ago(120)).sha(sha)
}

fn failed_run() -> Item {
    fake_data::run(FAILED_RUN_ID, 42, "completed", Some("failure"), minutes_ago(60))
}
