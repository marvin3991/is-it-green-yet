//! 給命令列讀的狀態表（MonitorEngineStatusTests.cs；第二階段 spec §10.2、§10.3、§10.5）：內容改變才立即寫、每 60 秒的心跳、
//! 寫入失敗後的重試、結束時的 stopped_at，以及命令列刷新的序號與完成判斷。測試名稱沿用 C# 版的中文方法名。
#![allow(non_snake_case)]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::cancel::Cancel;
use iigy_core::data::StatusSnapshotRow;
use iigy_core::engine::{BannerKind, CancellingInfo, EngineCommand, LoadingProgress, MonitorEngine, MonitorSnapshot};
use iigy_core::filtering::{RunFilterCriteria, RunRow, apply};
use iigy_core::hooks::called_from;
use iigy_core::models::{ConnectionIssue, OverallState, RefreshMode, RepoCategory, RepoInfo, RepoOverride, RunInfo};
use iigy_core::status::{StatusConnection, StatusCounts, StatusPayload, StatusRun, status_json};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::tracking::{StatusSummary, map_run};
use iigy_core::tuning;
use iigy_test_support::engine_harness::{
    APP_VERSION, EngineHarness, PROBE_A_PATH, PULLS_PATH, RUNS_PATH, other_fake_token, start,
};
use iigy_test_support::fake_data::{self, REPO_ID, REPO_NAME, WORKFLOW_NAME};
use iigy_test_support::{FakeGitHub, settle};
use parking_lot::Mutex;

const OTHER_REPO_NAME: &str = "octo-org/other-app";
const OTHER_REPO_ID: i64 = 2002;

/// 沒有開啟中 PR 的功能分支：上面的 run 不屬於任何追蹤鍵（P1 §7.2）。
const UNTRACKED_BRANCH: &str = "feature/x";

/// 非 ASCII 的標題：狀態表裡跳脫成 `\uXXXX`，解析後照原樣（第二階段 spec §10.3）。
const CHINESE_TITLE: &str = "修正登入按鈕";

/// 模擬狀態表持續寫不進去（例如磁碟滿或唯讀）的 trigger 與它的錯誤訊息。UPSERT 第一次是 INSERT、之後是 UPDATE，兩種都擋。
const INJECTED_WRITE_FAILURE: &str = "測試注入的狀態表寫入失敗";
const BLOCK_STATUS_WRITES: &str = "
    CREATE TRIGGER block_status_insert BEFORE INSERT ON status_snapshot
        BEGIN SELECT RAISE(ABORT, '測試注入的狀態表寫入失敗'); END;
    CREATE TRIGGER block_status_update BEFORE UPDATE ON status_snapshot
        BEGIN SELECT RAISE(ABORT, '測試注入的狀態表寫入失敗'); END;";
const UNBLOCK_STATUS_WRITES: &str = "DROP TRIGGER block_status_insert; DROP TRIGGER block_status_update;";

/// 寫狀態表失敗時 error.log 的標題（monitor_engine/status.rs）。
const STATUS_WRITE_LOG_TITLE: &str = "寫入狀態表";

/// 初始化時讀不懂狀態表那一列時 error.log 的標題（monitor_engine/status.rs）。
const STATUS_LOAD_LOG_TITLE: &str = "讀取狀態表的刷新序號";

/// 時間不前進時連跑幾步，確認不會每一步都重試、都寫 error.log。
const IDLE_STEPS: usize = 20;

/// 空轉檢查的上限：迴圈每醒來一次發布一份快照，正常情況下觀察期間最多醒來幾次。
const MAX_IDLE_SNAPSHOTS: usize = 5;

/// 次級限流的 retry-after（秒）：全域暫停比一次心跳間隔長很多。
const RETRY_AFTER_SECONDS: i64 = 600;

const HEARTBEAT: TimeSpan = tuning::STATUS_HEARTBEAT_INTERVAL;
const TICK: TimeSpan = tuning::ENGINE_TICK;

const FORBIDDEN: u16 = 403;
const GONE: u16 = 410;
const INTERNAL_SERVER_ERROR: u16 = 500;

pub(super) const MUTED: RepoOverride = RepoOverride { muted: true, force_included: false };

// ── 寫入時機（§10.2）──────────────────────────────────────────────

#[tokio::test]
async fn 快照發布後寫入狀態表() {
    let h = create_quiet();

    h.drain().await;

    let row = row(&h);
    assert_eq!(row.written_at, start());
    assert_eq!(row.heartbeat_at, start());
    assert_eq!(row.stopped_at, None);
    assert_eq!(row.app_version, APP_VERSION);
    assert_eq!(sequences(&row), (0, 0, false));

    let payload = payload(&row);
    assert_eq!(payload.app_version, APP_VERSION);
    assert_eq!(payload.snapshot_at, start());
    assert_eq!(payload.overall, "success");
    assert_eq!(payload.signed_in, Some(true));
    assert!(!payload.api_version_error);
    assert_eq!(payload.refresh_mode, "auto");
    assert_eq!(payload.counts, StatusCounts { failing: 0, in_progress: 0 });
    assert_eq!(payload.monitored_repos, 1);
    assert_eq!(payload.stale_repos, 0);
    assert_eq!(payload.connection, StatusConnection { offline: false, paused_until: None, server_errors: false });
    assert_eq!(payload.last_updated_at, Some(start()));
    assert_eq!(payload.runs, []);
}

#[tokio::test]
async fn 內容不變時每60秒仍更新心跳() {
    let h = create_quiet();
    h.drain().await;

    h.advance_in_steps(HEARTBEAT, TICK).await;

    // 心跳也是整列重寫（spec §10.2）；內容沒變，snapshot_at 沿用上一次的。
    let row = row(&h);
    assert_eq!(row.heartbeat_at, start() + HEARTBEAT);
    assert_eq!(row.written_at, start() + HEARTBEAT);
    assert_eq!(payload(&row).snapshot_at, start());
}

#[tokio::test]
async fn 內容不變時60秒內不重寫() {
    let h = create_quiet();
    h.drain().await;
    let before = h.github.api_requests().len();

    h.advance_in_steps(HEARTBEAT - TICK, TICK).await;

    // 期間照常輪詢（探測），每一步都發布快照，但內容沒變也還不到心跳的時間。
    assert!(sent_since(&h, before, PROBE_A_PATH));
    assert!(h.last().last_updated_utc > Some(start()));
    let row = row(&h);
    assert_eq!(row.written_at, start());
    assert_eq!(row.heartbeat_at, start());
}

#[tokio::test]
async fn 全域暫停期間內容不變時不重寫() {
    let h = create_quiet();
    h.drain().await;
    secondary_limit_once(&h.github, PROBE_A_PATH);

    h.advance(tuning::PROBE_INTERVAL).await;
    let paused_at = start() + tuning::PROBE_INTERVAL;
    let until = h.last().banner.as_ref().and_then(|banner| banner.until);
    assert_eq!(until, Some(paused_at + TimeSpan::from_secs(RETRY_AFTER_SECONDS)));
    let first = row(&h);
    assert_eq!(first.written_at, paused_at);
    assert_eq!(payload(&first).connection.paused_until, until);
    assert_eq!(payload(&first).snapshot_at, paused_at);

    // paused_until 是暫停時記下的固定值，不是「現在 + 剩餘時間」：每一步的內容都一樣，60 秒內不重寫。
    // 牆鐘和單調時鐘不會一直同步（例如系統校時）：牆鐘多走 1 秒時，「現在 + 剩餘時間」就會變。
    h.clock.set_utc_now(h.clock.utc_now() + TICK);
    h.advance_in_steps(HEARTBEAT - TICK, TICK).await;
    assert_eq!(row(&h).heartbeat_at, paused_at);

    // 心跳看單調時鐘（距上一次寫入 60 秒）；寫進去的時間是牆鐘，多了校時的那 1 秒。
    h.advance(TICK).await;
    let next = row(&h);
    assert_eq!(next.heartbeat_at, paused_at + HEARTBEAT + TICK);
    assert_eq!(payload(&next).snapshot_at, paused_at);
    assert_eq!(payload(&next).connection.paused_until, until);
}

#[tokio::test]
async fn 自動更新暫停時心跳照樣寫() {
    let h = create_quiet_with(|h| h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused));
    h.drain().await;

    h.advance_in_steps(HEARTBEAT, TICK).await;

    // 引擎還在跑（spec §10.2）：心跳不看自動更新的設定。
    let row = row(&h);
    assert_eq!(row.heartbeat_at, start() + HEARTBEAT);
    assert_eq!(payload(&row).refresh_mode, "paused");
}

#[tokio::test]
async fn 內容改變時立即寫並更新snapshotAt() {
    let h = create_quiet();
    h.drain().await;
    h.advance(TimeSpan::from_secs(10)).await;
    assert_eq!(row(&h).written_at, start());

    let changed_at = start() + TimeSpan::from_secs(10);
    let failed = fake_data::run(9002, 43, "completed", Some("failure"), start() + TimeSpan::from_secs(2));
    h.main.runs.lock().insert(0, failed.updated(start() + TimeSpan::from_secs(8)));
    h.post_and_drain(EngineCommand::RefreshAll).await;

    let row = row(&h);
    assert_eq!(row.written_at, changed_at);
    assert_eq!(row.heartbeat_at, changed_at);
    let payload = payload(&row);
    assert_eq!(payload.snapshot_at, changed_at);
    assert_eq!(payload.overall, "failure");
    assert_eq!(payload.counts, StatusCounts { failing: 1, in_progress: 0 });
}

#[tokio::test]
async fn 寫入失敗後下一次整列重寫() {
    let h = create_quiet();
    h.drain().await;
    h.execute(BLOCK_STATUS_WRITES);

    h.engine().post(EngineCommand::SetOverride { repo_id: REPO_ID, value: MUTED });
    h.step().await;
    assert_eq!(failure_count(&h), 1);
    assert_eq!(payload(&row(&h)).monitored_repos, 1);
    h.execute(UNBLOCK_STATUS_WRITES);

    // 失敗後等一個心跳間隔才重試（不是每一步都重試）。
    h.advance_in_steps(HEARTBEAT - TICK, TICK).await;
    assert_eq!(payload(&row(&h)).monitored_repos, 1);

    h.advance(TICK).await;
    let retried_at = start() + HEARTBEAT;
    let row = row(&h);
    assert_eq!(row.written_at, retried_at);
    assert_eq!(row.heartbeat_at, retried_at);
    assert_eq!(payload(&row).monitored_repos, 0);
    assert_eq!(payload(&row).overall, "no_data");
    assert_eq!(failure_count(&h), 1);
}

#[tokio::test]
async fn 寫入持續失敗時error_log不每步增加() {
    let h = create_quiet();
    h.drain().await;
    h.execute(BLOCK_STATUS_WRITES);
    h.engine().post(EngineCommand::SetOverride { repo_id: REPO_ID, value: MUTED });

    for _ in 0..IDLE_STEPS {
        h.step().await;
    }

    assert_eq!(failure_count(&h), 1);
    h.advance_in_steps(HEARTBEAT - TICK, TICK).await;
    assert_eq!(failure_count(&h), 1);

    h.advance(TICK).await;
    assert_eq!(failure_count(&h), 2);

    // 只寫 error.log、不影響輪詢（spec §10.2、§14）：沒有未預期錯誤的提示，探測照常送出。
    assert_ne!(banner_kind(&h), Some(BannerKind::UnexpectedError));
    let count = h.github.api_requests().len();
    h.advance(tuning::PROBE_INTERVAL).await;
    assert!(sent_since(&h, count, PROBE_A_PATH));
}

#[tokio::test]
async fn 寫入一直失敗時背景迴圈不空轉() {
    let h = create_quiet();
    h.drain().await;
    h.execute(BLOCK_STATUS_WRITES);
    h.engine().post(EngineCommand::SetOverride { repo_id: REPO_ID, value: MUTED });

    // 時鐘不前進：失敗後等一個心跳間隔才重試，迴圈應該停下來等，不是一直空轉、每一步都重試。
    h.engine().start(&Cancel::none()).await.unwrap();
    wait_until(|| failure_count(&h) > 0).await;
    assert_loop_is_idle(&h).await;
    assert_eq!(failure_count(&h), 1);
    h.engine().dispose().await;
}

#[tokio::test]
async fn 執行中重建資料庫後整列重寫而且序號沿用() {
    let h = create_quiet();
    h.drain().await;
    h.post_and_drain(EngineCommand::CliRefresh).await;
    h.corrupt_table("repos");

    // 下一次寫入 repos 表（記下成功時間）時才讀到損毀，改名重建（同 review_early.rs）。
    h.advance(tuning::QUIET_MAX).await;
    assert_eq!(banner_kind(&h), Some(BannerKind::DatabaseRecovered));

    // 新的資料庫裡也有狀態表的資料列；序號沿用記憶體裡的值（不從空白的資料庫重讀成 0），正在等的命令列才等得到。
    let row = row(&h);
    assert_eq!(sequences(&row), (1, 1, false));
    assert_eq!(row.stopped_at, None);
    assert_eq!(payload(&row).monitored_repos, 1);
}

#[tokio::test]
async fn 寫狀態表時遇到損毀就改名重建並立即整列重寫() {
    let h = create_quiet();
    h.drain().await;
    h.corrupt_table("status_snapshot");

    // 內容改變，寫狀態表時才讀到損毀：交給下一步改名重建（spec §15），不是只寫 error.log 就等下一次心跳。
    h.engine().post(EngineCommand::SetOverride { repo_id: REPO_ID, value: MUTED });
    h.step().await;
    assert!(h.error_log_text().contains(STATUS_WRITE_LOG_TITLE));

    // 重建後不等寫入失敗後的重試間隔：新的資料庫在重建的那一步就有狀態表的資料列。
    h.step().await;
    assert_eq!(banner_kind(&h), Some(BannerKind::DatabaseRecovered));
    let row = row(&h);
    assert_eq!(row.written_at, start());
    assert_eq!(row.stopped_at, None);
}

#[tokio::test]
async fn 結束時寫stopped_at而且下次啟動清掉() {
    let h = create_quiet();
    h.drain().await;
    h.clock.advance(TimeSpan::from_secs(10));
    let stopped_at = start() + TimeSpan::from_secs(10);

    h.engine().dispose().await;

    let stopped = row(&h);
    assert_eq!(stopped.stopped_at, Some(stopped_at));
    assert_eq!(stopped.written_at, stopped_at);
    assert_eq!(payload(&stopped).snapshot_at, start());

    h.restart().await;
    h.step().await;

    assert_eq!(row(&h).stopped_at, None);
}

#[tokio::test]
async fn 狀態表的時間欄讀不懂時仍完成初始化並整列覆寫() {
    let h = create_quiet();
    h.drain().await;
    h.post_and_drain(EngineCommand::CliRefresh).await;
    h.restart().await;
    h.execute("UPDATE status_snapshot SET heartbeat_at = '不是時間';");
    let before = h.github.api_requests().len();

    // 讀不懂的那一列不能讓初始化一直退避重試：寫 error.log、序號當成 0，照常驗證帳號、輪詢。
    assert_eq!(h.step().await, 1);
    assert_eq!(h.github.api_requests()[before], "/user");
    assert!(h.error_log_text().contains(STATUS_LOAD_LOG_TITLE));
    assert_ne!(banner_kind(&h), Some(BannerKind::UnexpectedError));

    // 下一次寫入整列覆寫：讀得懂了，序號從 0 起算。
    let row = row(&h);
    assert_eq!(row.heartbeat_at, start());
    assert_eq!(sequences(&row), (0, 0, false));
    assert_eq!(row.stopped_at, None);
}

// ── 欄位（§10.3）──────────────────────────────────────────────────

#[tokio::test]
async fn overall照系統匣的整體狀態() {
    for (status, conclusion, expected) in [
        ("completed", Some("failure"), "failure"),
        ("in_progress", None, "in_progress"),
        ("completed", Some("success"), "success"),
    ] {
        let h = create_with_run(status, conclusion);

        h.drain().await;

        let payload = payload(&row(&h));
        assert_eq!(payload.overall, expected);
        let summary = &h.last().summary;
        let counts = StatusCounts { failing: summary.failing_count as i32, in_progress: summary.pending_count as i32 };
        assert_eq!(payload.counts, counts, "{expected}");
    }
}

#[tokio::test]
async fn 只有灰色結論的鍵時overall是no_data() {
    let h = create_with_run("completed", Some("cancelled"));

    h.drain().await;

    // 「全部成功」要至少一個鍵的 last_decisive 是成功，命令列不自己從 counts 推（spec §10.3）。
    assert_eq!(h.last().summary.state, OverallState::NoData);
    let payload = payload(&row(&h));
    assert_eq!(payload.overall, "no_data");
    assert_eq!(payload.counts, StatusCounts { failing: 0, in_progress: 0 });
    assert_eq!(payload.monitored_repos, 1);
}

#[tokio::test]
async fn 版本錯誤時apiVersionError是true() {
    let h = create_quiet();
    h.drain().await;
    h.github.override_error(PROBE_A_PATH, GONE, "This API version is no longer supported.");

    h.advance(tuning::PROBE_INTERVAL).await;

    assert!(h.last().summary.issues.contains(ConnectionIssue::VERSION_ERROR));
    let payload = payload(&row(&h));
    assert!(payload.api_version_error);
    assert_eq!(payload.connection, StatusConnection { offline: false, paused_until: None, server_errors: false });
}

#[tokio::test]
async fn signedIn在剛啟動時是null() {
    let h = create_quiet_with(|h| h.github.set_network_down(true));

    // 離線啟動：E1 還沒驗證完（spec §10.3）。
    h.step().await;
    assert_eq!(h.last().auth, AuthStatus::Unknown);
    assert_eq!(payload(&row(&h)).signed_in, None);

    h.github.set_network_down(false);
    h.advance(tuning::OFFLINE_PROBE_MAX).await;
    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert_eq!(payload(&row(&h)).signed_in, Some(true));
}

#[tokio::test]
async fn lastUpdatedAt取監看中repo最近一次成功() {
    let h = create_quiet_with(|h| {
        let pushed_at = start() - TimeSpan::from_days(2);
        let other = h.github.add_repo(fake_data::repo(OTHER_REPO_ID, OTHER_REPO_NAME, Some(pushed_at)));
        other.runs.lock().push(
            fake_data::run(9101, 7, "completed", Some("success"), start() - TimeSpan::from_days(1))
                .in_repo(OTHER_REPO_ID, OTHER_REPO_NAME),
        );
    });
    h.drain().await;
    assert_eq!(payload(&row(&h)).last_updated_at, Some(start()));

    // /user/repos 的探測、/rate_limit 等不屬於 repo 的成功不算：快照的最後更新時間往前走，狀態表的不動。
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.last().last_updated_utc, Some(start() + tuning::PROBE_INTERVAL));
    assert_eq!(payload(&row(&h)).last_updated_at, Some(start()));

    // 預設 repo 的 E4 開始失敗，另一個 repo 照常成功：取兩者最近的一次。
    h.github.override_error(RUNS_PATH, INTERNAL_SERVER_ERROR, "Server Error");
    h.advance_in_steps(tuning::QUIET_MAX, tuning::PROBE_INTERVAL).await;
    let states = h.cache.get_repo_states().unwrap();
    let other_success = states[&OTHER_REPO_ID].last_success_at;
    assert_eq!(states[&REPO_ID].last_success_at, Some(start()));
    assert!(other_success > Some(start()));
    assert_eq!(payload(&row(&h)).last_updated_at, other_success);

    // 另一個 repo 靜音之後不再監看：它的成功時間不算。
    h.engine().post(EngineCommand::SetOverride { repo_id: OTHER_REPO_ID, value: MUTED });
    h.step().await;
    assert_eq!(payload(&row(&h)).last_updated_at, Some(start()));
}

#[tokio::test]
async fn runs只放需要注意的run而且中文標題照存() {
    let minutes_ago = |minutes| start() - TimeSpan::from_mins(minutes);
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().extend([
            fake_data::run(9002, 43, "in_progress", None, minutes_ago(10)).branch(UNTRACKED_BRANCH),
            fake_data::run(9003, 44, "completed", Some("success"), minutes_ago(20))
                .updated(minutes_ago(15))
                .branch("feature/y"),
            fake_data::run(9001, 42, "completed", Some("failure"), minutes_ago(30))
                .updated(minutes_ago(25))
                .title(CHINESE_TITLE),
        ]);
    });

    h.drain().await;

    // 同主清單的「只看需要注意」（P1 Q13）：追蹤中的失敗與未完成的 run，排序同主清單；完成的成功不放。
    // status_json 只能有 ASCII 字元（第二階段 spec §11.3）。
    let row = row(&h);
    assert!(row.status_json.is_ascii(), "{}", row.status_json);
    let payload = payload(&row);
    let run_ids: Vec<_> = payload.runs.iter().map(|run| run.run_id).collect();
    let last = h.last();
    let attention = apply(&last.rows, &RunFilterCriteria { attention_only: true, ..RunFilterCriteria::empty() });
    assert_eq!(attention.iter().map(|row| row.run.id).collect::<Vec<_>>(), run_ids);
    assert_eq!(run_ids, [9002, 9001]);

    let running = &payload.runs[0];
    assert_eq!(running.state, "pending");
    assert_eq!(running.status.as_deref(), Some("in_progress"));
    assert_eq!(running.conclusion, None);
    assert_eq!(running.branch.as_deref(), Some(UNTRACKED_BRANCH));

    let failed = StatusRun {
        repo: REPO_NAME.to_owned(),
        workflow: WORKFLOW_NAME.to_owned(),
        run_id: 9001,
        run_number: 42,
        attempt: 1,
        title: CHINESE_TITLE.to_owned(),
        branch: Some("main".to_owned()),
        event: "push".to_owned(),
        status: Some("completed".to_owned()),
        conclusion: Some("failure".to_owned()),
        state: "failure".to_owned(),
        cancelling: false,
        started_at: Some(minutes_ago(30)),
        url: "https://github.com/octo-org/sample-app/actions/runs/9001".to_owned(),
    };
    assert_eq!(payload.runs[1], failed);
}

#[tokio::test]
async fn refreshMode用settings_json的寫法() {
    for (mode, expected) in [
        (RefreshMode::Auto, "auto"),
        (RefreshMode::Seconds30, "30s"),
        (RefreshMode::Minute1, "1m"),
        (RefreshMode::Minutes5, "5m"),
        (RefreshMode::Paused, "paused"),
    ] {
        let h = create_quiet_with(|h| h.change_settings(|settings| settings.refresh_mode = mode));

        h.drain().await;

        assert_eq!(payload(&row(&h)).refresh_mode, expected);
    }
}

#[test]
fn signedIn照認證狀態() {
    for (auth, expected) in
        [(AuthStatus::Unknown, None), (AuthStatus::Ok, Some(true)), (AuthStatus::Unauthorized, Some(false))]
    {
        let snapshot = MonitorSnapshot { auth, ..snapshot(Vec::new()) };

        let payload = MonitorEngine::build_status_payload(&snapshot, APP_VERSION, start(), None, None);

        assert_eq!(payload.signed_in, expected);
    }
}

#[test]
fn 狀態表的欄位從快照轉換() {
    let paused_until = start() + TimeSpan::from_mins(10);
    let last_success = start() - TimeSpan::from_mins(1);
    let snapshot = MonitorSnapshot {
        summary: StatusSummary {
            state: OverallState::Pending,
            pending_count: 2,
            failing_count: 0,
            stale_repo_count: 1,
            issues: ConnectionIssue::SERVER_ERRORS | ConnectionIssue::VERSION_ERROR | ConnectionIssue::RATE_LIMITED,
        },
        loading: LoadingProgress { completed: 3, total: 5 },
        offline: true,
        refresh_mode: RefreshMode::Minutes5,
        last_updated_utc: Some(start()),
        ..snapshot(Vec::new())
    };

    let payload =
        MonitorEngine::build_status_payload(&snapshot, APP_VERSION, start(), Some(paused_until), Some(last_success));

    assert_eq!(payload.app_version, APP_VERSION);
    assert_eq!(payload.snapshot_at, start());
    assert_eq!(payload.overall, "in_progress");
    assert!(payload.api_version_error);
    assert_eq!(payload.refresh_mode, "5m");
    assert_eq!(payload.counts, StatusCounts { failing: 0, in_progress: 2 });
    assert_eq!(payload.monitored_repos, 5);
    assert_eq!(payload.stale_repos, 1);
    let connection = StatusConnection { offline: true, paused_until: Some(paused_until), server_errors: true };
    assert_eq!(payload.connection, connection);

    // last_updated_at 是呼叫端傳的監看中 repo 最近一次成功，不是快照的最後更新時間（會被 /user、/rate_limit 更新）。
    assert_eq!(payload.last_updated_at, Some(last_success));
}

#[test]
fn run的判定類別與取消中照快照轉換() {
    let rows = vec![
        main_list_row(9001, "in_progress", None, false),
        main_list_row(9002, "waiting", None, false),
        main_list_row(9003, "completed", Some("failure"), true),
        main_list_row(9004, "completed", Some("cancelled"), true),
        main_list_row(9005, "completed", Some("success"), false),
    ];
    let cancelling = CancellingInfo { accepted_at_utc: start(), force_sent: false };
    let snapshot = MonitorSnapshot { cancelling: Arc::new(HashMap::from([(9001, cancelling)])), ..snapshot(rows) };

    let payload = MonitorEngine::build_status_payload(&snapshot, APP_VERSION, start(), None, None);

    // 灰色（取消後重跑前的那一次失敗仍算追蹤中的失敗）寫成 neutral；完成的成功不是「需要注意」，不放。
    let runs: Vec<_> = payload.runs.iter().map(|run| (run.run_id, run.state.as_str(), run.cancelling)).collect();
    assert_eq!(
        runs,
        [(9001, "pending", true), (9002, "waiting", false), (9003, "failure", false), (9004, "neutral", false)]
    );
}

// ── 命令列刷新（§10.5）────────────────────────────────────────────

#[tokio::test]
async fn 命令列刷新時started加1() {
    let h = create_quiet();
    h.drain().await;
    let at_first_request = record_row_at_request(&h, |_| true);

    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;

    // 收到指令就立即寫（送出這次刷新的第一個請求之前）。
    let at_first_request = at_first_request.lock().clone().expect("a request was sent");
    assert_eq!(sequences(&at_first_request), (1, 0, false));
    assert_eq!(sequences(&row(&h)), (1, 0, false));
}

#[tokio::test]
async fn 收到命令列刷新時已離線立即完成並標partial() {
    let h = create_quiet();
    go_offline(&h).await;
    let count = h.github.requests().len();

    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;

    // 不做全量刷新：離線時只會排一次離線探測，探測的結果不能當成刷新完成（spec §10.5 第 1 點）。
    let row = row(&h);
    assert_eq!(sequences(&row), (1, 1, true));
    assert!(payload(&row).connection.offline);
    assert_eq!(h.github.requests().len(), count);
}

#[tokio::test]
async fn 收到時未登入立即完成並標partial() {
    let h = create_quiet_with(|h| {
        h.tokens.returns(&other_fake_token());
        h.github.override_error("/user", 401, "Bad credentials");
    });
    h.drain().await;
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);

    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;

    let row = row(&h);
    assert_eq!(sequences(&row), (1, 1, true));
    assert_eq!(payload(&row).signed_in, Some(false));
}

#[tokio::test]
async fn 收到時全域暫停中立即完成並標partial() {
    let h = create_quiet();
    h.drain().await;
    secondary_limit_once(&h.github, PROBE_A_PATH);
    h.advance(tuning::PROBE_INTERVAL).await;
    assert!(h.last().summary.issues.contains(ConnectionIssue::RATE_LIMITED));

    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;

    assert_eq!(sequences(&row(&h)), (1, 1, true));
}

#[tokio::test]
async fn 收到時版本錯誤立即完成並標partial() {
    let h = create_quiet();
    h.drain().await;
    h.github.override_error(PROBE_A_PATH, GONE, "This API version is no longer supported.");
    h.advance(tuning::PROBE_INTERVAL).await;

    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;

    assert_eq!(sequences(&row(&h)), (1, 1, true));
}

#[tokio::test]
async fn 認證還在確認時照常刷新() {
    let h = create_quiet();
    h.drain().await;
    h.restart().await;
    let before = h.github.api_requests().len();
    let at_verify = record_row_at_request(&h, |path| path == "/user");

    // 剛啟動、E1 還沒驗證完（認證狀態是 Unknown）就收到：不算被擋住，照常全量刷新。
    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;

    let at_verify = at_verify.lock().clone().expect("E1 was sent");
    assert_eq!(sequences(&at_verify), (1, 0, false));
    assert_eq!(payload(&at_verify).signed_in, None);

    h.drain().await;
    h.advance(tuning::PROBE_INTERVAL).await;

    assert_eq!(sequences(&row(&h)), (1, 1, false));
    assert!(sent_since(&h, before, RUNS_PATH));
}

#[tokio::test]
async fn 刷新的目標都處理完時done追上started() {
    let h = create_quiet();
    h.drain().await;
    let runs = h.github.count(RUNS_PATH);
    let pulls = h.github.count(PULLS_PATH);

    h.post_and_drain(EngineCommand::CliRefresh).await;

    assert_eq!(sequences(&row(&h)), (1, 1, false));
    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
    assert_eq!(h.github.count(PULLS_PATH), pulls + 1);
}

#[tokio::test]
async fn 第一次刷新完成時done還小於第二個訊號的序號() {
    let h = create_quiet();
    h.drain().await;
    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;
    let first = row(&h);
    assert_eq!((first.refresh_started_seq, first.refresh_done_seq), (1, 0));

    // 第二個命令列這時讀到 s0 = 1、d0 = 0，要等 done ≥ max(s0, d0) + 1 = 2（spec §10.5 命令列端第 5 點）。
    h.engine().post(EngineCommand::CliRefresh);
    let mut seen = Vec::new();
    for _ in 0..IDLE_STEPS {
        let sent = h.step().await;
        let row = row(&h);
        seen.push((row.refresh_started_seq, row.refresh_done_seq));
        if sent == 0 {
            break;
        }
    }

    // 第一次刷新完成的那一步，第二次刷新已經開始：done = 1 < 2，第二個命令列不會拿第一次的結果當成自己的。
    let first_done = seen.iter().find(|(_, done)| *done >= 1);
    assert_eq!(first_done, Some(&(2, 1)));
    assert_eq!(seen.last(), Some(&(2, 2)));
}

#[tokio::test]
async fn 刷新途中進入全域暫停時結束並標partial() {
    let h = create_quiet();
    h.drain().await;
    secondary_limit_once(&h.github, RUNS_PATH);

    h.post_and_drain(EngineCommand::CliRefresh).await;

    let row = row(&h);
    assert_eq!(sequences(&row), (1, 1, true));
    assert!(payload(&row).connection.paused_until.is_some());
}

#[tokio::test]
async fn 刷新目標被靜音移除也算處理完() {
    let h = create_quiet();
    h.drain().await;
    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;
    assert_eq!(row(&h).refresh_done_seq, 0);
    let count = h.github.api_requests().len();

    h.engine().post(EngineCommand::SetOverride { repo_id: REPO_ID, value: MUTED });
    h.step().await;

    // 已移出排程的目標算處理完（spec §10.5 第 4 點），不是被全域狀態擋住，也沒有超時：不標 partial。
    assert_eq!(sequences(&row(&h)), (1, 1, false));
    assert!(!sent_since(&h, count, RUNS_PATH));
}

#[tokio::test]
async fn 超過90秒強制收尾並標partial() {
    let h = create_quiet();
    h.drain().await;
    h.github.override_error("/user", INTERNAL_SERVER_ERROR, "Server Error");
    h.restart().await;
    let before = h.github.api_requests().len();

    // E1 一直回 5xx：認證還在確認（不算被擋住），排好的目標卻一直送不出去。
    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;
    h.advance_in_steps(tuning::REFRESH_COMPLETION_MAX - TICK, TimeSpan::from_secs(10)).await;
    let waiting = row(&h);
    assert_eq!((waiting.refresh_started_seq, waiting.refresh_done_seq), (1, 0));

    h.advance(TICK).await;

    assert_eq!(sequences(&row(&h)), (1, 1, true));
    assert!(!sent_since(&h, before, RUNS_PATH));
}

#[tokio::test]
async fn 刷新等待中背景迴圈不空轉() {
    let h = create_quiet();
    h.drain().await;
    h.github.override_error("/user", INTERNAL_SERVER_ERROR, "Server Error");
    h.restart().await;

    // 時鐘不前進：刷新的目標送不出去，迴圈要等到 E1 重試、心跳或刷新的上限，不是一直空轉。
    h.engine().post(EngineCommand::CliRefresh);
    h.engine().start(&Cancel::none()).await.unwrap();
    wait_until(|| h.cache.get_status_snapshot().unwrap().is_some_and(|row| row.refresh_started_seq == 1)).await;
    assert_loop_is_idle(&h).await;
    assert_eq!(row(&h).refresh_done_seq, 0);
    h.engine().dispose().await;
}

#[tokio::test]
async fn 刷新中再收到訊號會在結束後再做一次() {
    let h = create_quiet();
    h.drain().await;
    let runs = h.github.count(RUNS_PATH);
    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;

    // 進行中又收到（不管幾個）：不合併進這一次、也不動 started，結束後再做一次（最多一次）。
    h.engine().post(EngineCommand::CliRefresh);
    h.engine().post(EngineCommand::CliRefresh);
    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;
    assert_eq!(row(&h).refresh_started_seq, 1);

    h.drain().await;

    assert_eq!(sequences(&row(&h)), (2, 2, false));
    assert_eq!(h.github.count(RUNS_PATH), runs + 2);
}

#[tokio::test]
async fn 開始刷新後全量刷新丟例外時這一次立即結束並標partial() {
    const INJECTED: &str = "測試注入的全量刷新例外";
    let h = create_quiet();
    h.drain().await;
    let armed = Arc::new(AtomicBool::new(true));
    let trigger = armed.clone();
    h.clock.before_utc_now(move || {
        if trigger.load(Ordering::Relaxed) && called_from("FullRefresh") && trigger.swap(false, Ordering::Relaxed) {
            panic!("{INJECTED}");
        }
    });

    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;

    // started 已經加 1：done 立即追上並標 partial，正在等的命令列不必等到逾時；例外照常寫 error.log。
    assert!(!armed.load(Ordering::Relaxed));
    assert_eq!(sequences(&row(&h)), (1, 1, true));
    assert!(h.error_log_text().contains(INJECTED));

    // 之後的刷新照常。
    h.clock.clear_before_utc_now();
    h.post_and_drain(EngineCommand::CliRefresh).await;
    assert_eq!(sequences(&row(&h)), (2, 2, false));
}

#[tokio::test]
async fn 重新啟動後序號接續() {
    let h = create_quiet();
    h.drain().await;
    h.post_and_drain(EngineCommand::CliRefresh).await;
    assert_eq!(sequences(&row(&h)), (1, 1, false));

    h.restart().await;
    h.step().await;
    assert_eq!(sequences(&row(&h)), (1, 1, false));

    h.post_and_drain(EngineCommand::CliRefresh).await;

    assert_eq!(sequences(&row(&h)), (2, 2, false));
}

// ── 輔助 ───────────────────────────────────────────────────────────

/// 預設 repo 有一筆一天前成功的 run：安靜間隔是上限 300 秒，期間只有每 30 秒的探測，狀態表的內容不變。
fn create_quiet() -> EngineHarness {
    create_quiet_with(|_| {})
}

fn create_quiet_with(arrange: impl FnOnce(&EngineHarness)) -> EngineHarness {
    EngineHarness::create(|h| {
        let yesterday = start() - TimeSpan::from_days(1);
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), yesterday));
        arrange(h);
    })
}

/// 預設 repo 只有一筆半小時前開始、20 分鐘前更新的 run。
fn create_with_run(status: &str, conclusion: Option<&str>) -> EngineHarness {
    EngineHarness::create(|h| {
        let run = fake_data::run(9001, 42, status, conclusion, start() - TimeSpan::from_mins(30));
        h.main.runs.lock().push(run.updated(start() - TimeSpan::from_mins(20)));
    })
}

fn row(h: &EngineHarness) -> StatusSnapshotRow {
    h.cache.get_status_snapshot().unwrap().expect("a status row")
}

fn payload(row: &StatusSnapshotRow) -> StatusPayload {
    status_json::deserialize(&row.status_json).unwrap().expect("a status payload")
}

/// 命令列刷新的 started、done 與 partial。
fn sequences(row: &StatusSnapshotRow) -> (i64, i64, bool) {
    (row.refresh_started_seq, row.refresh_done_seq, row.refresh_partial)
}

fn failure_count(h: &EngineHarness) -> usize {
    h.error_log_text().matches(INJECTED_WRITE_FAILURE).count()
}

pub(super) fn banner_kind(h: &EngineHarness) -> Option<BannerKind> {
    h.last().banner.as_ref().map(|banner| banner.kind)
}

/// 第 `count` 個之後的 API 請求有沒有這個路徑。
fn sent_since(h: &EngineHarness, count: usize, path: &str) -> bool {
    h.github.api_requests()[count..].iter().any(|sent| sent == path)
}

/// 這個路徑的下一個請求回次級限流（帶 retry-after），只回這一次。
fn secondary_limit_once(github: &FakeGitHub, path: &str) {
    github.override_times(path, 1, |github, _| {
        let message = "You have exceeded a secondary rate limit. Please wait a few minutes before you try again.";
        Ok(github.error(FORBIDDEN, message, &[("retry-after", &RETRY_AFTER_SECONDS.to_string())]))
    });
}

/// 第一個路徑符合的請求送出時，狀態表的那一列。
fn record_row_at_request(
    h: &EngineHarness,
    matches: impl Fn(&str) -> bool + Send + Sync + 'static,
) -> Arc<Mutex<Option<StatusSnapshotRow>>> {
    let recorded = Arc::new(Mutex::new(None));
    let (slot, cache) = (recorded.clone(), h.cache.clone());
    h.github.on_request(move |request| {
        let mut slot = slot.lock();
        if slot.is_none() && matches(request.url.path()) {
            *slot = cache.get_status_snapshot().unwrap();
        }
    });
    recorded
}

/// 暖機後網路中斷：全量刷新的 3 個請求都是連線層錯誤，轉成離線（同 MonitorEngineTests）。
async fn go_offline(h: &EngineHarness) {
    h.drain().await;
    h.github.set_network_down(true);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(h.last().offline);
}

/// 讓背景迴圈跑到 `condition` 成立；時間不前進，跑不到就失敗。
pub(super) async fn wait_until(condition: impl Fn() -> bool) {
    const MAX_ROUNDS: usize = 100;
    for _ in 0..MAX_ROUNDS {
        if condition() {
            return;
        }
        settle().await;
    }
    panic!("背景迴圈沒有走到預期的狀態");
}

/// 時間不前進時背景迴圈應該停下來等：再給它機會跑，最多只多發布幾份快照。
pub(super) async fn assert_loop_is_idle(h: &EngineHarness) {
    let before = h.snapshots().len();
    settle().await;
    let published = h.snapshots().len() - before;
    assert!(published <= MAX_IDLE_SNAPSHOTS, "背景迴圈空轉：發布了 {published} 份快照");
}

/// 只有 `rows` 的快照；其他欄位是空的或預設值。
pub(super) fn snapshot(rows: Vec<RunRow>) -> MonitorSnapshot {
    MonitorSnapshot {
        rows: Arc::new(rows),
        summary: StatusSummary {
            state: OverallState::NoData,
            pending_count: 0,
            failing_count: 0,
            stale_repo_count: 0,
            issues: ConnectionIssue::NONE,
        },
        last_updated_utc: None,
        rate_limit: None,
        repos: Arc::default(),
        banner: None,
        loading: LoadingProgress { completed: 0, total: 0 },
        auth: AuthStatus::Ok,
        token_source: TokenSource::GhStored,
        tray_issue_line: None,
        offline: false,
        refresh_mode: RefreshMode::Auto,
        watched_run_ids: Arc::default(),
        eta: Arc::default(),
        completed_durations: Arc::default(),
        pull_request_numbers: Arc::default(),
        repo_list_fetched: false,
        actions: Arc::default(),
        cancelling: Arc::default(),
        writes_enabled: false,
        sequence: 0,
    }
}

/// 主清單上預設 repo 的一列；`tracked_failure` 是主清單判斷的「追蹤中的失敗」。
pub(super) fn main_list_row(id: i64, status: &str, conclusion: Option<&str>, tracked_failure: bool) -> RunRow {
    let repo = RepoInfo {
        id: REPO_ID,
        full_name: REPO_NAME.to_owned(),
        name: "sample-app".to_owned(),
        owner_id: fake_data::ORG_ID,
        owner_login: fake_data::ORG_LOGIN.to_owned(),
        owner_type: "Organization".to_owned(),
        is_private: false,
        is_fork: false,
        is_archived: false,
        is_disabled: false,
        default_branch: "main".to_owned(),
        html_url: format!("https://github.com/{REPO_NAME}"),
        pushed_at: Some(start() - TimeSpan::from_days(2)),
        category: RepoCategory::Organization,
    };
    let run = RunInfo {
        id,
        repo_id: REPO_ID,
        workflow_id: fake_data::WORKFLOW_ID,
        workflow_name: Some(WORKFLOW_NAME.to_owned()),
        path: fake_data::WORKFLOW_PATH.to_owned(),
        run_number: 1,
        run_attempt: 1,
        display_title: "Fix login button".to_owned(),
        event: "push".to_owned(),
        status: Some(status.to_owned()),
        conclusion: conclusion.map(str::to_owned),
        head_branch: Some("main".to_owned()),
        head_sha: fake_data::MAIN_SHA.to_owned(),
        head_repo_id: REPO_ID,
        head_repo_full_name: Some(REPO_NAME.to_owned()),
        head_repo_html_url: Some(format!("https://github.com/{REPO_NAME}")),
        actor_id: Some(fake_data::MY_ID),
        actor_login: Some(fake_data::MY_LOGIN.to_owned()),
        triggering_actor_login: Some(fake_data::MY_LOGIN.to_owned()),
        pull_request_numbers: Vec::new(),
        run_started_at: Some(start()),
        created_at: start(),
        updated_at: start(),
        html_url: format!("https://github.com/{REPO_NAME}/actions/runs/{id}"),
    };
    RunRow {
        state: map_run(&run),
        run: Arc::new(run),
        repo: Arc::new(repo),
        workflow_name: WORKFLOW_NAME.to_owned(),
        is_tracked_failure: tracked_failure,
    }
}
