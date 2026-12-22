//! 整合審查回報的問題，第 4～9 輪（MonitorEngineReviewTests.cs 第 1866 行起；之前的在 `review_early.rs`）：
//! 每個測試重現一個情境，之後當成回歸測試。
//!
//! 和 C# 版不同的寫法：
//! - 擋住請求用 `FakeGitHub::hold`；背景的工作跑在同一個執行緒上，`settle` 之後就是它能跑到的最遠處，不必等真實時間。
//! - 注入點（`before_utc_now`、`on_request`）要活得比測試函式久，所以環境放在 `Arc` 裡，注入點拿 `Weak`。

// 測試名稱沿用 C# 版，裡面有大寫的 E1、PR、F5 等代號。
#![allow(non_snake_case)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::cancel::Cancel;
use iigy_core::data::{StatusReadKind, clear_all_pools, database_initializer, status_snapshot_reader};
use iigy_core::discovery::SkipReason;
use iigy_core::engine::{BannerInfo, BannerKind, CopyLogResult, EngineCommand, MonitorSnapshot, engine_text};
use iigy_core::http::TransportError;
use iigy_core::models::{
    AppSettings, AuthMode, ConnectionIssue, OverallState, RefreshMode, RepoCategory, RepoOverride,
};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::{hooks, polling, tuning};
use iigy_test_support::engine_harness::{
    LIST_A_PATH, PROBE_A_PATH, RUNS_PATH, SEED_PATH, STALE_REPO_ID, STALE_REPO_NAME, WORKFLOWS_PATH, other_fake_token,
    start, stuck_feature_run,
};
use iigy_test_support::fake_data::Item;
use iigy_test_support::fake_github::API_HOST;
use iigy_test_support::{EngineHarness, FAKE_TOKEN, Hold, Reply, fake_data, settle};
#[cfg(windows)]
use parking_lot::Mutex;
use tokio::task::JoinHandle;

const COLLABORATOR: &str = "carol/shared-tool";
const JOBS_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9001/jobs?filter=latest&per_page=100";
const RUN_DETAIL_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9100";
const PR_SEED_PATH: &str =
    "/repos/octo-org/sample-app/actions/runs?head_sha=1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d&per_page=30";
const STALE_WORKFLOWS_PATH: &str = "/repos/octo-org/sample-old/actions/workflows?per_page=100";
const STALE_RUNS_PATH: &str = "/repos/octo-org/sample-old/actions/runs?per_page=30";
const STALE_PR_SEED_PATH: &str =
    "/repos/octo-org/sample-old/actions/runs?head_sha=1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d&per_page=30";
const STALE_LINT_SEED_PATH: &str = "/repos/octo-org/sample-old/actions/workflows/161336/runs?branch=main&per_page=5";
const STALE_PULLS_PATH: &str = "/repos/octo-org/sample-old/pulls?state=open&per_page=100";

/// 清單 A、B 的第 2 頁與清單 B 的第 1 頁（假 GitHub 的 Link next）。
const LIST_A_SECOND_PAGE: &str = "/user/repos?affiliation=owner,organization_member&per_page=100&page=2";
const LIST_B_PATH: &str = "/user/repos?affiliation=collaborator&per_page=100";
const LIST_B_SECOND_PAGE: &str = "/user/repos?affiliation=collaborator&per_page=100&page=2";

/// 空轉檢查的上限：迴圈每醒來一次發布一份快照，正常情況下這段期間最多醒來幾次。
const MAX_IDLE_SNAPSHOTS: usize = 5;

/// 等重試的測試每次推進的時間：遠短於一小時的重試間隔，又不必一秒一秒推。
const RETRY_STEP: TimeSpan = TimeSpan::from_mins(5);

/// 重建資料庫退避期間連跑幾步（時間不前進），確認不會每一步都重試、都寫 error.log。
const IDLE_STEPS: usize = 20;

/// 另一個假帳號（換帳號、換 token 的情境）。
const BOB_ID: i64 = 1002;
const BOB_LOGIN: &str = "bob";

/// 第二個假 workflow。
const LINT_WORKFLOW_ID: i64 = 161336;
const LINT_WORKFLOW_NAME: &str = "Lint";
const LINT_WORKFLOW_PATH: &str = ".github/workflows/lint.yml";

/// 模擬 account 表持續寫不進去（例如磁碟滿或唯讀）的 trigger 與它的錯誤訊息。
const INJECTED_WRITE_FAILURE: &str = "測試注入的帳號寫入失敗";
const BLOCK_ACCOUNT_WRITES: &str = "CREATE TRIGGER block_account BEFORE INSERT ON account
     BEGIN SELECT RAISE(ABORT, '測試注入的帳號寫入失敗'); END;";

/// 同一個組織的第二個假 repo。
const OTHER_REPO_ID: i64 = 2002;
const OTHER_REPO_NAME: &str = "octo-org/other-app";

/// bob 自己的假 repo（換帳號之前是協作 repo）。
const BOB_REPO_ID: i64 = 2050;
const BOB_REPO_NAME: &str = "bob/tool";

/// 無法分類的 403（不是限流、也不是「Resource not accessible by」，spec §6.4 第 4 列）。
const FORBIDDEN_BY_POLICY: &str = "Forbidden by organization policy";

/// ETA 樣本的索引（`database_initializer` 建立）：查 ETA 樣本時才會讀它。
#[cfg(windows)]
const DURATION_SAMPLES_INDEX: &str = "idx_duration_samples_workflow";

/// workflow 都已停用的假 repo（第 8 條）與它的 workflow。
const DORMANT_REPO_ID: i64 = 2009;
const DORMANT_REPO_NAME: &str = "octo-org/dormant";
const DORMANT_WORKFLOW_ID: i64 = 161337;

/// 重建後在新的資料庫弄壞的表：重讀 DB（`load_from_database`）會讀它，監看的其他步驟不讀不寫（只有靜音與強制納入會寫），
/// 弄壞之後監看照常，只有重建時的重讀會讀到損毀。
const REBUILT_CORRUPT_TABLE: &str = "repo_overrides";

/// 連續改名重建幾次之後，又讀到損毀就改用退避（引擎的同名常數）。
const REBUILDS_BEFORE_BACKOFF: i64 = 2;

/// 達到重建門檻之後要看到第幾個請求：第一個在達到門檻的那一步，第二個一定在下一步。
const REQUESTS_THROUGH_NEXT_STEP: usize = 2;

/// 持續損毀時觀察重建次數上限的時間。
const REBUILD_OBSERVATION: TimeSpan = TimeSpan::from_mins(10);

/// 持續損毀只留第一份備份：之後的重試都是這個程序自己重建的檔，沒有設過靜音或強制納入就丟棄。
const FIRST_BACKUP_ONLY: usize = 1;

/// 觀察持續損毀不多留備份的時間：遠長於退避上限，重試已經到上限好幾次。
const PERSISTENT_OBSERVATION: TimeSpan = TimeSpan::from_hours(2);

/// 暫停中按幾次 F5（每次間隔超過 `REBUILD_STREAK_WINDOW`）。
const REFRESH_PRESSES: usize = 3;

/// 模擬睡眠喚醒的時間：遠長於 `REBUILD_STREAK_WINDOW`。
const SLEEP_GAP: TimeSpan = TimeSpan::from_days(1);

/// 比一頁清單多幾個 repo 的世界：探測的第 1 頁（`LIST_PAGE_SIZE`）放不下，完整清單要 2 頁。
const REPOS_BEYOND_ONE_PAGE: usize = tuning::LIST_PAGE_SIZE as usize + 5;
const LIST_PAGES_BEYOND_ONE_PAGE: usize = 2;

/// 那些假 repo 與假 run 的 id 起點，不和其他假資料重複。
const MANY_REPOS_BASE_ID: i64 = 50000;
const MANY_COLLABORATOR_REPOS_BASE_ID: i64 = 51000;
const MANY_RUNS_ID_OFFSET: i64 = 10000;

/// [`COLLABORATOR`] 的假 repo id。
const COLLABORATOR_REPO_ID: i64 = 2006;

/// 節流器的視窗（`MAX_REQUESTS_PER_MINUTE` 的「分鐘」）。
const REQUEST_WINDOW: TimeSpan = TimeSpan::from_mins(1);

/// 送完 [`REPOS_BEYOND_ONE_PAGE`] 個 repo 的 E3、E4、E7 最多要幾分鐘的保險上限。
const MAX_DRAIN_MINUTES: usize = 30;

/// 重新啟動的次數比編號備份上限多幾次。
const RESTARTS_BEYOND_LIMIT: usize = 3;

/// 編號備份滿額之後的固定檔名（`database_initializer`）。
const LATEST_BACKUP_NAME: &str = "cache.db.corrupt-latest.bak";

/// 丟棄損毀的資料庫之前 error.log 的標題（引擎）。
const DISCARDED_LOG_CONTEXT: &str = "未保留損毀的快取資料庫";

/// 中間隔著乾淨步驟的情境跑幾輪，每輪 `REQUEST_WINDOW`：要多於這段時間內重建次數的上限（門檻 + 退避重試），
/// 不算連續、每輪都重建時才會超過上限。
const CLEAN_STEP_ROUNDS: usize = 15;

/// 退避到上限之後再觀察幾次重試。
const RETRIES_OBSERVED_AT_BACKOFF_MAX: i32 = 3;

/// 給 [`corrupt_after_each_rebuild`]：請求進來時才弄壞，這個請求的回應寫入時讀到損毀。
const DURING_REQUEST: &str = "請求進來時";

// ── 第 4 輪：E1 處理丟出例外 ──────────────────────────────────────

#[tokio::test]
async fn account表寫入失敗時時間不前進連跑多步user只送1次() {
    let h = create(|h| h.execute(BLOCK_ACCOUNT_WRITES));

    for _step in 0..IDLE_STEPS {
        h.step().await;
    }

    // 帳號寫不進 DB 時先留在記憶體、照常開始輪詢（spec §15 單輪失敗不讓迴圈停掉）：不會每一步都重送 E1、都寫一筆 error.log。
    assert_eq!(h.github.count("/user"), 1);
    assert_eq!(h.error_log_text().matches(INJECTED_WRITE_FAILURE).count(), 1);
    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert!(h.github.count(RUNS_PATH) > 0);
}

#[tokio::test]
async fn account表寫入失敗時背景迴圈照常輪詢而不重送user() {
    let h = create(|h| h.execute(BLOCK_ACCOUNT_WRITES));

    // 時鐘不前進：修正前背景迴圈每一步都重送 E1，直到節流器的每分鐘上限，之後一直等，E4 永遠送不出去。
    h.engine().start(&Cancel::none()).await.unwrap();
    settle().await;
    assert!(h.github.count(RUNS_PATH) > 0);

    assert_eq!(h.github.count("/user"), 1);
    h.engine().dispose().await;
}

#[tokio::test]
async fn 送出E1前讀http_cache失敗時退避而不是每一步都重試() {
    let h = create(|h| h.execute("ALTER TABLE http_cache RENAME TO http_cache_hidden;"));

    for _step in 0..IDLE_STEPS {
        h.step().await;
    }

    // E1 送出前讀 ETag 就失敗：和連線失敗一樣退避後再送（spec §6.4、§15），不會每一步都重試、都寫一筆 error.log。
    assert_eq!(h.error_log_text().matches("no such table: http_cache").count(), 1);
    assert_eq!(h.github.count("/user"), 0);

    h.execute("ALTER TABLE http_cache_hidden RENAME TO http_cache;");
    h.advance(tuning::OFFLINE_PROBE_INITIAL).await;

    assert_eq!(h.github.count("/user"), 1);
    assert_eq!(h.last().auth, AuthStatus::Ok);
}

// ── 第 4 輪：檢查連線用的是哪一把 token ───────────────────────────

#[tokio::test]
async fn 檢查連線的E1回來時token已經換掉就不套用帳號() {
    let h = create_with_completed_run();
    h.drain().await;
    let user = hold_first_token_user(&h, 200);

    let check = spawn_check_connection(&h);
    wait_until_held(&user).await;

    // 檢查連線的 E1（舊 token）還在路上時按了「重新檢查」，換到另一個帳號的 token，輪詢用它驗證成功。
    h.tokens.returns(&other_fake_token());
    h.engine().post(EngineCommand::RecheckAuth);
    assert_eq!(h.step().await, 1);
    assert_eq!(h.cache.get_account().unwrap().map(|account| account.user_id), Some(BOB_ID));

    user.release();
    finished(check).await;
    h.drain().await;

    // 舊 token 的結果只回給「檢查連線」，不能蓋掉輪詢已經用新 token 驗證過的帳號。
    assert_eq!(h.cache.get_account().unwrap().map(|account| account.user_id), Some(BOB_ID));
}

#[tokio::test]
async fn 檢查連線的E1回來時新token還沒驗證就不開始輪詢() {
    let h = create_with_completed_run();
    h.drain().await;
    let user = hold_first_token_user(&h, 502);

    let check = spawn_check_connection(&h);
    wait_until_held(&user).await;

    // 重新檢查換到新 token，它的 E1 遇到 5xx、還在退避：新 token 還沒驗證（handoff Task 10）。
    h.tokens.returns(&other_fake_token());
    h.engine().post(EngineCommand::RecheckAuth);
    assert_eq!(h.step().await, 1);
    let runs = h.github.count(RUNS_PATH);

    user.release();
    finished(check).await;
    h.drain().await;

    // 舊 token 的檢查結果不能讓新 token 跳過 E1 驗證就開始輪詢（spec §13.2）。
    assert_eq!(h.github.count(RUNS_PATH), runs);
}

// ── 第 5 輪：5xx 退避中的目標被移出排程再排回去 ───────────────────

#[tokio::test]
async fn E5回5xx退避中暫停再恢復或靜音再取消靜音不提前重送() {
    let h = create(|h| h.github.override_error(SEED_PATH, 502, "Server Error"));
    h.drain().await;
    assert_eq!(h.github.count(SEED_PATH), 1);

    // 5xx 讓 E5 退避（不短於正常間隔 `SEED_RECHECK`，spec §6.4）；暫停、靜音把它移出排程，排回去時仍照退避，不立即補抓。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;
    assert_eq!(h.github.count(SEED_PATH), 1);

    h.post_and_drain(mute(fake_data::REPO_ID)).await;
    h.post_and_drain(EngineCommand::SetOverride { repo_id: fake_data::REPO_ID, value: RepoOverride::NONE }).await;
    assert_eq!(h.github.count(SEED_PATH), 1);

    // 從上一次送出起算退避後的間隔才再試；成功一次才恢復正常間隔（spec §6.4）。
    h.advance_in_steps(tuning::SEED_RECHECK - RETRY_STEP, RETRY_STEP).await;
    assert_eq!(h.github.count(SEED_PATH), 1);
    h.advance_in_steps(RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.github.count(SEED_PATH), 2);
}

#[tokio::test]
async fn PR分支補抓回5xx退避中暫停再恢復不提前重送() {
    let h = create(|h| {
        h.arrange_open_pull_request_with_older_failure();
        h.github.override_error(PR_SEED_PATH, 502, "Server Error");
    });
    h.drain().await;
    assert_eq!(h.github.count(PR_SEED_PATH), 1);

    // 恢復時 E7 回 304 會重新挑補抓對象：退避中的補抓照退避後的間隔（spec §6.4），不立即重送。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;
    assert_eq!(h.github.count(PR_SEED_PATH), 1);

    h.advance_in_steps(tuning::QUIET_MAX - tuning::ACTIVE_REPO_INTERVAL, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(PR_SEED_PATH), 1);
    h.advance_in_steps(tuning::ACTIVE_REPO_INTERVAL * 2.0, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(PR_SEED_PATH), 2);
}

#[tokio::test]
async fn E6回5xx退避中暫停再恢復不重設退避() {
    let stuck = stuck_feature_run();
    let h = create(|h| h.main.runs.lock().push(stuck.clone()));
    h.drain().await;

    // 這筆 run 被擠出第 1 頁、改由 E6 以 `QUIET_MAX` 追蹤；E6 一律回 5xx，第一次送出之後退避到 `REPO_ERROR_BACKOFF_MAX`。
    h.main.runs.lock().clear();
    h.main.older_runs.lock().push(stuck);
    h.github.override_error(RUN_DETAIL_PATH, 502, "Server Error");
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    h.advance_in_steps(tuning::QUIET_MAX, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 1);

    // 剛送出就暫停再恢復：排回去的 E6 從上一次送出起算退避後的間隔，退避等級不重設（spec §6.4）。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;
    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX - tuning::ACTIVE_REPO_INTERVAL, tuning::ACTIVE_REPO_INTERVAL)
        .await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 1);

    h.advance_in_steps(tuning::ACTIVE_REPO_INTERVAL * 2.0, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 2);
}

#[tokio::test]
async fn stale首次檢查回5xx退避中暫停再恢復不提前重送() {
    let h = create(|h| {
        h.arrange_stale_repo_with_recent_run();
        h.github.override_error(STALE_WORKFLOWS_PATH, 502, "Server Error");
    });
    h.drain().await;
    assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 1);

    // stale 首次檢查（Q7）的 5xx 也只讓它自己退避（spec §6.4）：暫停再恢復時不立即重送。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;
    assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 1);

    h.advance_in_steps(tuning::QUIET_MAX - tuning::ACTIVE_REPO_INTERVAL, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 1);
    h.advance_in_steps(tuning::ACTIVE_REPO_INTERVAL * 2.0, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 2);
}

// ── 第 5 輪：不屬於 repo 的目標等錯誤重試 ─────────────────────────

#[tokio::test]
async fn 探測回403等重試時切換固定刷新秒數或暫停再恢復不提前重送() {
    let h = create(|h| h.github.override_error(PROBE_A_PATH, 403, FORBIDDEN_BY_POLICY));
    h.drain().await;
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(PROBE_A_PATH), 1);

    // 非限流的 403：探測改成每 `PERMISSION_RETRY_INTERVAL` 重試一次（spec §6.1 最後一列、§6.4 第 4 列），
    // 切換固定秒數不提前重送。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Minute1)).await;
    h.advance_in_steps(RETRY_STEP, tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(PROBE_A_PATH), 1);

    // 暫停再恢復（全量刷新加上排回週期性目標）也一樣。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;
    assert_eq!(h.github.count(PROBE_A_PATH), 1);

    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL - RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.github.count(PROBE_A_PATH), 1);
    h.advance_in_steps(RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.github.count(PROBE_A_PATH), 2);
}

#[tokio::test]
async fn 探測回403後再試成功就恢復隨全量刷新立即送出() {
    let h = create(|h| {
        h.github.override_times(PROBE_A_PATH, 1, |github, _| Ok(github.error(403, FORBIDDEN_BY_POLICY, &[])))
    });
    h.drain().await;
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(PROBE_A_PATH), 1);

    // 照重試間隔再試一次就成功：不再是錯誤狀態的目標，F5 照常立即送探測（spec §6.6）。
    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, RETRY_STEP).await;
    assert_eq!(h.github.count(PROBE_A_PATH), 2);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.github.count(PROBE_A_PATH), 3);
}

// ── 第 5 輪：等驗證期間拿不到 token ───────────────────────────────

#[tokio::test]
async fn E1退避中重新檢查拿不到token之後不送不帶憑證的請求() {
    let h = create(fail_user_with_token);
    assert_eq!(h.step().await, 1);
    assert_eq!(h.last().auth, AuthStatus::Unknown);

    // 啟動時的 E1 遇到 5xx、還在退避；這時 gh 已經登出，按「重新檢查」拿不到任何 token：進入未登入（spec §13.2 第 2 點）。
    h.tokens.returns_none();
    h.engine().post(EngineCommand::RecheckAuth);
    h.step().await;
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);

    // 未登入時停止所有輪詢：原本等退避的 E1 不能不帶憑證送出（spec §13.2、§17「未登入狀態不送 API」）。
    let requests = h.github.api_requests().len();
    h.advance_in_steps(tuning::AUTH_RECHECK_INTERVAL - tuning::OFFLINE_PROBE_INITIAL, tuning::OFFLINE_PROBE_INITIAL)
        .await;
    assert_eq!(h.github.api_requests().len(), requests);
    assert!(!sent_without_token(&h));
}

#[tokio::test]
async fn E1退避中使用者操作收到401而重取不到token之後不送不帶憑證的請求() {
    let h = create(|h| {
        h.main.runs.lock().push(
            fake_data::run(9001, 42, "completed", Some("failure"), start() - mins(30)).updated(start() - mins(20)),
        )
    });
    h.drain().await;
    h.restart().await;
    fail_user_with_token(&h);
    assert_eq!(h.step().await, 1);
    assert_eq!(h.last().auth, AuthStatus::Unknown);

    // E1 還在退避時複製失敗 log：E8 收到 401，重新取得 token 卻拿不到（例如 gh 已登出），進入未登入（spec §13.2 第 2 點）。
    h.github.override_error(JOBS_PATH, 401, "Bad credentials");
    h.tokens.returns_none();
    let copy = copy_failed_log(&h).await;
    assert!(!copy.success);
    h.step().await;
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);

    let requests = h.github.api_requests().len();
    h.advance_in_steps(tuning::AUTH_RECHECK_INTERVAL - tuning::OFFLINE_PROBE_INITIAL, tuning::OFFLINE_PROBE_INITIAL)
        .await;
    assert_eq!(h.github.api_requests().len(), requests);
    assert!(!sent_without_token(&h));
}

// ── 第 5 輪：執行中重建資料庫 ─────────────────────────────────────

#[tokio::test]
async fn 執行中重建資料庫後原本靜音的repo在靜音期間完成的失敗只記suppressed() {
    let other_running = fake_data::run(9301, 5, "in_progress", None, start() - mins(1))
        .updated(start())
        .in_repo(OTHER_REPO_ID, OTHER_REPO_NAME)
        .actor(BOB_ID, BOB_LOGIN);
    let h = create(|h| {
        h.cache.set_override(fake_data::REPO_ID, RepoOverride { muted: true, force_included: false }).unwrap();
        h.github
            .add_repo(fake_data::repo(OTHER_REPO_ID, OTHER_REPO_NAME, Some(start() - days(2))))
            .runs
            .lock()
            .push(other_running.clone());
    });
    h.drain().await;
    assert!(!h.repo_row(fake_data::REPO_ID).monitored);

    // 靜音期間（程式啟動之後）預設分支失敗；靜音的 repo 不輪詢，這筆失敗從沒被觀察過。
    h.main
        .runs
        .lock()
        .push(fake_data::run(9001, 42, "completed", Some("failure"), start() + mins(10)).updated(start() + mins(12)));
    h.advance_in_steps(mins(15), tuning::ACTIVE_REPO_INTERVAL).await;

    // run_attempts 表損毀；other-app 的 run 完成時寫入才讀到損毀，改名重建後重新抓取。靜音設定跟著遺失（spec §14.3、§15）。
    h.corrupt_table("run_attempts");
    fake_data::complete(&other_running, "success", h.clock.utc_now());
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(backup_paths(&h).len(), 1);
    let rebuilt_at = h.clock.utc_now();
    h.advance_in_steps(mins(10), tuning::ACTIVE_REPO_INTERVAL).await;

    // 重建後不會一次跳出一堆舊通知（spec §9.3 最後一點、§14.3）：原本靜音的 repo 是因為重建才開始監看，
    // 界線是重建的時間（同「取消靜音」以操作時間為界線，spec §9.3），靜音期間完成的只記 suppressed。
    assert!(h.repo_row(fake_data::REPO_ID).monitored);
    assert!(h.toasts().is_empty());
    assert!(h.cache.contains(9001, 1, "failure").unwrap());
    assert_eq!(h.cache.get_repo_states().unwrap()[&fake_data::REPO_ID].baseline_t0, Some(rebuilt_at));
}

#[tokio::test]
async fn 執行中重建資料庫後剛取消靜音的repo仍以取消靜音的時間為界線() {
    let h = create(|h| {
        h.cache.set_override(fake_data::REPO_ID, RepoOverride { muted: true, force_included: false }).unwrap()
    });
    h.drain().await;

    // 靜音期間預設分支失敗；之後取消靜音，第一次 E4 寫入這筆 run 時才讀到 run_attempts 表損毀，改名重建。
    h.main
        .runs
        .lock()
        .push(fake_data::run(9001, 42, "completed", Some("failure"), start() + mins(3)).updated(start() + mins(5)));
    h.advance(mins(10)).await;
    h.corrupt_table("run_attempts");
    let unmuted_at = h.clock.utc_now();
    h.post_and_drain(EngineCommand::SetOverride { repo_id: fake_data::REPO_ID, value: RepoOverride::NONE }).await;
    assert_eq!(backup_paths(&h).len(), 1);
    h.advance_in_steps(mins(10), tuning::ACTIVE_REPO_INTERVAL).await;

    // 重建前的界線（取消靜音的時間，spec §9.3）不因重建而提早成程式啟動時間：靜音期間完成的失敗只記 suppressed。
    assert!(h.repo_row(fake_data::REPO_ID).monitored);
    assert!(h.toasts().is_empty());
    assert!(h.cache.contains(9001, 1, "failure").unwrap());
    assert_eq!(h.cache.get_repo_states().unwrap()[&fake_data::REPO_ID].baseline_t0, Some(unmuted_at));
}

#[tokio::test]
async fn 執行中重建資料庫後被標記的run完成時仍發完成時通知我的提示() {
    let running = fake_data::run(9001, 42, "in_progress", None, start() - mins(1))
        .updated(start())
        .branch("feature/x")
        .sha(fake_data::FEATURE_SHA)
        .actor(BOB_ID, BOB_LOGIN);
    let h = create(|h| h.main.runs.lock().push(running.clone()));
    h.drain().await;
    h.engine().post(EngineCommand::SetWatched { run_id: 9001, watched: true });
    h.step().await;
    assert!(h.last().watched_run_ids.contains(&9001));

    // run_attempts 表損毀；同時這筆 run 成功：寫入時才讀到損毀，改名重建後重新抓取。
    h.corrupt_table("run_attempts");
    fake_data::complete(&running, "success", h.clock.utc_now());
    h.advance_in_steps(mins(10), tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(backup_paths(&h).len(), 1);

    // spec §14.3 只有靜音與強制納入會遺失：「完成時通知我」的標記保留，重新抓回來的完成照常通知一次，之後取消標記（spec §9.1 N3）。
    assert_eq!(single(h.toasts()).title, "成功：octo-org/sample-app · CI #42");
    assert!(h.last().watched_run_ids.is_empty());
    assert!(h.cache.get_watched().unwrap().is_empty());
}

// ── 第 5 輪：換帳號讓認得的 repo 轉成監看 ─────────────────────────

#[tokio::test]
async fn 換帳號讓略過的協作repo變成自己的repo時換帳號之前完成的失敗只記suppressed() {
    let h = create(|h| h.change_settings(|settings| settings.include_collaborator_repos = true));
    let bob_repo = fake_data::repo(BOB_REPO_ID, BOB_REPO_NAME, Some(start() - days(2))).owner(BOB_ID, "User");
    let bob = h.github.add_collaborated_repo(bob_repo);
    h.drain().await;
    assert!(h.repo_row(BOB_REPO_ID).monitored);

    // 關掉「包含協作 repo」：bob/tool 變成略過（第 5 條）；略過期間它的預設分支失敗。
    h.save_settings(|settings| settings.include_collaborator_repos = false);
    h.drain().await;
    assert_eq!(h.repo_row(BOB_REPO_ID).reason, SkipReason::Collaborator);
    bob.runs.lock().push(
        fake_data::run(9501, 3, "completed", Some("failure"), start() + hours(1))
            .updated(start() + hours(1) + mins(2))
            .in_repo(BOB_REPO_ID, BOB_REPO_NAME)
            .actor(BOB_ID, BOB_LOGIN),
    );
    h.advance(hours(3)).await;

    // 設定改成 bob 的 PAT：bob/tool 對新帳號是自己的 repo（清單 A），因為換帳號才開始監看。
    h.github.change_collaborated(|repos| repos.retain(|repo| !Arc::ptr_eq(repo, &bob)));
    h.github.change_owned(|repos| repos.push(Arc::clone(&bob)));
    h.github.set_user(fake_data::user_of(BOB_ID, BOB_LOGIN));
    h.tokens.returns_from(&other_fake_token(), TokenSource::Pat);
    let changed_at = h.clock.utc_now();
    h.save_settings(|settings| settings.auth_mode = AuthMode::Pat);
    h.drain().await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // 因為你的操作才開始監看，界線是換帳號的時間（spec §9.3「改設定」）：換帳號之前完成的只記 suppressed。
    assert_eq!(h.repo_row(BOB_REPO_ID).repo.category, RepoCategory::Own);
    assert!(h.repo_row(BOB_REPO_ID).monitored);
    assert!(h.toasts().is_empty());
    assert!(h.cache.contains(9501, 1, "failure").unwrap());
    assert_eq!(h.cache.get_repo_states().unwrap()[&BOB_REPO_ID].baseline_t0, Some(changed_at));
}

// ── 第 5 輪：最後更新時間 ─────────────────────────────────────────

#[tokio::test]
async fn 以離線狀態啟動時橫幅寫上次的最後更新時間() {
    let h = create_with_completed_run();
    h.drain().await;
    h.advance(tuning::QUIET_MAX).await;
    let last_success = h.cache.get_repo_states().unwrap()[&fake_data::REPO_ID].last_success_at;
    assert!(last_success.is_some());

    // 重新啟動時網路不通：畫面列出快取的 run，連續連線失敗後轉成離線。
    h.github.set_network_down(true);
    h.restart().await;
    h.advance_in_steps(tuning::OFFLINE_PROBE_MAX, tuning::OFFLINE_PROBE_INITIAL).await;
    assert!(h.last().offline);
    assert!(shows_run(&h, 9001));

    // 保留最後資料，標示「離線 · 最後更新時間」（spec §15、§10.2）：最後更新是 DB 記下的最近一次成功回應（spec §7.4）。
    assert_eq!(h.last().last_updated_utc, last_success);
    let local = engine_text::long_time(h.clock.to_local(last_success.unwrap()));
    assert_eq!(banner(&h).text, format!("離線 · 最後更新 {local}"));
}

// ── 第 5 輪：啟動時損毀而改名失敗 ─────────────────────────────────

/// 改名失敗靠 Windows 的檔案共用規則（開著的檔案沒有允許刪除就不能改名），所以只在 Windows 上執行。
#[cfg(windows)]
#[tokio::test]
async fn 啟動時第一份快照讀到損毀而改名失敗時不每一步都寫error_log並照常發布快照() {
    let h = create_with_completed_run();
    h.drain().await;
    h.restart().await;

    // ETA 樣本的索引損毀：啟動時讀 DB 用不到它（初始化照樣成功），組第一份快照讀 ETA 樣本時才讀到損毀。
    h.corrupt_table(DURATION_SAMPLES_INDEX);
    let published = h.snapshots().len();
    {
        let _open = open_without_delete_sharing(&h.database_path());
        // 另一個程式開著 cache.db，改名重建失敗而退避：還沒有上一份快照可以沿用，也不能每一步都重讀 DB、都寫 error.log（spec §15）。
        for _step in 0..IDLE_STEPS {
            h.step().await;
        }

        assert_eq!(h.error_log_text().matches("建立快照").count(), 1);
        assert_eq!(h.error_log_text().matches("重建快取資料庫").count(), 1);
        assert_eq!(h.snapshots().len(), published + IDLE_STEPS);
        assert_eq!(banner(&h).kind, BannerKind::UnexpectedError);
        assert!(lists_repo(&h, fake_data::REPO_ID));
    }

    // 檔案放開之後，下一次重試就改名重建並重新抓取（spec §15）。
    h.advance(tuning::REPO_ERROR_BACKOFF_MAX).await;

    assert_eq!(banner(&h).kind, BannerKind::DatabaseRecovered);
    assert_eq!(backup_paths(&h).len(), 1);
    assert!(shows_run(&h, 9001));
}

// ── 第 5 輪：E1 送出之後才收到的 401 ──────────────────────────────

#[tokio::test]
async fn 檢查連線的E1回來時輪詢已經用同一把token進入未登入就不恢復Ok() {
    let h = create_with_completed_run();
    h.drain().await;
    let user = hold_first_token_user(&h, 200);

    let check = spawn_check_connection(&h);
    wait_until_held(&user).await;

    // 檢查連線的 E1 還在路上時 token 被撤銷：輪詢收到 401，重新取得 token 拿回同一把，進入未登入（spec §13.2 第 2 點）。
    h.github.override_error(PROBE_A_PATH, 401, "Bad credentials");
    h.tokens.returns(FAKE_TOKEN);
    h.engine().post(EngineCommand::RefreshAll);
    assert_eq!(h.step().await, 1);
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    let probes = h.github.count(PROBE_A_PATH);

    user.release();
    finished(check).await;
    h.post_and_drain(EngineCommand::RefreshAll).await;

    // 那次 E1 在 401 之前送出，它的 200 不能把狀態改回 Ok：之後不再用被拒的 token 送出請求（spec §13.2）。
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(h.github.count(PROBE_A_PATH), probes);
}

#[tokio::test]
async fn 啟動驗證的E1回來時使用者操作已經用同一把token進入未登入就不開始輪詢() {
    let h = create(|h| {
        h.main.runs.lock().push(
            fake_data::run(9001, 42, "completed", Some("failure"), start() - mins(30)).updated(start() - mins(20)),
        )
    });
    h.drain().await;
    h.restart().await;
    let user = hold_first_token_user(&h, 200);
    let requests = h.github.api_requests().len();

    // 啟動時的 E1 還在路上：同一時間複製失敗 log 的 E8 收到 401，重新取得 token 拿回同一把，進入未登入（spec §13.2 第 2 點）。
    let verify = spawn_step(&h);
    wait_until_held(&user).await;
    h.github.override_error(JOBS_PATH, 401, "Bad credentials");
    h.tokens.returns(FAKE_TOKEN);
    let copy = copy_failed_log(&h).await;
    assert!(!copy.success);

    user.release();
    finished(verify).await;
    h.drain().await;

    // E1 的 200 不能把狀態改成 Ok：不開始輪詢，不再用被拒的 token 送出請求（spec §13.2）。
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(h.github.api_requests().len(), requests + 2);
}

#[tokio::test]
async fn 已登入時重新檢查的E1回來時使用者操作已經用同一把token進入未登入就不恢復Ok() {
    let h = create(|h| {
        h.main.runs.lock().push(
            fake_data::run(9001, 42, "completed", Some("failure"), start() - mins(30)).updated(start() - mins(20)),
        )
    });
    h.drain().await;
    assert_eq!(h.last().auth, AuthStatus::Ok);
    let user = hold_first_token_user(&h, 200);

    // 已登入時按「重新檢查」拿回同一把 token，這次 E1 還在路上時，複製失敗 log 的 E8 收到 401、重新取得仍是同一把，進入未登入。
    h.tokens.returns(FAKE_TOKEN);
    h.engine().post(EngineCommand::RecheckAuth);
    let recheck = spawn_step(&h);
    wait_until_held(&user).await;
    h.github.override_error(JOBS_PATH, 401, "Bad credentials");
    h.tokens.returns(FAKE_TOKEN);
    let copy = copy_failed_log(&h).await;
    assert!(!copy.success);
    let requests = h.github.api_requests().len();

    user.release();
    finished(recheck).await;
    h.post_and_drain(EngineCommand::RefreshAll).await;

    // 那次 E1 在 401 之前送出，它的 200 不能把狀態改回 Ok（spec §13.2）。
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(h.github.api_requests().len(), requests);
}

// ── 第 6 輪：舊 token 遲到的 401 ──────────────────────────────────

#[tokio::test]
async fn 未登入時換到的新token驗證中收到舊token遲到的401仍恢復輪詢() {
    for via_pat_setting in [false, true] {
        let h = create(|h| {
            h.main.runs.lock().push(
                fake_data::run(9001, 42, "completed", Some("failure"), start() - mins(30)).updated(start() - mins(20)),
            )
        });
        h.drain().await;
        assert_eq!(h.last().auth, AuthStatus::Ok);

        // 複製失敗 log 的 E8 用 token A 送出，卡在路上。
        let jobs = h.github.hold_path(JOBS_PATH);
        h.github.override_times(JOBS_PATH, 1, |github, _| Ok(github.error(401, "Bad credentials", &[])));
        let copy = spawn_copy_failed_log(&h);
        wait_until_held(&jobs).await;

        // 這段期間 token A 被撤銷：輪詢收到 401，重新取得 token 拿回同一把，進入未登入（spec §13.2 第 2 點）。
        h.github.override_times(PROBE_A_PATH, 1, |github, _| Ok(github.error(401, "Bad credentials", &[])));
        h.tokens.returns(FAKE_TOKEN);
        h.engine().post(EngineCommand::RefreshAll);
        assert_eq!(h.step().await, 1);
        assert_eq!(h.last().auth, AuthStatus::Unauthorized);

        // 換到有效的新 token B（按「重新檢查」，或設定改成 B 的 PAT），用 E1 驗證；這個 E1 還在路上時，A 的 E8 才帶著 401 回來。
        let user = h.github.hold_path("/user");
        h.github.override_times("/user", 1, |_, _| Ok(user_reply(&fake_data::user())));
        if via_pat_setting {
            h.tokens.returns_from(&other_fake_token(), TokenSource::Pat);
            h.save_settings(|settings| settings.auth_mode = AuthMode::Pat);
        } else {
            h.tokens.returns(&other_fake_token());
            h.engine().post(EngineCommand::RecheckAuth);
        }

        let verify = spawn_step(&h);
        wait_until_held(&user).await;
        jobs.release();
        assert!(!finished(copy).await.success);
        user.release();
        finished(verify).await;
        let probes = h.github.count(PROBE_A_PATH);
        h.drain().await;

        // 那個 401 是舊 token A 收到的，沒有否定 B：E1 的 200 驗證了 B，恢復輪詢（spec §13.2 第 3 點「成功就恢復輪詢」）。
        assert_eq!(h.last().auth, AuthStatus::Ok);
        assert!(h.github.count(PROBE_A_PATH) > probes);
    }
}

// ── 第 6 輪：換帳號而且略過期間有 push ────────────────────────────

#[tokio::test]
async fn 換帳號讓略過的協作repo變成自己的repo且略過期間有push時換帳號之前完成的失敗只記suppressed() {
    let h = create(|h| h.change_settings(|settings| settings.include_collaborator_repos = true));
    let bob_repo = fake_data::repo(BOB_REPO_ID, BOB_REPO_NAME, Some(start() - days(2))).owner(BOB_ID, "User");
    let bob = h.github.add_collaborated_repo(bob_repo);
    h.drain().await;
    assert!(h.repo_row(BOB_REPO_ID).monitored);

    // 關掉「包含協作 repo」：bob/tool 變成略過（第 5 條）；略過期間有一次 push，那次 push 觸發的 run 失敗。
    h.save_settings(|settings| settings.include_collaborator_repos = false);
    h.drain().await;
    assert_eq!(h.repo_row(BOB_REPO_ID).reason, SkipReason::Collaborator);
    bob.set_pushed_at(start() + hours(1));
    bob.runs.lock().push(
        fake_data::run(9501, 3, "completed", Some("failure"), start() + hours(1))
            .updated(start() + hours(1) + mins(2))
            .in_repo(BOB_REPO_ID, BOB_REPO_NAME)
            .actor(BOB_ID, BOB_LOGIN),
    );
    h.advance(hours(3)).await;

    // 設定改成 bob 的 PAT：bob/tool 對新帳號是自己的 repo（清單 A），pushed_at 也和記憶體裡的不同。
    h.github.change_collaborated(|repos| repos.retain(|repo| !Arc::ptr_eq(repo, &bob)));
    h.github.change_owned(|repos| repos.push(Arc::clone(&bob)));
    h.github.set_user(fake_data::user_of(BOB_ID, BOB_LOGIN));
    h.tokens.returns_from(&other_fake_token(), TokenSource::Pat);
    let changed_at = h.clock.utc_now();
    h.save_settings(|settings| settings.auth_mode = AuthMode::Pat);
    h.drain().await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // 協作 repo 的略過不會因為 push 解除，轉成監看是因為換帳號（spec §9.3「改設定」）：界線是換帳號的時間，不是 pushed_at。
    assert_eq!(h.repo_row(BOB_REPO_ID).repo.category, RepoCategory::Own);
    assert!(h.repo_row(BOB_REPO_ID).monitored);
    assert!(h.toasts().is_empty());
    assert!(h.cache.contains(9501, 1, "failure").unwrap());
    assert_eq!(h.cache.get_repo_states().unwrap()[&BOB_REPO_ID].baseline_t0, Some(changed_at));
}

// ── 第 6 輪：重建資料庫時沒在監看的 repo 的界線 ────────────────────

#[tokio::test]
async fn 執行中重建資料庫前workflow都已停用的repo在啟動後啟用並失敗時重建後照常通知() {
    let running =
        fake_data::run(9301, 5, "in_progress", None, start() - mins(1)).updated(start()).actor(BOB_ID, BOB_LOGIN);
    let h = create(|h| h.main.runs.lock().push(running.clone()));
    let dormant = h.github.add_repo(fake_data::repo(DORMANT_REPO_ID, DORMANT_REPO_NAME, Some(start() - days(2))));
    *dormant.workflows.lock() = vec![
        fake_data::workflow_of(
            DORMANT_WORKFLOW_ID,
            fake_data::WORKFLOW_NAME,
            fake_data::WORKFLOW_PATH,
            DORMANT_REPO_NAME,
        )
        .with("state", "disabled_manually"),
    ];
    h.drain().await;
    assert_eq!(h.repo_row(DORMANT_REPO_ID).reason, SkipReason::AllWorkflowsDisabled);

    // 程式啟動之後在 GitHub 上啟用 workflow（不是 push，pushed_at 不變），手動觸發的 run 失敗。
    // 每小時一次的 workflow 清單重查還沒到，引擎還沒看到這筆失敗。
    h.advance(mins(10)).await;
    dormant.workflows.lock()[0].set("state", "active");
    dormant.runs.lock().push(
        fake_data::run(9601, 7, "completed", Some("failure"), start() + mins(18))
            .updated(start() + mins(20))
            .event("workflow_dispatch")
            .workflow_id(DORMANT_WORKFLOW_ID)
            .in_repo(DORMANT_REPO_ID, DORMANT_REPO_NAME),
    );
    h.advance_in_steps(mins(20), tuning::ACTIVE_REPO_INTERVAL).await;
    assert!(h.toasts().is_empty());

    // run_attempts 表損毀；sample-app 的 run 完成時寫入才讀到損毀，改名重建後重新抓取。
    h.corrupt_table("run_attempts");
    fake_data::complete(&running, "success", h.clock.utc_now());
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(backup_paths(&h).len(), 1);
    h.advance_in_steps(mins(10), tuning::ACTIVE_REPO_INTERVAL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // 第 8 條的略過不會因重建遺失（spec §14.3、§15 只有靜音與強制納入會遺失）：界線仍是程式啟動時間（spec §9.3 最後一點），
    // 程式啟動之後才完成的失敗照常通知一次（spec §9.1 N1）。
    assert!(h.repo_row(DORMANT_REPO_ID).monitored);
    assert_eq!(single(h.toasts()).title, "失敗：octo-org/dormant · CI #7");
    assert_eq!(h.cache.get_repo_states().unwrap()[&DORMANT_REPO_ID].baseline_t0, None);
}

#[tokio::test]
async fn 執行中重建資料庫前取消靜音而落在stale的repo重建後仍以取消靜音的時間為界線() {
    let running =
        fake_data::run(9301, 5, "in_progress", None, start() - mins(1)).updated(start()).actor(BOB_ID, BOB_LOGIN);
    let h = create(|h| {
        h.main.runs.lock().push(running.clone());
        h.arrange_stale_repo_with_recent_run();
        h.cache.set_override(STALE_REPO_ID, RepoOverride { muted: true, force_included: false }).unwrap();
    });
    h.drain().await;
    assert_eq!(h.repo_row(STALE_REPO_ID).reason, SkipReason::Muted);

    // 靜音期間排程 workflow 失敗。取消靜音後落在第 6 條，stale 首次檢查的 E3 遇到 5xx 而退避，重建時仍沒在監看。
    h.github.world(STALE_REPO_NAME).runs.lock().insert(
        0,
        fake_data::run(9202, 4, "completed", Some("failure"), start() + mins(3))
            .updated(start() + mins(5))
            .event("schedule")
            .in_repo(STALE_REPO_ID, STALE_REPO_NAME),
    );
    h.advance(mins(10)).await;
    h.github.override_times(STALE_WORKFLOWS_PATH, 1, |github, _| Ok(github.error(502, "Server Error", &[])));
    let unmuted_at = h.clock.utc_now();
    h.post_and_drain(EngineCommand::SetOverride { repo_id: STALE_REPO_ID, value: RepoOverride::NONE }).await;
    assert_eq!(h.repo_row(STALE_REPO_ID).reason, SkipReason::Stale);

    // run_attempts 表損毀；sample-app 的 run 完成時寫入才讀到損毀，改名重建後重新抓取。
    h.corrupt_table("run_attempts");
    fake_data::complete(&running, "success", h.clock.utc_now());
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(backup_paths(&h).len(), 1);
    h.advance_in_steps(mins(10), tuning::ACTIVE_REPO_INTERVAL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // 取消靜音的界線（操作的時間，spec §9.3）在重建後沿用，不改成重建的時間（會漏發取消靜音之後完成的）或程式啟動時間（會多發）：
    // 靜音期間完成的只記 suppressed。
    assert!(h.repo_row(STALE_REPO_ID).monitored);
    assert!(h.toasts().is_empty());
    assert!(h.cache.contains(9202, 1, "failure").unwrap());
    assert_eq!(h.cache.get_repo_states().unwrap()[&STALE_REPO_ID].baseline_t0, Some(unmuted_at));
}

// ── 第 7 輪：重建後新的資料庫仍損毀 ───────────────────────────────

#[tokio::test]
async fn 重建後新的資料庫仍損毀時改用退避而且指令照常套用() {
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &broken_storage(), "repos").await;

    // 退避期間步驟照常跑：使用者的指令下一步就套用，時間不前進就不再改名重建。
    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
    h.step().await;
    assert_eq!(h.last().refresh_mode, RefreshMode::Paused);
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF, FIRST_BACKUP_ONLY);
}

#[tokio::test]
async fn 重建後新的資料庫仍損毀而退避時等到重試的時間才再改名重建() {
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &broken_storage(), "repos").await;

    // 和改名重建失敗一樣從 `ENGINE_TICK` 起倍增（spec §15）：到了重試的時間只重建一次，新的資料庫仍損毀就再等兩倍。
    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 1, FIRST_BACKUP_ONLY);
    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 1, FIRST_BACKUP_ONLY);
    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 2, FIRST_BACKUP_ONLY);
}

#[tokio::test]
async fn 重建後新的資料庫仍損毀而退避之後儲存恢復就不再退避而且監看照常() {
    let storage_broken = broken_storage();
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &storage_broken, "repos").await;

    // 退避期間 GitHub 上多了一筆 run：退避開始時沿用的快照沒有它，看得到就代表快照又從 DB 組出。
    h.main.runs.lock().insert(
        0,
        fake_data::run(9002, 43, "completed", Some("success"), start() + mins(1)).updated(start() + mins(2)),
    );

    // 儲存層恢復：到了重試的時間改名重建，新的資料庫讀得到；之後不再退避，快照照常從 DB 組出，監看照常。
    storage_broken.store(false, Ordering::Relaxed);
    let before = h.github.api_requests().len();
    h.advance(tuning::ENGINE_TICK).await;
    h.advance_in_steps(tuning::QUIET_MAX, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 1, FIRST_BACKUP_ONLY);
    assert!(shows_run(&h, 9002));
    assert!(h.github.api_requests()[before..].iter().any(|path| path == PROBE_A_PATH));

    // 超過視窗沒有再改名重建：連續的次數與退避間隔都歸零，之後再遇到同樣的情況，第一次仍立即再重建一次，退避也從 `ENGINE_TICK` 重新起算。
    h.advance_in_steps(tuning::REBUILD_STREAK_WINDOW, RETRY_STEP).await;
    storage_broken.store(true, Ordering::Relaxed);
    let rebuilds = h.engine().database_rebuild_count();
    enter_rebuild_backoff(&h, &storage_broken, "repos").await;
    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_rebuilds(&h, rebuilds + REBUILDS_BEFORE_BACKOFF + 1, FIRST_BACKUP_ONLY);
}

#[tokio::test]
async fn 重建後新的資料庫仍損毀而退避之後儲存恢復但視窗內又讀到損毀就直接退避不再立即重建() {
    let storage_broken = broken_storage();
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &storage_broken, "repos").await;

    // 儲存層恢復：到了重試的時間改名重建，新的資料庫讀得到，清單重新抓回來。
    storage_broken.store(false, Ordering::Relaxed);
    advance_and_step(&h, tuning::ENGINE_TICK).await;
    let rebuilds = REBUILDS_BEFORE_BACKOFF + 1;
    assert_rebuilds(&h, rebuilds, FIRST_BACKUP_ONLY);
    assert!(shows_run(&h, 9001));

    // 還在視窗內又讀到損毀：這一次不重建，也不留下備份，快照沿用損毀前的最後一份；間隔接著倍增（上一次等 `ENGINE_TICK`，這次等兩倍）。
    h.corrupt_table("repos");
    advance_and_step(&h, tuning::QUIET_MAX).await;
    assert_rebuilds(&h, rebuilds, FIRST_BACKUP_ONLY);
    assert!(shows_run(&h, 9001));
    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_rebuilds(&h, rebuilds, FIRST_BACKUP_ONLY);
    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_rebuilds(&h, rebuilds + 1, FIRST_BACKUP_ONLY);
}

/// 改名失敗靠 Windows 的檔案共用規則（開著的檔案沒有允許刪除就不能改名），所以只在 Windows 上執行。
#[cfg(windows)]
#[tokio::test]
async fn 重建的退避結束超過視窗之後改名失敗時間隔從EngineTick重新起算() {
    let storage_broken = broken_storage();
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &storage_broken, "repos").await;

    // 再重試一次仍損毀，間隔累積到兩倍；下一次重試時儲存層恢復，之後超過視窗沒有再改名重建。
    advance_and_step(&h, tuning::ENGINE_TICK).await;
    storage_broken.store(false, Ordering::Relaxed);
    advance_and_step(&h, tuning::ENGINE_TICK * 2.0).await;
    h.advance_in_steps(tuning::REBUILD_STREAK_WINDOW, RETRY_STEP).await;
    let rebuilds = h.engine().database_rebuild_count();
    h.corrupt_table("repos");

    // 另一個程式開著 cache.db（沒有允許刪除，改名與丟棄都會失敗）：這是新的一段，失敗的退避不沿用上一段留下的間隔。
    {
        let _open = open_without_delete_sharing(&h.database_path());
        advance_and_step(&h, tuning::QUIET_MAX).await;
        assert_rebuilds(&h, rebuilds, FIRST_BACKUP_ONLY);
    }

    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_rebuilds(&h, rebuilds + 1, FIRST_BACKUP_ONLY);
}

/// 改名失敗靠 Windows 的檔案共用規則（開著的檔案沒有允許刪除就不能改名），所以只在 Windows 上執行。
#[cfg(windows)]
#[tokio::test]
async fn 改名重建一再失敗時間隔接著倍增() {
    let h = create_with_completed_run();
    h.drain().await;
    let backups = backup_count(&h);
    h.corrupt_table("repos");

    // 另一個程式開著 cache.db（沒有允許刪除）：第一次失敗之後等 `ENGINE_TICK`，到時間再失敗一次，接著等兩倍。
    {
        let _open = open_without_delete_sharing(&h.database_path());
        advance_and_step(&h, tuning::QUIET_MAX).await;
        assert_eq!(h.error_log_text().matches("重建快取資料庫").count(), 1);
        advance_and_step(&h, tuning::ENGINE_TICK).await;
        assert_eq!(h.error_log_text().matches("重建快取資料庫").count(), 2);
    }

    // 檔案放開之後：還沒到兩倍的時間不重試，到了才改名重建。
    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_eq!(backup_count(&h), backups);
    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_eq!(backup_count(&h), backups + 1);
}

/// 退避期間使用者看得到的狀態（docs/known-limitations.zh-TW.md 已知限制第 7 項）：這裡的損毀在每次重建後的 `reset_after_database_recovery` 裡就讀到。
#[tokio::test]
async fn 持續損毀的退避期間快照沿用狀態表不寫輪詢照常而且每次重試換一則新的橫幅() {
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &broken_storage(), "repos").await;

    // 沿用的是第一次重建後從空白的新資料庫組出的那一份，不是損毀前的 9001。
    let carried = h.last();
    assert!(carried.rows.is_empty());
    let carried_banner = carried.banner.clone().unwrap();
    assert_eq!(carried_banner.kind, BannerKind::DatabaseRecovered);

    h.main.runs.lock().insert(
        0,
        fake_data::run(9002, 43, "completed", Some("success"), start() + mins(1)).updated(start() + mins(2)),
    );
    let requests = h.github.api_requests().len();
    h.advance_in_steps(REBUILD_OBSERVATION, tuning::ENGINE_TICK).await;

    assert!(h.last().rows.is_empty());
    assert_eq!(h.last().last_updated_utc, carried.last_updated_utc);
    assert!(h.github.api_requests().len() > requests);
    assert_eq!(banner(&h).kind, BannerKind::DatabaseRecovered);
    assert_ne!(banner(&h).notice_id, carried_banner.notice_id);
    assert_eq!(status_read_kind(&h), StatusReadKind::NoRow);
}

/// 退避期間畫面停在沿用的快照（docs/known-limitations.zh-TW.md 已知限制第 7 項）：清單其實抓回來了，但沿用的快照裡 repo 清單還是空的。
/// 「抓完了沒有」要跟著快照，主畫面才不會當成抓回 0 筆，顯示「目前沒有 workflow 執行紀錄」（MainViewModel.IsLoading）。
#[tokio::test]
async fn 持續損毀的退避期間沿用的快照還沒有清單時不算清單已抓回來() {
    let h = create_with_completed_run();
    h.drain().await;
    let requests = h.github.count(LIST_A_PATH);
    enter_rebuild_backoff(&h, &broken_storage(), "repos").await;
    let published = h.snapshots().len();
    h.advance_in_steps(REBUILD_OBSERVATION, tuning::ENGINE_TICK).await;

    // 每次重建之後都重新抓了完整清單，只是沿用的快照看不到。
    assert!(h.github.count(LIST_A_PATH) > requests);
    for snapshot in &h.snapshots()[published..] {
        assert!(snapshot.repos.is_empty());
        assert!(!snapshot.repo_list_fetched);
    }
}

/// 暫停中開啟 repo 管理會抓回完整清單，但退避期間 repo 管理看的也是沿用的快照：
/// 不能當成抓回 0 筆，顯示「沒有看得到的 repo」（RepoManagerViewModel.SyncVisible）。
#[tokio::test]
async fn 持續損毀的退避期間暫停中開啟repo管理時沿用的空清單不算清單已抓回來() {
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &broken_storage(), "repos").await;
    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
    h.step().await;
    step_until_next_retry(&h).await;

    let requests = h.github.count(LIST_A_PATH);
    h.post_and_drain(EngineCommand::RepoManagerOpened).await;

    assert!(h.github.count(LIST_A_PATH) > requests);
    assert!(h.last().repos.is_empty());
    assert!(!h.last().repo_list_fetched);
}

/// 退避期間沿用的是損毀前有資料的快照時，重試重建把記憶體裡的清單歸零，畫面仍看這一份：清單與「抓完了」都留著。
#[tokio::test]
async fn 持續損毀的退避期間沿用損毀前有資料的快照時清單與抓完的標示都不變() {
    let storage_broken = broken_storage();
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &storage_broken, "repos").await;
    assert!(!h.last().repo_list_fetched);

    // 儲存層恢復：到了重試的時間改名重建，不再沿用，新組的快照有清單，也算抓完了。
    storage_broken.store(false, Ordering::Relaxed);
    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert!(shows_run(&h, 9001));
    assert!(h.last().repo_list_fetched);

    // 視窗內又壞掉：直接退避，快照沿用這一份；到了重試的時間（間隔接著倍增）重建一次，新的資料庫重讀時又損毀。
    storage_broken.store(true, Ordering::Relaxed);
    h.corrupt_table("repos");
    advance_and_step(&h, tuning::QUIET_MAX).await;
    let rebuilds = h.engine().database_rebuild_count();
    let published = h.snapshots().len();
    advance_and_step(&h, tuning::ENGINE_TICK * 2.0).await;

    assert_eq!(h.engine().database_rebuild_count(), rebuilds + 1);
    for snapshot in &h.snapshots()[published..] {
        assert!(snapshot.rows.iter().any(|row| row.run.id == 9001));
        assert!(snapshot.repos.iter().any(|row| row.repo.id == fake_data::REPO_ID));
        assert!(snapshot.repo_list_fetched);
    }
}

/// 看得到 0 個 repo 的帳號（docs/known-limitations.zh-TW.md 已知限制第 7 項）：沿用的快照是抓完之前組的，退避期間和其他帳號一樣是「正在載入」；
/// 儲存層恢復後新組的快照才算抓回 0 筆，顯示「沒有資料」。
#[tokio::test]
async fn 持續損毀的退避期間看得到0個repo的帳號要等儲存恢復才算抓回0筆() {
    let storage_broken = broken_storage();
    let h = create(|h| h.github.change_owned(Vec::clear));
    h.drain().await;
    assert!(h.last().repo_list_fetched);

    // 沒有 repo 要寫進 repos 表：改弄壞每個請求都會讀的 http_cache。
    enter_rebuild_backoff(&h, &storage_broken, "http_cache").await;
    h.advance_in_steps(REBUILD_OBSERVATION, tuning::ENGINE_TICK).await;
    assert!(h.last().repos.is_empty());
    assert!(!h.last().repo_list_fetched);

    storage_broken.store(false, Ordering::Relaxed);
    advance_and_step(&h, tuning::REPO_ERROR_BACKOFF_MAX).await;
    assert!(h.last().repos.is_empty());
    assert!(h.last().repo_list_fetched);
}

/// 次數在 `reset_after_database_recovery` 之前記好：它失敗（由步驟的 `attempt` 攔下）時，這一次重建也算連續，不會每一步都改名重建。
///
/// C# 版丟的是帶損毀錯誤碼的 `SqliteException`。這裡的注入點只能 panic，不算資料庫損毀，所以另外把新的 repos 表弄壞：
/// 接著的請求寫入它時讀到損毀，效果同樣是「重設失敗，而且新的資料庫仍損毀」。
#[tokio::test]
async fn 重建時Reset丟出損毀的例外也算進連續的次數() {
    let h = create_with_completed_run();
    h.drain().await;
    let weak = Arc::downgrade(&h);
    h.clock.before_utc_now(move || {
        if hooks::called_from("ResetAfterDatabaseRecovery") {
            if let Some(h) = weak.upgrade() {
                h.corrupt_table("repos");
            }
            panic!("測試注入的失敗");
        }
    });
    h.corrupt_table("repos");

    advance_and_step(&h, tuning::QUIET_MAX).await;

    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF, FIRST_BACKUP_ONLY);
}

// 損毀不一定在 `reset_after_database_recovery` 裡讀到：新的資料庫要到寫狀態表（`write_status`）或步驟主體（回應寫 repos、http_cache）才讀到時，一樣算連續。
#[tokio::test]
async fn 重建後要到Reset之外才讀到損毀時也改用退避而且指令照常套用() {
    for (inject_in, table) in
        [("WriteStatus", "status_snapshot"), (DURING_REQUEST, "http_cache"), (DURING_REQUEST, "repos")]
    {
        let h = create_with_completed_run();
        h.drain().await;
        corrupt_after_each_rebuild(&h, inject_in, table);
        h.corrupt_table("repos");

        // 時間不前進：只有門檻次數的重建，之後不再重建，不會每一步或每個請求都重建一次。
        advance_and_step(&h, tuning::QUIET_MAX).await;
        assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF, FIRST_BACKUP_ONLY);

        // 退避期間步驟照常跑：使用者的指令下一步就套用。
        h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
        h.step().await;
        assert_eq!(h.last().refresh_mode, RefreshMode::Paused);
        assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF, FIRST_BACKUP_ONLY);
    }
}

#[tokio::test]
async fn 重建後要到步驟主體才讀到損毀時推進十分鐘重建次數有上限而且不多送請求() {
    for (inject_in, table) in [(DURING_REQUEST, "http_cache"), (DURING_REQUEST, "repos")] {
        let normal = requests_without_corruption(REBUILD_OBSERVATION).await;
        let (rebuilds, requests) = observe_corruption_after_each_rebuild(inject_in, table, REBUILD_OBSERVATION).await;

        assert!(
            (REBUILDS_BEFORE_BACKOFF + 1..=REBUILDS_BEFORE_BACKOFF + backoff_retries_within(REBUILD_OBSERVATION))
                .contains(&rebuilds)
        );
        assert!((1..=normal.periodic).contains(&requests));
    }
}

/// 步驟主體讀寫都正常、只有狀態表壞掉時，退避期間輪詢照常，每次重建又像冷啟動一樣重抓（spec §14.3「快取丟了只會重抓」，新的資料庫沒有 ETag），
/// 所以請求比沒有損毀時多；多出來的不超過每次重建一次冷啟動，上限跟著重建次數走。
#[tokio::test]
async fn 重建後要到寫狀態表才讀到損毀時推進十分鐘重建次數有上限而且每次重建最多多送一次冷啟動的請求() {
    let normal = requests_without_corruption(REBUILD_OBSERVATION).await;
    let (rebuilds, requests) =
        observe_corruption_after_each_rebuild("WriteStatus", "status_snapshot", REBUILD_OBSERVATION).await;

    assert!(
        (REBUILDS_BEFORE_BACKOFF + 1..=REBUILDS_BEFORE_BACKOFF + backoff_retries_within(REBUILD_OBSERVATION))
            .contains(&rebuilds)
    );
    assert!((1..=normal.periodic + rebuilds as usize * normal.cold_start).contains(&requests));
}

/// 真的背景迴圈（時間不前進）：回報損毀時會喚醒迴圈，如果不改用退避，就會一直改名重建，空轉到時間前進為止。
/// 達到門檻的那一步送一個請求、下一步再送一個：第二個請求進來時，沒有改用退避的話已經又重建過，所以重建次數不靠等多久；沒有重建到門檻、或沒有第二個請求時測試失敗。
#[tokio::test]
async fn 重建後要到寫狀態表才讀到損毀時背景迴圈不空轉也不再改名重建() {
    let h = create_with_completed_run();
    h.drain().await;
    corrupt_after_each_rebuild(&h, "WriteStatus", "status_snapshot");
    h.corrupt_table("repos");
    h.clock.advance(tuning::QUIET_MAX);
    let requests_at_threshold = Arc::new(AtomicUsize::new(0));
    let (weak, seen) = (Arc::downgrade(&h), Arc::clone(&requests_at_threshold));
    h.github.on_request(move |_| {
        if weak.upgrade().is_some_and(|h| h.engine().database_rebuild_count() >= REBUILDS_BEFORE_BACKOFF) {
            seen.fetch_add(1, Ordering::Relaxed);
        }
    });

    h.engine().start(&Cancel::none()).await.unwrap();
    settle().await;
    assert!(requests_at_threshold.load(Ordering::Relaxed) >= REQUESTS_THROUGH_NEXT_STEP);
    let snapshots = h.snapshots().len();
    settle().await;

    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF, FIRST_BACKUP_ONLY);
    assert!(
        h.snapshots().len() - snapshots <= MAX_IDLE_SNAPSHOTS,
        "背景迴圈空轉：發布了 {} 份快照",
        h.snapshots().len() - snapshots
    );
    h.engine().dispose().await;
}

/// 「證明新的資料庫正常才歸零」的做法在這裡會一直歸零：沒有重建、結尾也沒有損毀的步驟不代表新的資料庫正常，
/// 額度用滿時那一步只是什麼都沒有碰到（送出請求的步驟也可能碰巧只寫到沒壞的表）。
#[tokio::test]
async fn 重建後隔著沒送請求的乾淨步驟才又讀到損毀時仍算連續() {
    let h = create_with_completed_run();
    h.drain().await;
    let mut elapsed = TimeSpan::ZERO;

    for _round in 0..CLEAN_STEP_ROUNDS {
        // 額度用滿：這一步不送請求、資料庫也還沒壞，是乾淨的一步。
        h.fill_request_window().await;
        assert_eq!(h.step().await, 0);

        // 額度恢復之後，下一次寫入 repos 表才讀到損毀。
        h.corrupt_table("repos");
        h.advance(tuning::REQUEST_WINDOW).await;
        elapsed += tuning::REQUEST_WINDOW;
    }

    assert!(
        (REBUILDS_BEFORE_BACKOFF + 1..=REBUILDS_BEFORE_BACKOFF + backoff_retries_within(elapsed))
            .contains(&h.engine().database_rebuild_count())
    );
    assert_eq!(backup_count(&h), FIRST_BACKUP_ONLY);
}

/// 退避到上限之後的重試仍算連續（`REBUILD_STREAK_WINDOW` 比上限長），不會把間隔歸零。
#[tokio::test]
async fn 持續損毀時重試間隔從EngineTick起倍增到上限而且到上限之後不歸零() {
    for (inject_in, table) in [
        ("ResetAfterDatabaseRecovery", REBUILT_CORRUPT_TABLE),
        ("WriteStatus", "status_snapshot"),
        (DURING_REQUEST, "http_cache"),
        (DURING_REQUEST, "repos"),
    ] {
        let h = create_with_completed_run();
        h.drain().await;
        corrupt_after_each_rebuild(&h, inject_in, table);
        h.corrupt_table("repos");
        advance_and_step(&h, tuning::QUIET_MAX).await;
        let mut rebuilds = REBUILDS_BEFORE_BACKOFF;
        assert_rebuilds(&h, rebuilds, FIRST_BACKUP_ONLY);

        let mut retries_at_max = 0;
        let mut delay = TimeSpan::ZERO;
        while retries_at_max < RETRIES_OBSERVED_AT_BACKOFF_MAX {
            delay = next_backoff(delay);
            retries_at_max += i32::from(delay == tuning::REPO_ERROR_BACKOFF_MAX);

            // 重試的前一刻還不重建，到了重試的時間只重建一次。
            advance_and_step(&h, delay - tuning::ENGINE_TICK).await;
            assert_rebuilds(&h, rebuilds, FIRST_BACKUP_ONLY);
            advance_and_step(&h, tuning::ENGINE_TICK).await;
            rebuilds += 1;
            assert_rebuilds(&h, rebuilds, FIRST_BACKUP_ONLY);
        }
    }
}

/// 改名失敗靠 Windows 的檔案共用規則（開著的檔案沒有允許刪除就不能改名），所以只在 Windows 上執行。
#[cfg(windows)]
#[tokio::test]
async fn 持續損毀時到上限之後重試改名失敗一次也不把次數與間隔歸零() {
    assert_retries_failing_keep_streak(1).await;
}

/// 改名失敗靠 Windows 的檔案共用規則，所以只在 Windows 上執行。兩次失敗讓成功的重建相隔 3 × 上限，把視窗拉長也擋不住。
#[cfg(windows)]
#[tokio::test]
async fn 持續損毀時到上限之後重試連續改名失敗兩次也不把次數與間隔歸零() {
    assert_retries_failing_keep_streak(2).await;
}

#[cfg(windows)]
async fn assert_retries_failing_keep_streak(failed_retries: i32) {
    let h = create_with_completed_run();
    h.drain().await;
    corrupt_after_each_rebuild(&h, "WriteStatus", "status_snapshot");
    h.corrupt_table("repos");
    advance_and_step(&h, tuning::QUIET_MAX).await;

    // 退避到上限。
    let mut delay = TimeSpan::ZERO;
    while delay != tuning::REPO_ERROR_BACKOFF_MAX {
        delay = next_backoff(delay);
        advance_and_step(&h, delay).await;
    }

    let rebuilds = h.engine().database_rebuild_count();
    {
        let _open = open_without_delete_sharing(&h.database_path());
        for _retry in 0..failed_retries {
            advance_and_step(&h, tuning::REPO_ERROR_BACKOFF_MAX).await;
            assert_rebuilds(&h, rebuilds, FIRST_BACKUP_ONLY);
        }
    }

    // 放開之後下一次重試只重建一次，而且仍是上限的間隔：不會立即再重建，也不會從 `ENGINE_TICK` 重新倍增。
    advance_and_step(&h, tuning::REPO_ERROR_BACKOFF_MAX).await;
    assert_rebuilds(&h, rebuilds + 1, FIRST_BACKUP_ONLY);
    advance_and_step(&h, tuning::REPO_ERROR_BACKOFF_MAX - tuning::ENGINE_TICK).await;
    assert_rebuilds(&h, rebuilds + 1, FIRST_BACKUP_ONLY);
    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_rebuilds(&h, rebuilds + 2, FIRST_BACKUP_ONLY);
}

// ── 第 7 輪：持續損毀時的備份上限（spec §14.3、§15；docs/known-limitations.zh-TW.md 已知限制第 7 項）──

#[tokio::test]
async fn 持續損毀推進兩小時只留第一份備份而且重試照常() {
    for (inject_in, table) in [
        ("ResetAfterDatabaseRecovery", REBUILT_CORRUPT_TABLE),
        ("WriteStatus", "status_snapshot"),
        (DURING_REQUEST, "http_cache"),
        (DURING_REQUEST, "repos"),
    ] {
        let h = enter_persistent_corruption(inject_in, table).await;

        h.advance_in_steps(PERSISTENT_OBSERVATION, RETRY_STEP).await;

        // 間隔到上限之後也是每 10 分鐘重試一次，重試不留檔。
        assert_eq!(backup_count(&h), FIRST_BACKUP_ONLY);
        assert!(
            h.engine().database_rebuild_count()
                >= REBUILDS_BEFORE_BACKOFF + (PERSISTENT_OBSERVATION / tuning::REPO_ERROR_BACKOFF_MAX) as i64,
            "兩小時只重建了 {} 次",
            h.engine().database_rebuild_count()
        );
    }
}

#[tokio::test]
async fn 持續損毀時暫停也不多留備份而且暫停中按F5也不多留() {
    for (inject_in, table) in [
        ("ResetAfterDatabaseRecovery", REBUILT_CORRUPT_TABLE),
        ("WriteStatus", "status_snapshot"),
        (DURING_REQUEST, "http_cache"),
        (DURING_REQUEST, "repos"),
    ] {
        let h = enter_persistent_corruption(inject_in, table).await;
        h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
        h.step().await;
        assert_eq!(h.last().refresh_mode, RefreshMode::Paused);

        h.advance_in_steps(PERSISTENT_OBSERVATION, RETRY_STEP).await;
        assert_eq!(backup_count(&h), FIRST_BACKUP_ONLY);

        // 暫停中不送請求：`DURING_REQUEST` 的兩組要有請求才注入，第一次重試之後資料庫就是好的，這裡只驗到那一次重試與下面的 F5；另外兩組才驗到持續重試。
        if inject_in != DURING_REQUEST {
            assert!(
                h.engine().database_rebuild_count() >= (PERSISTENT_OBSERVATION / tuning::REPO_ERROR_BACKOFF_MAX) as i64,
                "暫停兩小時只重建了 {} 次",
                h.engine().database_rebuild_count()
            );
        }

        // 每次間隔超過視窗：連續次數重新起算，第一次又立即重建；這些重建一樣不留檔。
        let rebuilds = h.engine().database_rebuild_count();
        for _press in 0..REFRESH_PRESSES {
            h.clock.advance(tuning::REBUILD_STREAK_WINDOW + tuning::ENGINE_TICK);
            h.post_and_drain(EngineCommand::RefreshAll).await;
            assert_eq!(backup_count(&h), FIRST_BACKUP_ONLY);
        }

        assert!(h.engine().database_rebuild_count() > rebuilds);
    }
}

/// 暫停不加專用分支：重試照常，所以儲存層恢復後不必解除暫停或重開 App；暫停期間不輪詢，清單要按 F5 才重新抓。
#[tokio::test]
async fn 暫停中儲存恢復後最晚一個上限的間隔就恢復不必解除暫停而且按F5抓得回清單() {
    let storage_broken = broken_storage();
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &storage_broken, "repos").await;
    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
    h.step().await;

    // 退避到上限之後對齊到剛重試完：接下來要等滿一個上限的間隔，是最久的情況。
    h.advance_in_steps(PERSISTENT_OBSERVATION, RETRY_STEP).await;
    step_until_next_retry(&h).await;
    let rebuilds = h.engine().database_rebuild_count();

    storage_broken.store(false, Ordering::Relaxed);
    advance_and_step(&h, tuning::REPO_ERROR_BACKOFF_MAX).await;

    // 不再沿用舊的快照：狀態表又寫得進去（退避期間不寫），這一次重建之後也不會再重建。
    // 暫停不排完整重抓，新的資料庫是空的：清單區是「正在載入」（docs/known-limitations.zh-TW.md 已知限制第 7 項），要等 F5。
    assert_rebuilds(&h, rebuilds + 1, FIRST_BACKUP_ONLY);
    assert_eq!(h.last().refresh_mode, RefreshMode::Paused);
    assert_eq!(status_read_kind(&h), StatusReadKind::Ok);
    assert!(h.last().repos.is_empty());
    assert!(!h.last().repo_list_fetched);

    // F5 用完整重抓代替探測（spec §6.6）：看到的 repo 接著查 workflow 清單與 runs，清單回來。
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_rebuilds(&h, rebuilds + 1, FIRST_BACKUP_ONLY);
    assert_eq!(h.last().refresh_mode, RefreshMode::Paused);
    assert!(shows_run(&h, 9001));
}

/// docs/known-limitations.zh-TW.md 已知限制第 7 項：暫停中要等重試重建之後才按。更早按的，重建會清掉排程與回應，暫停中不會重排，所以不會自己回來，要再按一次。
/// 退避期間畫面沿用快照，按了也看不出效果。
#[tokio::test]
async fn 暫停中儲存恢復後重試之前重新抓的結果被重建清掉要再做一次() {
    for open_repo_manager in [false, true] {
        let storage_broken = broken_storage();
        let h = create_with_completed_run();
        h.drain().await;
        enter_rebuild_backoff(&h, &storage_broken, "repos").await;
        h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
        h.step().await;
        h.advance_in_steps(PERSISTENT_OBSERVATION, RETRY_STEP).await;
        step_until_next_retry(&h).await;
        let rebuilds = h.engine().database_rebuild_count();
        let fetch = if open_repo_manager { EngineCommand::RepoManagerOpened } else { EngineCommand::RefreshAll };

        storage_broken.store(false, Ordering::Relaxed);
        h.post_and_drain(fetch.clone()).await;
        assert!(h.last().repos.is_empty());

        advance_and_step(&h, tuning::REPO_ERROR_BACKOFF_MAX).await;
        assert_rebuilds(&h, rebuilds + 1, FIRST_BACKUP_ONLY);
        assert!(h.last().repos.is_empty());
        assert!(!h.last().repo_list_fetched);

        let requests = h.github.api_requests().len();
        h.advance_in_steps(RETRY_STEP, tuning::ENGINE_TICK).await;
        assert_eq!(h.github.api_requests().len(), requests);
        assert!(h.last().repos.is_empty());

        h.post_and_drain(fetch.clone()).await;
        assert_rebuilds(&h, rebuilds + 1, FIRST_BACKUP_ONLY);
        assert!(shows_run(&h, 9001));
    }
}

/// docs/known-limitations.zh-TW.md 已知限制第 7 項：解除暫停不必等，恢復後下一次重試重建完自動重抓完整清單。
#[tokio::test]
async fn 暫停中儲存還壞時解除暫停恢復後下一次重試自動抓回完整清單() {
    let storage_broken = broken_storage();
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &storage_broken, "repos").await;
    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
    h.step().await;
    h.advance_in_steps(PERSISTENT_OBSERVATION, RETRY_STEP).await;

    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Auto));
    h.step().await;
    step_until_next_retry(&h).await;
    let rebuilds = h.engine().database_rebuild_count();

    storage_broken.store(false, Ordering::Relaxed);
    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX + tuning::QUIET_MAX, tuning::ACTIVE_REPO_INTERVAL).await;

    assert_rebuilds(&h, rebuilds + 1, FIRST_BACKUP_ONLY);
    assert!(h.last().repo_list_fetched);
    assert!(shows_run(&h, 9001));
}

/// docs/known-limitations.zh-TW.md 已知限制第 7 項：暫停中重建完才解除暫停時沒有下一次重建，清單靠解除暫停時補排。
#[tokio::test]
async fn 暫停中重建完才解除暫停也抓回完整清單() {
    let storage_broken = broken_storage();
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &storage_broken, "repos").await;
    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
    h.step().await;
    h.advance_in_steps(PERSISTENT_OBSERVATION, RETRY_STEP).await;
    step_until_next_retry(&h).await;
    let rebuilds = h.engine().database_rebuild_count();

    storage_broken.store(false, Ordering::Relaxed);
    advance_and_step(&h, tuning::REPO_ERROR_BACKOFF_MAX).await;
    assert_rebuilds(&h, rebuilds + 1, FIRST_BACKUP_ONLY);
    assert!(!h.last().repo_list_fetched);

    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;

    assert_rebuilds(&h, rebuilds + 1, FIRST_BACKUP_ONLY);
    assert!(h.last().repo_list_fetched);
    assert!(shows_run(&h, 9001));
}

/// 暫停中重建之後新的資料庫是空的：F5 只抓探測的第 1 頁（最近 push 的 100 個）的話，最舊的 repo 不在清單裡，
/// 它的失敗算不進總狀態，全部成功就回 Success（spec §6.6）。
#[tokio::test]
async fn 暫停中重建後按F5抓回完整清單最舊的repo失敗時總狀態不是成功() {
    let h = rebuild_while_paused(false).await;
    add_repos_beyond_first_page(&h);
    let before = h.snapshots().len();

    h.engine().post(EngineCommand::RefreshAll);
    drain_across_request_limit(&h).await;

    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert_eq!(h.last().summary.failing_count, 1);
    assert_eq!(h.last().repos.len(), REPOS_BEYOND_ONE_PAGE);
    assert!(h.last().repo_list_fetched);

    // 清單抓完之後各 repo 還要查過一次：這段期間最舊的還沒查到，一樣不能先變綠燈。
    assert!(!went_green(&h, before));
}

/// repo 查到一半回 5xx：暫停中不重試，這個 repo 的狀態不知道，總狀態不是 Success；再按一次 F5 補查。
#[tokio::test]
async fn 暫停中重建後有repo查不到時總狀態不是成功再按一次補查() {
    let h = rebuild_while_paused(false).await;
    h.github.override_times(RUNS_PATH, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    let other_repo_runs = format!("/repos/{OTHER_REPO_NAME}/actions/runs?per_page=30");
    let other = h.github.add_repo(fake_data::repo(OTHER_REPO_ID, OTHER_REPO_NAME, Some(start() - days(3))));
    other.runs.lock().push(
        fake_data::run(9002, 1, "completed", Some("success"), start() - days(1))
            .in_repo(OTHER_REPO_ID, OTHER_REPO_NAME),
    );

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.count(&other_repo_runs), 1);
    assert!(h.last().repo_list_fetched);
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// repo 回權限錯誤是等重試（spec §6.1），有問題標示：不讓總狀態一直是無資料。
#[tokio::test]
async fn 暫停中重建後等權限重試的repo不擋其他repo的成功() {
    for path in [RUNS_PATH, WORKFLOWS_PATH] {
        let h = rebuild_while_paused(false).await;
        h.github.override_path(path, |github, _| {
            Ok(github.error(
                403,
                "Resource not accessible by integration",
                &[("X-Accepted-GitHub-Permissions", "actions=read")],
            ))
        });
        let other = h.github.add_repo(fake_data::repo(OTHER_REPO_ID, OTHER_REPO_NAME, Some(start() - days(3))));
        other.runs.lock().push(
            fake_data::run(9002, 1, "completed", Some("success"), start() - days(1))
                .in_repo(OTHER_REPO_ID, OTHER_REPO_NAME),
        );

        h.post_and_drain(EngineCommand::RefreshAll).await;

        assert!(h.repo_row(fake_data::REPO_ID).problem_note.unwrap_or_default().contains("權限不足"));
        assert_eq!(h.last().summary.state, OverallState::Success);
    }
}

/// 額度（spec §6.6）：這次執行第一次按 F5 用完整重抓代替探測，多的只有第 2 頁以後的分頁；抓完之後 F5 回到只送探測。
#[tokio::test]
async fn 暫停中重建後第一次F5用完整重抓代替探測抓完之後回到只送探測() {
    let h = rebuild_while_paused(false).await;
    add_repos_beyond_first_page(&h);
    let (list, probes) = (h.github.count(LIST_A_PATH), h.github.count(PROBE_A_PATH));

    h.engine().post(EngineCommand::RefreshAll);
    drain_across_request_limit(&h).await;

    assert_eq!(h.github.count(LIST_A_PATH), list + 1);
    assert_eq!(h.github.count(LIST_A_SECOND_PAGE), 1);
    assert_eq!(h.github.count(PROBE_A_PATH), probes);

    h.engine().post(EngineCommand::RefreshAll);
    drain_across_request_limit(&h).await;

    assert_eq!(h.github.count(LIST_A_PATH), list + 1);
    assert_eq!(h.github.count(LIST_A_SECOND_PAGE), 1);
    assert_eq!(h.github.count(PROBE_A_PATH), probes + 1);
}

/// 額度：repo 不超過一頁時，完整清單就是 1 個請求，和原本的 1 個探測一樣多。
#[tokio::test]
async fn 暫停中重建後repo不超過一頁時F5的清單請求和只送探測一樣多() {
    let h = rebuild_while_paused(false).await;
    let (list, probes) = (h.github.count(LIST_A_PATH), h.github.count(PROBE_A_PATH));

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.count(LIST_A_PATH), list + 1);
    assert_eq!(h.github.count(PROBE_A_PATH), probes);
    assert!(h.last().repo_list_fetched);
    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// 分頁中途失敗：已抓到的分頁照常寫入（spec §5.4），但這份清單已知不完整，全部成功也不是 Success；暫停中不自動重試，再按一次 F5 才補齊。
#[tokio::test]
async fn 暫停中F5抓清單第2頁失敗時總狀態不是成功再按一次抓回完整清單() {
    let h = rebuild_while_paused(false).await;
    add_repos_beyond_first_page(&h);
    h.github.override_times(LIST_A_SECOND_PAGE, 1, |github, _| Ok(github.error(500, "Server Error", &[])));

    h.engine().post(EngineCommand::RefreshAll);
    drain_across_request_limit(&h).await;

    assert_eq!(h.last().repos.len(), tuning::LIST_PAGE_SIZE as usize);
    assert!(!h.last().repo_list_fetched);
    assert_eq!(h.last().summary.state, OverallState::NoData);
    assert_eq!(status_overall(&h), "no_data");
    assert!(shows_run(&h, 9001));

    let requests = h.github.api_requests().len();
    h.advance_in_steps(RETRY_STEP, REQUEST_WINDOW).await;
    assert_eq!(h.github.api_requests().len(), requests);

    h.engine().post(EngineCommand::RefreshAll);
    drain_across_request_limit(&h).await;

    assert!(h.last().repo_list_fetched);
    assert_eq!(h.last().repos.len(), REPOS_BEYOND_ONE_PAGE);
    assert_eq!(h.last().summary.state, OverallState::Failure);
}

/// `ensure_periodic_targets` 從上一次送出起算一小時：那一輪沒抓完時不能等，解除暫停就要補做。
#[tokio::test]
async fn 暫停中F5抓清單失敗後解除暫停立即補做完整重抓() {
    let h = rebuild_while_paused(false).await;
    add_repos_beyond_first_page(&h);
    h.github.override_times(LIST_A_SECOND_PAGE, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    h.engine().post(EngineCommand::RefreshAll);
    drain_across_request_limit(&h).await;
    assert!(!h.last().repo_list_fetched);

    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Auto));
    h.advance_in_steps(RETRY_STEP, REQUEST_WINDOW).await;

    assert!(h.last().repo_list_fetched);
    assert_eq!(h.last().repos.len(), REPOS_BEYOND_ONE_PAGE);
}

/// 持續損毀、但按的時候不在等重試（間隔超過 `REBUILD_STREAK_WINDOW`）：這一下會送完整清單，失敗不重試，
/// 所以每按一次最多一輪（這個世界是 2 頁），也不多留備份。
#[tokio::test]
async fn 持續損毀時暫停中隔一段時間按F5每次最多送一輪完整清單() {
    for (inject_in, table) in
        [("WriteStatus", "status_snapshot"), (DURING_REQUEST, "http_cache"), (DURING_REQUEST, "repos")]
    {
        let h = enter_persistent_corruption(inject_in, table).await;
        h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
        h.step().await;
        add_repos_beyond_first_page(&h);
        let list_requests = || h.github.count(LIST_A_PATH) + h.github.count(LIST_A_SECOND_PAGE);

        for _press in 0..REFRESH_PRESSES {
            h.clock.advance(tuning::REBUILD_STREAK_WINDOW + tuning::ENGINE_TICK);
            let before = list_requests();
            h.post_and_drain(EngineCommand::RefreshAll).await;

            assert!(list_requests() - before <= LIST_PAGES_BEYOND_ONE_PAGE);
            assert_eq!(backup_count(&h), FIRST_BACKUP_ONLY);
        }
    }
}

/// 補做不能蓋掉錯誤的等待：清單正在 5xx 退避（spec §6.4）或等權限重試（spec §6.1）時，暫停再恢復不提前重送。
#[tokio::test]
async fn 啟動時清單回錯誤後暫停再恢復不提前重送() {
    for status in [500, 403] {
        let h = create(|h| {
            h.github.override_times(LIST_A_PATH, 1, move |github, _| Ok(github.error(status, FORBIDDEN_BY_POLICY, &[])))
        });
        h.drain().await;
        assert!(!h.last().repo_list_fetched);
        let list = h.github.count(LIST_A_PATH);

        h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
        h.step().await;
        h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;
        assert_eq!(h.github.count(LIST_A_PATH), list);

        h.advance_in_steps(tuning::REPO_LIST_REFRESH + RETRY_STEP, RETRY_STEP).await;
        assert!(h.github.count(LIST_A_PATH) > list);
        assert!(h.last().repo_list_fetched);
    }
}

/// 已知的限制（docs/known-limitations.zh-TW.md 已知限制第 7 項）：是不是已知不完整只記在記憶體，部分清單寫進資料庫之後重新啟動，就和上一次的完整清單分不出來，
/// 全部成功時總狀態是 Success；第一次 F5 一樣會補做，補齊之後就對了。
#[tokio::test]
async fn 暫停中F5抓清單失敗後重新啟動總狀態沿用部分清單第一次F5補齊() {
    let h = rebuild_while_paused(false).await;
    add_repos_beyond_first_page(&h);
    h.github.override_times(LIST_A_SECOND_PAGE, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    h.engine().post(EngineCommand::RefreshAll);
    drain_across_request_limit(&h).await;
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused);
    h.restart().await;
    h.drain().await;
    assert_eq!(h.last().repos.len(), tuning::LIST_PAGE_SIZE as usize);
    assert_eq!(h.last().summary.state, OverallState::Success);

    h.engine().post(EngineCommand::RefreshAll);
    drain_across_request_limit(&h).await;

    assert!(h.last().repo_list_fetched);
    assert_eq!(h.last().repos.len(), REPOS_BEYOND_ONE_PAGE);
    assert_eq!(h.last().summary.state, OverallState::Failure);
}

/// 清單回權限錯誤或 404：重試間隔內再按 F5 不重送（spec §6.1），這時改送探測；探測的第 1 頁一樣是已知不完整的清單，全部成功也不是 Success。
/// 成功之後不再算在等重試：開啟 repo 管理頁立即抓清單 B。
#[tokio::test]
async fn 暫停中清單回錯誤時重試間隔內按F5不重送探測看到的部分清單也不是成功() {
    for status in [403, 404] {
        let h = rebuild_while_paused(false).await;
        add_repos_beyond_first_page(&h);
        h.github.override_times(LIST_A_PATH, 1, move |github, _| Ok(github.error(status, FORBIDDEN_BY_POLICY, &[])));
        let list = h.github.count(LIST_A_PATH);

        h.post_and_drain(EngineCommand::RefreshAll).await;
        assert_eq!(h.github.count(LIST_A_PATH), list + 1);
        assert!(h.last().repos.is_empty());

        h.engine().post(EngineCommand::RefreshAll);
        drain_across_request_limit(&h).await;
        assert_eq!(h.github.count(LIST_A_PATH), list + 1);
        assert_eq!(h.last().repos.len(), tuning::LIST_PAGE_SIZE as usize);
        assert_eq!(h.last().summary.state, OverallState::NoData);

        h.clock.advance(if status == 404 {
            tuning::NOT_FOUND_RETRY_INTERVAL
        } else {
            tuning::PERMISSION_RETRY_INTERVAL
        });
        h.engine().post(EngineCommand::RefreshAll);
        drain_across_request_limit(&h).await;
        assert_eq!(h.github.count(LIST_A_PATH), list + 2);
        assert!(h.last().repo_list_fetched);
        assert_eq!(h.last().summary.state, OverallState::Failure);

        h.engine().post(EngineCommand::RepoManagerOpened);
        drain_across_request_limit(&h).await;
        assert_eq!(h.github.count(LIST_B_PATH), 1);
    }
}

/// 開啟 repo 管理頁也照同一個等待（spec §6.1）：清單在等權限重試時，重試間隔內不提前重送。
#[tokio::test]
async fn 暫停中清單等權限重試時開啟repo管理也不提前重送() {
    let h = rebuild_while_paused(false).await;
    h.github.override_times(LIST_A_PATH, 1, |github, _| Ok(github.error(403, FORBIDDEN_BY_POLICY, &[])));
    h.post_and_drain(EngineCommand::RefreshAll).await;
    let list = h.github.count(LIST_A_PATH);

    h.post_and_drain(EngineCommand::RepoManagerOpened).await;
    assert_eq!(h.github.count(LIST_A_PATH), list);

    h.clock.advance(tuning::PERMISSION_RETRY_INTERVAL);
    h.post_and_drain(EngineCommand::RepoManagerOpened).await;
    assert_eq!(h.github.count(LIST_A_PATH), list + 1);
    assert!(h.last().repo_list_fetched);
}

/// 命令列 `--refresh`（第二階段 spec §10.5）：完整清單是這一批的目標，抓完最後一頁才算刷新完成，不是第 1 頁回來就算。
#[tokio::test]
async fn 暫停中命令列刷新要等完整清單的最後一頁才算完成() {
    let h = rebuild_while_paused(false).await;
    add_repos_beyond_first_page(&h);
    let started = h.cache.get_status_snapshot().unwrap().unwrap().refresh_started_seq;

    h.engine().post(EngineCommand::CliRefresh);
    h.step_until(|h| h.github.count(LIST_A_PATH) == 2).await;
    assert_eq!(h.cache.get_status_snapshot().unwrap().unwrap().refresh_done_seq, started);

    h.step_until(|h| h.github.count(LIST_A_SECOND_PAGE) == 1).await;
    let row = h.cache.get_status_snapshot().unwrap().unwrap();
    assert_eq!((row.refresh_started_seq, row.refresh_done_seq, row.refresh_partial), (started + 1, started + 1, false));
    assert!(h.last().repo_list_fetched);
    assert_eq!(h.last().repos.len(), REPOS_BEYOND_ONE_PAGE);
}

/// 以暫停模式啟動時啟動的完整重抓沒有排：資料庫是空的就和重建後一樣，第一次 F5 補做。
#[tokio::test]
async fn 以暫停模式啟動資料庫是空的時按F5也抓回完整清單() {
    let h = create(|h| {
        h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused);
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        add_repos_beyond_first_page(h);
    });
    h.drain().await;
    assert_eq!(h.github.count(LIST_A_PATH), 0);

    h.engine().post(EngineCommand::RefreshAll);
    drain_across_request_limit(&h).await;

    assert!(h.last().repo_list_fetched);
    assert_eq!(h.last().repos.len(), REPOS_BEYOND_ONE_PAGE);
    assert_eq!(h.last().summary.state, OverallState::Failure);
}

/// 資料庫裡有上一次的清單：不算已知不完整，暫停中重新啟動的總狀態照舊（spec §6.2）；第一次 F5 補做啟動時沒排的那一輪，帶 ETag。
#[tokio::test]
async fn 以暫停模式啟動資料庫有清單時總狀態照舊第一次F5補做完整重抓() {
    let h = create_with_completed_run();
    h.drain().await;
    assert_eq!(h.last().summary.state, OverallState::Success);
    let (list, responses) = (h.github.count(LIST_A_PATH), h.github.responses().len());

    h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused);
    h.restart().await;
    h.drain().await;
    assert!(!h.last().repo_list_fetched);
    assert_eq!(h.last().summary.state, OverallState::Success);
    assert_eq!(h.github.count(LIST_A_PATH), list);

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.count(LIST_A_PATH), list + 1);
    assert!(h.github.responses()[responses..].iter().any(|(path, status)| path == LIST_A_PATH && *status == 304));
    assert!(h.last().repo_list_fetched);
    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// 只有暫停模式沒有週期性的完整重抓：其他模式的 F5 照舊依週期（spec §5.3、§6.6）。
#[tokio::test]
async fn 自動更新時F5不補做完整重抓() {
    let h = create_with_completed_run();
    h.drain().await;
    let (list, probes) = (h.github.count(LIST_A_PATH), h.github.count(PROBE_A_PATH));

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.count(LIST_A_PATH), list);
    assert_eq!(h.github.count(PROBE_A_PATH), probes + 1);
}

/// 其他模式清單還沒抓完時有自己的退避（spec §6.4）：F5 不提前重抓，照舊送探測。
#[tokio::test]
async fn 自動更新時清單還沒抓完按F5也不提前重抓() {
    let h = create(|h| h.github.override_times(LIST_A_PATH, 1, |github, _| Ok(github.error(500, "Server Error", &[]))));
    h.drain().await;
    assert!(!h.last().repo_list_fetched);
    let (list, probes) = (h.github.count(LIST_A_PATH), h.github.count(PROBE_A_PATH));

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.count(LIST_A_PATH), list);
    assert_eq!(h.github.count(PROBE_A_PATH), probes + 1);
}

/// 開著「包含協作 repo」：這一輪連清單 B 一起抓完才算完整，第 2 頁之後的協作 repo 也算進總狀態。
#[tokio::test]
async fn 暫停中開著包含協作repo時F5抓回兩份完整清單() {
    let h = rebuild_while_paused(true).await;
    add_collaborated_repos_beyond_first_page(&h);

    h.engine().post(EngineCommand::RefreshAll);
    drain_across_request_limit(&h).await;

    assert_eq!(h.github.count(LIST_B_SECOND_PAGE), 1);
    assert!(h.last().repo_list_fetched);
    assert_eq!(h.last().repos.len(), REPOS_BEYOND_ONE_PAGE + 1);
    assert_eq!(h.last().summary.state, OverallState::Failure);
}

/// F5 的那一輪進行中才打開「包含協作 repo」：同一輪接著抓清單 B（同開啟 repo 管理頁）。否則這一輪抓完之後算已抓過，暫停中不會再抓，
/// 協作 repo 只剩探測的第 1 頁。
#[tokio::test]
async fn 暫停中F5的一輪進行中打開包含協作repo時同一輪接著抓清單B() {
    let h = rebuild_while_paused(false).await;
    add_successful_repos_beyond_first_page(&h);
    add_collaborated_repos_beyond_first_page(&h);
    let list = h.github.count(LIST_A_PATH);

    h.engine().post(EngineCommand::RefreshAll);
    h.step_until(|h| h.github.count(LIST_A_PATH) == list + 1).await;
    assert!(!h.last().repo_list_fetched);
    h.engine().post(EngineCommand::SettingsChanged(Box::new(AppSettings {
        refresh_mode: RefreshMode::Paused,
        include_collaborator_repos: true,
        ..AppSettings::default()
    })));
    drain_across_request_limit(&h).await;

    assert_eq!(h.github.count(LIST_B_SECOND_PAGE), 1);
    assert_eq!(h.last().summary.state, OverallState::Failure);
}

/// repo 管理與 F5 共用同一輪：不管誰先，清單 A 都只抓一輪，清單 B 也抓到。
#[tokio::test]
async fn 暫停中開啟repo管理與按F5只抓一輪() {
    for repo_manager_first in [true, false] {
        let h = rebuild_while_paused(false).await;
        add_repos_beyond_first_page(&h);
        h.github.add_collaborated_repo(
            fake_data::repo(COLLABORATOR_REPO_ID, COLLABORATOR, Some(start() - days(1))).owner(4001, "User"),
        );
        let list = h.github.count(LIST_A_PATH);
        let commands = if repo_manager_first {
            [EngineCommand::RepoManagerOpened, EngineCommand::RefreshAll]
        } else {
            [EngineCommand::RefreshAll, EngineCommand::RepoManagerOpened]
        };

        for command in commands {
            h.engine().post(command);
        }

        drain_across_request_limit(&h).await;

        assert_eq!(h.github.count(LIST_A_PATH), list + 1);
        assert_eq!(h.github.count(LIST_A_SECOND_PAGE), 1);
        assert_eq!(h.github.count(LIST_B_PATH), 1);
        assert!(lists_repo(&h, COLLABORATOR_REPO_ID));
        assert_eq!(h.last().summary.state, OverallState::Failure);
    }
}

/// 開啟 repo 管理頁排的第 1 頁是使用者操作的優先序（spec §5.1）：接著按 F5 不把它降回維護的優先序。
#[tokio::test]
async fn 暫停中開啟repo管理之後按F5不降低清單的優先序() {
    let h = create_with_completed_run();
    h.drain().await;
    h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused);
    h.restart().await;
    h.drain().await;
    let requests = h.github.api_requests().len();

    h.engine().post(EngineCommand::RepoManagerOpened);
    h.engine().post(EngineCommand::RefreshAll);
    h.step().await;

    assert_eq!(h.github.api_requests()[requests], LIST_A_PATH);
}

#[tokio::test]
async fn 暫停中F5的一輪進行中開啟repo管理時同一輪接著抓清單B() {
    let h = rebuild_while_paused(false).await;
    add_repos_beyond_first_page(&h);
    h.github.add_collaborated_repo(
        fake_data::repo(COLLABORATOR_REPO_ID, COLLABORATOR, Some(start() - days(1))).owner(4001, "User"),
    );
    let list = h.github.count(LIST_A_PATH);

    h.engine().post(EngineCommand::RefreshAll);
    h.step_until(|h| h.github.count(LIST_A_PATH) == list + 1).await;
    h.engine().post(EngineCommand::RepoManagerOpened);
    drain_across_request_limit(&h).await;

    assert_eq!(h.github.count(LIST_A_PATH), list + 1);
    assert_eq!(h.github.count(LIST_A_SECOND_PAGE), 1);
    assert_eq!(h.github.count(LIST_B_PATH), 1);
    assert!(lists_repo(&h, COLLABORATOR_REPO_ID));
}

/// 儲存層還壞、在等下一次重試重建時：完整重抓的結果會被那次重建清掉，所以 F5 不抓完整清單，每次只有探測（同沒有這個修正時），也不多留備份。
/// 等重試重建完才按的第一次才抓。
#[tokio::test]
async fn 暫停中儲存還壞時重複按F5不抓完整清單恢復重建之後才抓() {
    let storage_broken = broken_storage();
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &storage_broken, "repos").await;
    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
    h.step().await;

    // 暫停之前自動更新已經抓回清單：要在暫停中重試重建過一次，才是「還沒抓完過清單」又在等重試。
    step_until_next_retry(&h).await;
    add_repos_beyond_first_page(&h);
    let rebuilds = h.engine().database_rebuild_count();
    let list = h.github.count(LIST_A_PATH);

    // 時間不前進，一直在等下一次重試。
    for _press in 0..REFRESH_PRESSES {
        let probes = h.github.count(PROBE_A_PATH);
        h.engine().post(EngineCommand::RefreshAll);
        h.step().await;
        h.step().await;
        assert_eq!(h.github.count(LIST_A_PATH), list);
        assert_eq!(h.github.count(PROBE_A_PATH), probes + 1);
        assert_eq!(backup_count(&h), FIRST_BACKUP_ONLY);
    }

    storage_broken.store(false, Ordering::Relaxed);
    step_until_next_retry(&h).await;
    assert!(h.engine().database_rebuild_count() > rebuilds);
    assert_eq!(backup_count(&h), FIRST_BACKUP_ONLY);

    h.engine().post(EngineCommand::RefreshAll);
    drain_across_request_limit(&h).await;

    assert_eq!(h.github.count(LIST_A_PATH), list + 1);
    assert!(h.last().repo_list_fetched);
    assert_eq!(h.last().summary.state, OverallState::Failure);
}

/// 改名失敗靠 Windows 的檔案共用規則，只在 Windows 上執行。暫停沒有專用分支：改名失敗的重試間隔和沒暫停一樣。
#[cfg(windows)]
#[tokio::test]
async fn 暫停中改名失敗的重試間隔和沒暫停一樣() {
    let h = create_with_completed_run();
    h.drain().await;
    let backups = backup_count(&h);
    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
    h.step().await;
    h.corrupt_table("repos");

    // 暫停時只有 F5 會送請求：回應寫入 repos 表時才讀到損毀。
    {
        let _open = open_without_delete_sharing(&h.database_path());
        h.post_and_drain(EngineCommand::RefreshAll).await;
        assert_eq!(h.error_log_text().matches("重建快取資料庫").count(), 1);
    }

    advance_and_step(&h, tuning::ENGINE_TICK).await;

    assert_eq!(backup_count(&h), backups + 1);
}

#[tokio::test]
async fn 暫停中才第一次發現損毀時可能有設定的檔照樣改名保留() {
    let h = create_with_completed_run();
    h.drain().await;
    h.engine().post(mute(OTHER_REPO_ID));
    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
    h.step().await;
    h.corrupt_table("repos");

    // 暫停時只有 F5 會送請求：回應寫入 repos 表時才讀到損毀。
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert!(h.engine().database_rebuild_count() >= 1);
    assert_eq!(override_repo_ids(&h, &single(backup_paths(&h))), [OTHER_REPO_ID]);
}

#[tokio::test]
async fn 有靜音設定的資料庫損毀時第一份留下之後重試這份的位元組不變而且讀得到設定() {
    let h = create_with_completed_run();
    h.drain().await;
    h.engine().post(mute(OTHER_REPO_ID));
    h.step().await;

    enter_rebuild_backoff(&h, &broken_storage(), "repos").await;
    let backup = single(backup_paths(&h));
    let bytes = std::fs::read(&backup).unwrap();
    assert_eq!(override_repo_ids(&h, &backup), [OTHER_REPO_ID]);

    let rebuilds = h.engine().database_rebuild_count();
    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX, RETRY_STEP).await;

    assert!(h.engine().database_rebuild_count() > rebuilds);
    assert_eq!(single(backup_paths(&h)), backup);
    assert_eq!(std::fs::read(&backup).unwrap(), bytes);
    assert_eq!(override_repo_ids(&h, &backup), [OTHER_REPO_ID]);
}

#[tokio::test]
async fn 退避期間又設定靜音時下一次重試多留一份讀得到那一筆再下一次不留() {
    let h = enter_persistent_corruption("WriteStatus", "status_snapshot").await;
    let first = single(backup_paths(&h));

    h.engine().post(mute(OTHER_REPO_ID));
    h.step().await;
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF, FIRST_BACKUP_ONLY);

    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 1, FIRST_BACKUP_ONLY + 1);
    let second = other_backup(&h, &first);
    assert_eq!(override_repo_ids(&h, &second), [OTHER_REPO_ID]);

    advance_and_step(&h, tuning::ENGINE_TICK * 2.0).await;
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 2, FIRST_BACKUP_ONLY + 1);
}

/// 設定寫進去之後 repo_overrides 才壞掉：讀不到資料列，只剩旗標保護這份設定。之後再設一次寫入失敗，也不會把旗標清掉。
#[tokio::test]
async fn 退避期間設靜音成功之後repo_overrides壞掉下一次重試仍然留檔() {
    let h = enter_persistent_corruption("WriteStatus", "status_snapshot").await;
    let discards = discard_log_count(&h);

    h.engine().post(mute(OTHER_REPO_ID));
    h.step().await;
    assert!(!h.error_log_text().contains("處理指令 SetOverride"));

    h.corrupt_table(REBUILT_CORRUPT_TABLE);
    assert!(!database_initializer::has_override_rows(&h.database_path()));
    h.engine().post(EngineCommand::SetOverride {
        repo_id: OTHER_REPO_ID,
        value: RepoOverride { muted: false, force_included: true },
    });
    h.step().await;
    assert!(h.error_log_text().contains("處理指令 SetOverride"));
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF, FIRST_BACKUP_ONLY);

    advance_and_step(&h, tuning::ENGINE_TICK).await;

    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 1, FIRST_BACKUP_ONLY + 1);
    assert_eq!(discard_log_count(&h), discards);
}

#[tokio::test]
async fn 寫入repo_overrides失敗時不算設過下一次重試不多留檔而且橫幅指向原本那份() {
    let h = create_with_completed_run();
    h.drain().await;
    enter_rebuild_backoff(&h, &broken_storage(), "repos").await;
    let kept = file_name(&single(backup_paths(&h)));

    // 這裡的損毀就在 repo_overrides：寫不進去，這份檔裡沒有這一筆，留著只會佔名額。
    h.engine().post(mute(OTHER_REPO_ID));
    h.step().await;
    assert!(h.error_log_text().contains("處理指令 SetOverride"));

    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 1, FIRST_BACKUP_ONLY);
    assert!(banner(&h).text.contains(&kept));

    advance_and_step(&h, tuning::ENGINE_TICK * 2.0).await;
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 2, FIRST_BACKUP_ONLY);
}

/// latest 裡是真正的設定：寫入失敗的那份檔沒有這一筆，不能拿它蓋掉。
#[tokio::test]
async fn 編號備份已滿時寫入repo_overrides失敗也不會蓋掉latest裡的設定() {
    let h = create_with_completed_run();
    h.drain().await;
    h.engine().post(mute(OTHER_REPO_ID));
    h.step().await;
    add_numbered_backups(&h);

    enter_rebuild_backoff(&h, &broken_storage(), "repos").await;
    let latest = h.workspace.file(LATEST_BACKUP_NAME);
    let latest_bytes = std::fs::read(&latest).unwrap();
    assert_eq!(override_repo_ids(&h, &latest), [OTHER_REPO_ID]);

    h.engine().post(mute(OTHER_REPO_ID));
    h.step().await;
    assert!(h.error_log_text().contains("處理指令 SetOverride"));

    advance_and_step(&h, tuning::ENGINE_TICK).await;

    assert_eq!(h.engine().database_rebuild_count(), REBUILDS_BEFORE_BACKOFF + 1);
    assert_eq!(std::fs::read(&latest).unwrap(), latest_bytes);
}

/// 丟棄是唯一不可逆的路，只看旗標不夠：磁碟上一份編號備份都沒有時不能丟（例如持續損毀期間使用者手動清掉了）。
#[tokio::test]
async fn 持續損毀期間編號備份被刪光時下一次重試改名保留() {
    let h = enter_persistent_corruption("WriteStatus", "status_snapshot").await;
    std::fs::remove_file(single(backup_paths(&h))).unwrap();

    advance_and_step(&h, tuning::ENGINE_TICK).await;

    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 1, FIRST_BACKUP_ONLY);
}

/// 同上：這份檔讀得到 repo_overrides 的資料列時不能丟，不管記憶體旗標怎麼說（例如別的程式寫進去的）。
#[tokio::test]
async fn 持續損毀期間讀得到repo_overrides資料列時下一次重試改名保留() {
    let h = enter_persistent_corruption("WriteStatus", "status_snapshot").await;
    let first = single(backup_paths(&h));
    h.execute(&format!(
        "INSERT INTO repo_overrides (repo_id, muted, force_included, updated_at)
         VALUES ({OTHER_REPO_ID}, 1, 0, '2026-10-24T00:00:00Z');"
    ));

    advance_and_step(&h, tuning::ENGINE_TICK).await;

    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 1, FIRST_BACKUP_ONLY + 1);
    assert_eq!(override_repo_ids(&h, &other_backup(&h, &first)), [OTHER_REPO_ID]);
}

#[tokio::test]
async fn 編號備份已滿時有靜音設定的資料庫損毀存到latest而且儲存恢復後監看照常() {
    let storage_broken = broken_storage();
    let h = create_with_completed_run();
    h.drain().await;
    h.engine().post(mute(OTHER_REPO_ID));
    h.step().await;
    let numbered = add_numbered_backups(&h);

    enter_rebuild_backoff(&h, &storage_broken, "repos").await;

    let latest = h.workspace.file(LATEST_BACKUP_NAME);
    assert_eq!(override_repo_ids(&h, &latest), [OTHER_REPO_ID]);
    assert!(banner(&h).text.contains(LATEST_BACKUP_NAME));
    assert_eq!(backup_count(&h), numbered.len() + 1);
    for (path, bytes) in &numbered {
        assert_eq!(&std::fs::read(path).unwrap(), bytes);
    }

    // 儲存層恢復：下一次重試就恢復，清單抓回來，不會停在載入中；丟棄不動 latest。
    let latest_bytes = std::fs::read(&latest).unwrap();
    storage_broken.store(false, Ordering::Relaxed);
    h.advance(tuning::ENGINE_TICK).await;
    h.advance_in_steps(tuning::QUIET_MAX, tuning::ACTIVE_REPO_INTERVAL).await;

    assert!(h.last().repo_list_fetched);
    assert!(shows_run(&h, 9001));
    assert_eq!(backup_count(&h), numbered.len() + 1);
    assert_eq!(std::fs::read(&latest).unwrap(), latest_bytes);
}

#[tokio::test]
async fn 持續損毀時反覆重新啟動總份數不超過上限最早那份不變而且都能完成初始化() {
    let h = create_with_completed_run();
    h.drain().await;
    let mut earliest = None;

    for _round in 0..tuning::MAX_CORRUPT_BACKUPS + RESTARTS_BEYOND_LIMIT {
        h.restart().await;
        corrupt_after_each_rebuild(&h, "WriteStatus", "status_snapshot");
        h.corrupt_table("repos");
        let requests = h.github.api_requests().len();

        advance_and_step(&h, tuning::QUIET_MAX).await;

        // 送得出 E1 代表初始化完成，不是卡在載入資料的退避裡。
        assert!(h.github.api_requests()[requests..].iter().any(|path| path == "/user"));
        assert!(h.engine().database_rebuild_count() >= 1);
        assert!((1..=tuning::MAX_CORRUPT_BACKUPS + 1).contains(&backup_count(&h)));
        if earliest.is_none() {
            let path = single(backup_paths(&h));
            let bytes = std::fs::read(&path).unwrap();
            earliest = Some((path, bytes));
        }
    }

    assert_eq!(backup_count(&h), tuning::MAX_CORRUPT_BACKUPS + 1);
    assert_eq!(database_initializer::count_backups(&h.database_path()).unwrap(), tuning::MAX_CORRUPT_BACKUPS);
    assert!(h.workspace.file(LATEST_BACKUP_NAME).is_file());
    let (earliest, bytes) = earliest.unwrap();
    assert_eq!(std::fs::read(earliest).unwrap(), bytes);
}

#[tokio::test]
async fn 持續損毀時推進一天超過視窗也不多留備份() {
    let h = enter_persistent_corruption("WriteStatus", "status_snapshot").await;
    let rebuilds = h.engine().database_rebuild_count();

    // 模擬睡眠喚醒：連續次數與間隔都重新起算，第一次立即重建；這個程序自己建的檔照樣不留。
    h.clock.advance(SLEEP_GAP);
    h.post_and_drain(EngineCommand::Resume).await;

    assert!(h.engine().database_rebuild_count() > rebuilds);
    assert_eq!(backup_count(&h), FIRST_BACKUP_ONLY);
}

#[tokio::test]
async fn 丟棄時橫幅仍指向留下的那份檔名而且NoticeId每次換新() {
    let h = enter_persistent_corruption("ResetAfterDatabaseRecovery", REBUILT_CORRUPT_TABLE).await;
    let kept = file_name(&single(backup_paths(&h)));
    let before = banner(&h);
    assert_eq!(
        before.text,
        format!(
            "快取資料庫無法讀取，已改名保留為 {kept} 並重建；repo 的靜音與強制納入設定已遺失，請到 repo 管理重新設定。"
        )
    );

    advance_and_step(&h, tuning::ENGINE_TICK).await;

    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 1, FIRST_BACKUP_ONLY);
    assert_eq!(banner(&h).text, before.text);
    assert_ne!(banner(&h).notice_id, before.notice_id);
    assert!(h.error_log_text().contains(DISCARDED_LOG_CONTEXT));
}

/// 舊的回退會顯示「已改名保留為 cache.db」。損毀回報之後、改名之前主檔被別人移走（error.log 寫完時注入）：
/// 沒有東西可以保留，這個程序也還沒留過，橫幅要照實說。
#[tokio::test]
async fn 主檔已經不在時重建後橫幅說沒有留下備份而且監看照常() {
    let h = create_with_completed_run();
    h.drain().await;
    let database_path = h.database_path();
    let removed = once_in(&h, "ReportUnexpected", move || {
        clear_all_pools();
        std::fs::remove_file(&database_path).unwrap();
    });
    h.corrupt_table("repos");

    h.advance(tuning::QUIET_MAX).await;

    assert!(removed.load(Ordering::Relaxed));
    assert_rebuilds(&h, 1, 0);
    assert_eq!(
        banner(&h).text,
        "快取資料庫無法讀取，已重建，這次沒有留下備份；repo 的靜音與強制納入設定可能已遺失，請到 repo 管理確認。"
    );
    assert!(shows_run(&h, 9001));
}

/// 不需要使用者清備份也會走到旗標是 false、磁碟上 0 份編號備份：主檔被別人移走，`set_aside` 沒有東西可留，旗標照樣清掉。
/// 這時再損毀不能丟棄，這個程序還一份都沒留過。
#[tokio::test]
async fn 主檔被移走沒有留到備份之後再損毀時改名保留() {
    let h = create_with_completed_run();
    h.drain().await;
    let database_path = h.database_path();
    once_in(&h, "ReportUnexpected", move || {
        clear_all_pools();
        std::fs::remove_file(&database_path).unwrap();
    });
    h.corrupt_table("repos");
    h.advance(tuning::QUIET_MAX).await;
    assert_rebuilds(&h, 1, 0);

    h.corrupt_table("repos");
    advance_and_step(&h, tuning::QUIET_MAX).await;

    assert_rebuilds(&h, 2, FIRST_BACKUP_ONLY);
    assert!(!h.error_log_text().contains(DISCARDED_LOG_CONTEXT));
}

/// 開著的檔案不能改名，這是 Windows 的檔案共用規則，所以只在 Windows 上執行。
/// 磁碟上已有編號備份時 `is_discardable` 是 true（這裡讀不到資料列），只剩旗標擋著：旗標清早了，第一次損毀的檔會在重試時被丟掉。
#[cfg(windows)]
#[tokio::test]
async fn 已有編號備份時第一次損毀改名失敗重試成功仍然留檔() {
    let h = create_with_completed_run();
    h.drain().await;
    let database_path = h.database_path();
    std::fs::write(h.workspace.file("cache.db.corrupt-20261023000000.bak"), "上次執行留下的").unwrap();
    h.corrupt_table("repos");

    {
        let _open = open_without_delete_sharing(&database_path);
        advance_and_step(&h, tuning::QUIET_MAX).await;
        assert_rebuilds(&h, 0, FIRST_BACKUP_ONLY);
        assert!(h.error_log_text().contains("重建快取資料庫"));
    }

    advance_and_step(&h, tuning::REPO_ERROR_BACKOFF_MAX).await;

    assert_rebuilds(&h, 1, FIRST_BACKUP_ONLY + 1);
    assert!(!h.error_log_text().contains(DISCARDED_LOG_CONTEXT));
}

/// 同上，只在 Windows 上執行。repo_overrides 也壞掉時 `has_override_rows` 讀不到，真的只剩旗標保護使用者的設定。
#[cfg(windows)]
#[tokio::test]
async fn 已有編號備份時有設定的檔改名失敗而且repo_overrides也壞掉重試仍然留檔() {
    let h = create_with_completed_run();
    h.drain().await;
    h.engine().post(mute(OTHER_REPO_ID));
    h.step().await;
    let database_path = h.database_path();
    std::fs::write(h.workspace.file("cache.db.corrupt-20261023000000.bak"), "上次執行留下的").unwrap();
    h.corrupt_table(REBUILT_CORRUPT_TABLE);
    h.corrupt_table("repos");

    {
        let _open = open_without_delete_sharing(&database_path);
        advance_and_step(&h, tuning::QUIET_MAX).await;
        assert_rebuilds(&h, 0, FIRST_BACKUP_ONLY);
    }

    advance_and_step(&h, tuning::REPO_ERROR_BACKOFF_MAX).await;

    assert!(h.engine().database_rebuild_count() >= 1);
    assert_eq!(backup_count(&h), FIRST_BACKUP_ONLY + 1);
}

/// 同上，只在 Windows 上執行。別的程式在檢查之後才開著 WAL（這裡用備份檔名讀時間的時機模擬）：
/// 主檔先搬走的話，下一次重試留的是路徑上新建的空檔，橫幅指向它，真正的備份也少了 WAL。
#[cfg(windows)]
#[tokio::test]
async fn 檢查之後別的程式才開著WAL時主檔留在原地放開後重試留下真正的資料() {
    let h = create_with_completed_run();
    h.drain().await;
    h.engine().post(mute(OTHER_REPO_ID));
    h.step().await;
    let database_path = h.database_path();
    let wal = with_suffix(&database_path, "-wal");
    let holder = Arc::new(Mutex::new(None));
    let opened = Arc::clone(&holder);
    let placed = once_in(&h, "SetAside", move || {
        std::fs::write(&wal, "別的程式開著").unwrap();
        *opened.lock() = Some(open_exclusively(&wal));
    });
    h.corrupt_table("repos");

    advance_and_step(&h, tuning::QUIET_MAX).await;
    assert!(placed.load(Ordering::Relaxed));
    assert_rebuilds(&h, 0, 0);
    assert!(h.error_log_text().contains("重建快取資料庫"));
    assert!(std::fs::metadata(&database_path).unwrap().len() > 0);
    drop(holder.lock().take());

    advance_and_step(&h, tuning::REPO_ERROR_BACKOFF_MAX).await;

    assert_rebuilds(&h, 1, FIRST_BACKUP_ONLY);
    let backup = single(backup_paths(&h));
    assert_eq!(override_repo_ids(&h, &backup), [OTHER_REPO_ID]);
    assert!(banner(&h).text.contains(&file_name(&backup)));
}

/// 同上，只在 Windows 上執行。主檔先搬走的話，下一次重試會拿新建的空檔蓋掉 latest 裡真正的資料，橫幅還說已保留。
#[cfg(windows)]
#[tokio::test]
async fn 編號備份已滿時別的程式開著latest的附屬檔就退避放開後才存到latest() {
    let h = create_with_completed_run();
    h.drain().await;
    h.engine().post(mute(OTHER_REPO_ID));
    h.step().await;
    add_numbered_backups(&h);
    let database_path = h.database_path();
    let latest = h.workspace.file(LATEST_BACKUP_NAME);
    std::fs::write(&latest, "舊的 latest").unwrap();
    std::fs::write(with_suffix(&latest, "-shm"), "舊的 shm").unwrap();
    h.corrupt_table("repos");

    {
        let _open = open_without_delete_sharing(&with_suffix(&latest, "-shm"));
        advance_and_step(&h, tuning::QUIET_MAX).await;

        assert_eq!(h.engine().database_rebuild_count(), 0);
        assert!(std::fs::metadata(&database_path).unwrap().len() > 0);
        assert_eq!(std::fs::read_to_string(&latest).unwrap(), "舊的 latest");
    }

    advance_and_step(&h, tuning::REPO_ERROR_BACKOFF_MAX).await;

    assert_eq!(h.engine().database_rebuild_count(), 1);
    assert_eq!(override_repo_ids(&h, &latest), [OTHER_REPO_ID]);
    assert!(!with_suffix(&latest, "-shm").exists());
    assert!(banner(&h).text.contains(LATEST_BACKUP_NAME));
}

/// 改名成功之後 `create_schema` 持續失敗（`set_aside` 讀時間時在 -wal 的位置放資料夾，SQLite 開不了 WAL）：
/// 旗標在 `rebuild` 之前就設好，下一次重試不會把半成品再佔一個名額；橫幅的檔名也在 `rebuild` 之前記好。
#[tokio::test]
async fn CreateSchema持續失敗時備份不超過一份修好之後自動恢復() {
    let h = create_with_completed_run();
    h.drain().await;
    let database_path = h.database_path();
    let wal_blocker = with_suffix(&database_path, "-wal");
    let placed = block_wal_once(&h, &wal_blocker);
    h.corrupt_table("repos");

    advance_and_step(&h, tuning::QUIET_MAX).await;
    assert!(placed.load(Ordering::Relaxed));
    assert_rebuilds(&h, 0, FIRST_BACKUP_ONLY);
    assert!(h.error_log_text().contains("重建快取資料庫"));
    let kept = file_name(&single(backup_paths(&h)));

    // 重試一直失敗：不多留備份，重建次數也不會增加。
    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX * 2.0, RETRY_STEP).await;
    assert_rebuilds(&h, 0, FIRST_BACKUP_ONLY);

    // 修好之後：下一次重試（最晚一個上限的間隔）自動恢復，監看照常。
    std::fs::remove_dir(&wal_blocker).unwrap();
    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX + tuning::QUIET_MAX, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_rebuilds(&h, 1, FIRST_BACKUP_ONLY);
    assert_eq!(file_name(&single(backup_paths(&h))), kept);
    assert!(banner(&h).text.contains(&kept));
    assert!(h.last().repo_list_fetched);
    assert!(shows_run(&h, 9001));
}

/// 半成品的檔裡沒有設定（寫入也失敗）：修好之後丟棄，不佔名額，橫幅仍指向真正留下的那份。
#[tokio::test]
async fn CreateSchema失敗期間設靜音寫入失敗時半成品不留檔() {
    let h = create_with_completed_run();
    h.drain().await;
    let database_path = h.database_path();
    let wal_blocker = with_suffix(&database_path, "-wal");
    block_wal_once(&h, &wal_blocker);
    h.corrupt_table("repos");
    advance_and_step(&h, tuning::QUIET_MAX).await;
    assert_rebuilds(&h, 0, FIRST_BACKUP_ONLY);
    let kept = file_name(&single(backup_paths(&h)));

    h.engine().post(mute(OTHER_REPO_ID));
    h.step().await;
    assert!(h.error_log_text().contains("處理指令 SetOverride"));

    std::fs::remove_dir(&wal_blocker).unwrap();
    advance_and_step(&h, tuning::REPO_ERROR_BACKOFF_MAX).await;

    assert_rebuilds(&h, 1, FIRST_BACKUP_ONLY);
    assert!(banner(&h).text.contains(&kept));
}

/// 開著的檔案沒有允許刪除就不能刪，這是 Windows 的檔案共用規則，所以只在 Windows 上執行。
#[cfg(windows)]
#[tokio::test]
async fn 可丟棄時遇到別的程式開著cache_db就退避不刪放開後恢復() {
    let h = enter_persistent_corruption("WriteStatus", "status_snapshot").await;
    let database_path = h.database_path();
    let discard_logs = discard_log_count(&h);

    {
        let _open = open_without_delete_sharing(&database_path);
        advance_and_step(&h, tuning::ENGINE_TICK).await;

        // 刪之前先寫 error.log（進到這裡之前第 2 次重建已經丟棄過，所以比筆數），有檔案大小與編號備份份數；刪不掉走既有的退避。
        assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF, FIRST_BACKUP_ONLY);
        assert!(database_path.is_file());
        assert_eq!(discard_log_count(&h), discard_logs + 1);
        assert!(logs_size_and_one_backup(&h.error_log_text()));
        assert!(h.error_log_text().contains("重建快取資料庫"));

        // 間隔接著倍增：上一次等 1 個 `ENGINE_TICK`，這次等 2 個。
        advance_and_step(&h, tuning::ENGINE_TICK).await;
        assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF, FIRST_BACKUP_ONLY);
    }

    advance_and_step(&h, tuning::ENGINE_TICK).await;
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF + 1, FIRST_BACKUP_ONLY);
}

// ── 第 8 輪：第一次載入（spec §6.6、§7.3）────────────────────────────

/// 資料庫是空的：最舊的 repo 排在最後才查到，它的失敗回來之前沒有任何一份快照是 Success。
#[tokio::test]
async fn 自動更新冷啟動時全部查完之前不報綠燈最舊的repo失敗時總狀態是失敗() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        add_repos_beyond_first_page(h);
    });

    advance_minutes_until(&h, |h| h.last().summary.state == OverallState::Failure).await;

    assert!(!went_green(&h, 0));
    assert_eq!(h.last().repos.len(), REPOS_BEYOND_ONE_PAGE);
}

/// 全部成功時，第一份 Success 是所有 repo 都查過之後；這之前狀態表是 no_data，命令列也不會先回成功。
#[tokio::test]
async fn 自動更新冷啟動全部成功時查完才是成功這之前命令列是無資料() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        add_successful_repos_beyond_first_page(h);
    });

    h.step_until(|h| !h.snapshots().is_empty() && h.last().loading.completed > 0).await;
    assert_eq!(h.last().summary.state, OverallState::NoData);
    assert_eq!(status_overall(&h), "no_data");

    advance_minutes_until(&h, |h| h.last().summary.state == OverallState::Success).await;

    let first = first_green(&h);
    assert!(first.repo_list_fetched);
    assert_eq!(first.loading.total, REPOS_BEYOND_ONE_PAGE as i32);
    assert_eq!(first.loading.completed, first.loading.total);
}

/// 解除暫停時探測先回來、完整清單的第 2 頁排在各 repo 的查詢後面：清單還沒抓完時，看得到的全部成功也不算。
#[tokio::test]
async fn 暫停中重建後不按F5直接解除暫停時全部查完之前不報綠燈() {
    let h = rebuild_while_paused(false).await;
    add_repos_beyond_first_page(&h);
    let before = h.snapshots().len();

    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Auto));
    advance_minutes_until(&h, |h| h.last().summary.state == OverallState::Failure).await;

    assert!(!went_green(&h, before));
    assert_eq!(h.last().repos.len(), REPOS_BEYOND_ONE_PAGE);
}

/// 還沒抓完過的清單失敗時用安靜間隔的上限重試（同還沒查過的 workflow 清單），不必等一小時；
/// 第 2 頁回 5xx 一次，這段期間清單不完整，全部成功也不是 Success。
#[tokio::test]
async fn 冷啟動時清單第2頁失敗不報綠燈而且不必等一小時就補齊() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        add_repos_beyond_first_page(h);
        h.github.override_times(LIST_A_SECOND_PAGE, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    });

    advance_minutes_until(&h, |h| h.last().summary.state == OverallState::Failure).await;

    assert!(!went_green(&h, 0));
    assert_eq!(h.last().repos.len(), REPOS_BEYOND_ONE_PAGE);
    assert!((TimeSpan::ZERO..=tuning::REPO_LIST_REFRESH).contains(&(h.clock.utc_now() - start())));
}

/// repo 不超過一頁、清單回 5xx 一次：探測已經看到全部，總狀態是無資料只到下一次重試，不是一小時。
#[tokio::test]
async fn 冷啟動時repo不超過一頁清單回5xx一次也只灰到下一次重試() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        h.github.override_times(LIST_A_PATH, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    });
    h.drain().await;
    h.advance(tuning::PROBE_INTERVAL).await;
    assert!(shows_run(&h, 9001));
    assert!(!h.last().repo_list_fetched);
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.advance_in_steps(tuning::QUIET_MAX, tuning::PROBE_INTERVAL).await;

    assert!(h.last().repo_list_fetched);
    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// 清單一直失敗：一直是無資料（清單確實不完整），重試間隔從安靜間隔的上限倍增到錯誤退避的上限，不會每一步都送。恢復之後下一次重試就補齊。
#[tokio::test]
async fn 冷啟動時清單一直失敗時一直是無資料重試有上限恢復後補齊() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        h.github.override_error(LIST_A_PATH, 500, "Server Error");
    });
    h.drain().await;

    h.advance_in_steps(PERSISTENT_OBSERVATION, tuning::PROBE_INTERVAL).await;

    // 第一次 + 第一個間隔（`QUIET_MAX`）之後一次 + 之後每個上限的間隔一次。
    let most_sends = 2 + ((PERSISTENT_OBSERVATION - tuning::QUIET_MAX) / tuning::REPO_ERROR_BACKOFF_MAX) as usize;
    assert!((2..=most_sends).contains(&h.github.count(LIST_A_PATH)));
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.github.remove_overrides(LIST_A_PATH);
    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX, tuning::PROBE_INTERVAL).await;

    assert!(h.last().repo_list_fetched);
    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// 資料庫有清單時失敗的重試也一樣縮短；上一次的結果照舊，總狀態不變灰。
#[tokio::test]
async fn 重新啟動時清單回5xx不必等一小時就重試總狀態照舊() {
    let h = create_with_completed_run();
    h.drain().await;
    h.github.override_times(LIST_A_PATH, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    let list = h.github.count(LIST_A_PATH);
    let before = h.snapshots().len();

    h.restart().await;
    h.drain().await;
    assert_eq!(h.github.count(LIST_A_PATH), list + 1);
    assert!(!h.last().repo_list_fetched);

    h.advance_in_steps(tuning::QUIET_MAX, tuning::PROBE_INTERVAL).await;

    assert_eq!(h.github.count(LIST_A_PATH), list + 2);
    assert!(h.last().repo_list_fetched);
    assert!(always_green(&h, before));
}

/// 失敗只藏在 PR 分支補抓裡（E4 第 1 頁看不到）：E4 都回來了，補抓還沒送也不算查完。
#[tokio::test]
async fn 冷啟動時PR分支補抓還沒送也不報綠燈() {
    let h = create(EngineHarness::arrange_open_pull_request_with_older_failure);

    h.drain().await;

    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, 0));
}

/// 失敗只藏在預設分支補抓（E5）裡：另一個 repo 的 E4 先成功也不報綠燈。
#[tokio::test]
async fn 冷啟動時預設分支補抓還沒送也不報綠燈() {
    let h = create(|h| {
        h.main.older_runs.lock().push(fake_data::run(9002, 40, "completed", Some("failure"), start() - days(1)));
        add_other_repo_with_success(h);
    });

    h.drain().await;

    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, 0));
}

/// 失敗只藏在 stale 首次檢查（Q7）之後的 E4 裡：檢查還沒做完也不報綠燈。
#[tokio::test]
async fn 冷啟動時stale首次檢查還沒做完也不報綠燈() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        let stale = h.github.add_repo(fake_data::repo(STALE_REPO_ID, STALE_REPO_NAME, Some(start() - days(120))));
        stale.runs.lock().push(
            fake_data::run(9201, 3, "completed", Some("failure"), start() - days(10))
                .event("schedule")
                .in_repo(STALE_REPO_ID, STALE_REPO_NAME),
        );
    });

    h.drain().await;

    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, 0));
}

/// 等權限重試的 repo 不等：有問題標示，否則權限不足的 repo 會讓總狀態一直是無資料。
#[tokio::test]
async fn 自動更新冷啟動時等權限重試的repo不擋其他repo的成功() {
    for path in [RUNS_PATH, WORKFLOWS_PATH] {
        let h = create(|h| {
            h.github.override_path(path, |github, _| {
                Ok(github.error(
                    403,
                    "Resource not accessible by integration",
                    &[("X-Accepted-GitHub-Permissions", "actions=read")],
                ))
            });
            add_other_repo_with_success(h);
        });

        h.drain().await;

        assert!(h.repo_row(fake_data::REPO_ID).problem_note.unwrap_or_default().contains("權限不足"));
        assert_eq!(h.last().summary.state, OverallState::Success);
    }
}

/// 一個 repo 的 E4 一直回 5xx（E3、E7 正常）：狀態不知道，但不能讓總狀態永遠是無資料。
/// 最多等 `STALE_DATA_THRESHOLD`，從開始監看這個 repo 起算。
#[tokio::test]
async fn 自動更新冷啟動時一直查不到的repo最多擋一個無法更新的門檻() {
    let h = create(|h| {
        h.github.override_error(RUNS_PATH, 500, "Server Error");
        add_other_repo_with_success(h);
    });
    h.drain().await;

    h.advance_in_steps(tuning::STALE_DATA_THRESHOLD - RETRY_STEP, RETRY_STEP).await;
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.advance_in_steps(RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// 第一次載入是一次性的：完成之後才出現的 repo 查回來之前，總狀態不會閃回無資料（常駐程式，第一次執行可能跑好幾天）。
#[tokio::test]
async fn 第一次載入完成之後新出現的repo不讓總狀態閃回無資料() {
    let h = create_with_completed_run();
    h.drain().await;
    assert_eq!(h.last().summary.state, OverallState::Success);
    let before = h.snapshots().len();

    add_other_repo_with_success(&h);
    h.advance(tuning::PROBE_INTERVAL).await;

    assert!(lists_repo(&h, OTHER_REPO_ID));
    assert!(always_green(&h, before));
}

/// 資料庫有上一次的結果：重新啟動時總狀態照舊，還沒查過也不變灰（spec §6.2）。
#[tokio::test]
async fn 重新啟動時資料庫有上一次的結果總狀態不變灰() {
    let h = create_with_completed_run();
    h.drain().await;
    let before = h.snapshots().len();

    h.restart().await;
    h.drain().await;

    assert!(h.snapshots().len() > before);
    assert!(always_green(&h, before));
}

/// 執行中重建後也是第一次載入：自動更新的重建不例外（spec §14.3）。
#[tokio::test]
async fn 自動更新時重建後全部查完之前不報綠燈() {
    let h = create_with_completed_run();
    h.drain().await;
    let other = h.github.add_repo(fake_data::repo(OTHER_REPO_ID, OTHER_REPO_NAME, Some(start() - days(3))));
    other.runs.lock().push(
        fake_data::run(9012, 1, "completed", Some("failure"), start() - days(1))
            .in_repo(OTHER_REPO_ID, OTHER_REPO_NAME),
    );
    h.corrupt_table("repos");

    h.clock.advance(tuning::QUIET_MAX);
    h.step_until(|h| h.engine().database_rebuild_count() >= 1).await;
    let before = h.snapshots().len();
    h.drain().await;

    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, before));
}

// ── 第 9 輪：stale 首次檢查查過的 repo 不等 workflow 清單的定期重查（spec §6.6）──
// 名稱寫「不必等」的案例修正前失敗（註明是對照的除外）；其他的修正前後都通過，用來防止放行過頭。

/// 超過 90 天沒有 push、90 天內有 run 的 repo：stale 首次檢查已經用同一個網址查過 E3，E4 也查過。
/// 排在 `WORKFLOWS_REFRESH` 之後的 workflow 清單是下一次定期重查，不是第一次都還沒送過，不等它（時間沒有前進，E3 也沒有多送）。
#[tokio::test]
async fn 冷啟動時stale首次檢查查過的repo全部成功時不必等workflow清單重抓() {
    for (workflow_state, reason) in
        [("active", SkipReason::None), ("disabled_manually", SkipReason::AllWorkflowsDisabled)]
    {
        let h = create(|h| {
            h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
            h.arrange_stale_repo_with_recent_run();
            h.github.world(STALE_REPO_NAME).workflows.lock()[0].set("state", workflow_state);
        });

        h.drain().await;

        assert_eq!(h.repo_row(STALE_REPO_ID).reason, reason);
        assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 1);
        assert_eq!(h.github.count(STALE_RUNS_PATH), 1);
        assert_eq!(h.last().summary.state, OverallState::Success);
        assert_eq!(status_overall(&h), "success");
    }
}

/// 對照：90 天內沒有 run 的 stale repo 查完之後還是略過，不排 workflow 清單，本來就不必等。
#[tokio::test]
async fn 冷啟動時90天內沒有run的stale_repo全部成功時不必等() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        let stale = h.github.add_repo(fake_data::repo(STALE_REPO_ID, STALE_REPO_NAME, Some(start() - days(120))));
        stale.runs.lock().push(
            fake_data::run(9201, 3, "completed", Some("success"), start() - days(100))
                .event("schedule")
                .in_repo(STALE_REPO_ID, STALE_REPO_NAME),
        );
    });

    h.drain().await;

    assert_eq!(h.repo_row(STALE_REPO_ID).reason, SkipReason::Stale);
    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// 只因為 90 天內的 run 才監看的 repo，失敗只藏在 PR 分支補抓裡：E3、E4 都查過了，E7 與補抓還沒送仍然不算查完。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo的PR分支補抓還沒送也不報綠燈() {
    let h = create(arrange_stale_repo_with_failure_only_in_pull_request_seed);

    h.drain().await;

    assert_eq!(h.github.count(STALE_PR_SEED_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, 0));
}

/// 同上，失敗只藏在第二個 workflow 的預設分支補抓（E5）裡。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo的預設分支補抓還沒送也不報綠燈() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        h.arrange_stale_repo_with_recent_run();
        add_stale_lint_workflow_with_older_failure(h);
    });

    h.drain().await;

    assert_eq!(h.github.count(STALE_LINT_SEED_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, 0));
}

/// workflow 都已停用的 stale repo 不擋，但不能讓別的 repo 還沒送的補抓少等。
#[tokio::test]
async fn 冷啟動時workflow都停用的stale_repo不會讓其他repo的補抓少等() {
    let h = create(|h| {
        h.main.older_runs.lock().push(fake_data::run(9002, 40, "completed", Some("failure"), start() - days(1)));
        h.arrange_stale_repo_with_recent_run();
        h.github.world(STALE_REPO_NAME).workflows.lock()[0].set("state", "disabled_manually");
        add_other_repo_with_success(h);
    });

    h.drain().await;

    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, 0));
}

/// 鎖定會把還沒送過的目標往後延（`apply_locked_floor`）：到期時間在未來不代表送過。
/// E7、補抓被延後的這段期間仍然不報綠燈，只有查過 E3 的 workflow 清單定期重查不等。
#[tokio::test]
async fn 冷啟動時鎖定把還沒送的補抓往後延也不報綠燈() {
    let h = create(arrange_stale_repo_with_failure_only_in_pull_request_seed);
    h.step_until(|h| h.github.count(STALE_RUNS_PATH) == 1).await;
    assert_eq!(h.github.count(STALE_PR_SEED_PATH), 0);

    h.post_and_drain(EngineCommand::SetLocked(true)).await;
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.advance_in_steps(tuning::LOCKED_MIN_INTERVAL * 2.0, tuning::LOCKED_MIN_INTERVAL).await;

    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, 0));
}

/// 查過 E3 的 repo 有新的 push：馬上要送的 workflow 清單不是定期重查。新的 workflow 的失敗只有接著的 E5 看得到，
/// 清單的重試和它排在同一刻、先回來時也不報綠燈。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo有新的push時馬上要送的workflow清單要等() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        h.arrange_stale_repo_with_recent_run();
        h.github.override_times(LIST_A_PATH, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    });
    h.drain().await;
    h.advance(tuning::PROBE_INTERVAL).await;
    assert!(h.repo_row(STALE_REPO_ID).monitored);
    assert!(!h.last().repo_list_fetched);

    add_stale_lint_workflow_with_older_failure(&h);
    h.github.world(STALE_REPO_NAME).set_pushed_at(h.clock.utc_now());
    let before = h.snapshots().len();
    h.advance(tuning::QUIET_MAX - tuning::PROBE_INTERVAL).await;

    assert!(h.last().repo_list_fetched);
    assert_eq!(h.github.count(STALE_LINT_SEED_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, before));
}

/// 同上，看到 push 之後、workflow 清單還沒送就鎖定：鎖定把它往後延，它還是馬上要送的那一次，不是定期重查。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo有新的push之後鎖定也要等馬上要送的workflow清單() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        h.arrange_stale_repo_with_recent_run();
        h.github.override_times(LIST_A_PATH, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    });
    h.drain().await;
    h.advance(tuning::PROBE_INTERVAL).await;
    add_stale_lint_workflow_with_older_failure(&h);
    h.github.world(STALE_REPO_NAME).set_pushed_at(h.clock.utc_now());
    let before = h.snapshots().len();
    let probes = h.github.count(PROBE_A_PATH);
    h.clock.advance(tuning::QUIET_MAX - tuning::PROBE_INTERVAL);
    h.step_until(|h| h.github.count(PROBE_A_PATH) > probes).await;

    h.post_and_drain(EngineCommand::SetLocked(true)).await;
    assert!(h.last().repo_list_fetched);
    assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 1);
    h.advance(tuning::LOCKED_MIN_INTERVAL).await;

    assert_eq!(h.github.count(STALE_LINT_SEED_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, before));
}

/// 執行中重建後是第一次載入，stale 首次檢查照常重做一次：同樣不必等 workflow 清單重抓（spec §14.3）。
#[tokio::test]
async fn 重建後stale首次檢查查過的repo全部成功時不必等workflow清單重抓() {
    let h = create_with_completed_run();
    h.drain().await;
    h.arrange_stale_repo_with_recent_run();
    h.corrupt_table("repos");

    h.clock.advance(tuning::QUIET_MAX);
    h.step_until(|h| h.engine().database_rebuild_count() >= 1).await;
    h.drain().await;

    assert!(h.repo_row(STALE_REPO_ID).monitored);
    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// 重建後失敗只藏在補抓裡：還沒送就不報綠燈。
#[tokio::test]
async fn 重建後stale轉成監看的repo的補抓還沒送也不報綠燈() {
    let h = create_with_completed_run();
    h.drain().await;
    h.arrange_stale_repo_with_recent_run();
    add_stale_open_pull_request_with_older_failure(&h);
    h.corrupt_table("repos");

    h.clock.advance(tuning::QUIET_MAX);
    h.step_until(|h| h.engine().database_rebuild_count() >= 1).await;
    let before = h.snapshots().len();
    h.drain().await;

    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, before));
}

/// 以暫停模式啟動、不按 F5 直接解除暫停：解除時走和自動更新一樣的流程，不必等 workflow 清單重抓。
#[tokio::test]
async fn 暫停中啟動解除暫停後stale首次檢查查過的repo不必等workflow清單重抓() {
    let h = create(|h| {
        h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused);
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        h.arrange_stale_repo_with_recent_run();
    });
    h.drain().await;
    assert!(!h.last().repo_list_fetched);
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;

    assert!(h.last().repo_list_fetched);
    assert!(h.repo_row(STALE_REPO_ID).monitored);
    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// 暫停中按 F5 就查完：解除暫停才排 workflow 清單的定期重查，總狀態不會閃回無資料（修正前後都一樣）。
#[tokio::test]
async fn 暫停中按F5查完之後解除暫停總狀態不閃回無資料() {
    let h = create(|h| {
        h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused);
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        h.arrange_stale_repo_with_recent_run();
    });
    h.drain().await;
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.last().summary.state, OverallState::Success);
    let before = h.snapshots().len();

    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;

    assert!(h.snapshots().len() > before);
    assert!(always_green(&h, before));
}

/// 清單第 2 頁回 5xx 一次：stale repo 在第 2 頁。清單補齊之前不報綠燈，補齊之後不必再等 workflow 清單重抓。
#[tokio::test]
async fn 冷啟動時清單第2頁失敗時stale首次檢查查過的repo補齊之後不必等workflow清單重抓() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        add_successful_repos_beyond_first_page(h);
        h.arrange_stale_repo_with_recent_run();
        h.github.override_times(LIST_A_SECOND_PAGE, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    });

    advance_minutes_until(&h, |h| h.last().summary.state == OverallState::Success).await;

    let first = first_green(&h);
    assert!(first.repo_list_fetched);
    assert!(h.repo_row(STALE_REPO_ID).monitored);
    assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 1);
}

/// 同上，失敗只藏在第 2 頁那個 stale repo 的補抓裡：補齊、送完補抓之前都不報綠燈。
#[tokio::test]
async fn 冷啟動時清單第2頁失敗時stale_repo藏的失敗查到之前不報綠燈() {
    let h = create(|h| {
        add_successful_repos_beyond_first_page(h);
        arrange_stale_repo_with_failure_only_in_pull_request_seed(h);
        h.github.override_times(LIST_A_SECOND_PAGE, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    });

    advance_minutes_until(&h, |h| h.last().summary.state == OverallState::Failure).await;

    assert!(h.last().repo_list_fetched);
    assert!(!went_green(&h, 0));
}

/// 清單拖到 `WORKFLOWS_REFRESH` 的後半才補齊：定期重查離到期仍然超過 `LOCKED_MIN_INTERVAL`，不必等。stale repo 在第 1 頁，清單失敗期間就查完了。
#[tokio::test]
async fn 冷啟動時清單拖很久才補齊時定期重查離到期超過門檻就不必等() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        h.arrange_stale_repo_with_recent_run();
        add_successful_repos_beyond_first_page(h);
        h.github.override_error(LIST_A_SECOND_PAGE, 500, "Server Error");
    });
    h.advance_in_steps(mins(40), REQUEST_WINDOW).await;
    assert!(!h.last().repo_list_fetched);
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.github.remove_overrides(LIST_A_SECOND_PAGE);
    advance_minutes_until(&h, |h| h.last().repo_list_fetched).await;

    assert!(h.clock.utc_now() - start() < tuning::WORKFLOWS_REFRESH - tuning::LOCKED_MIN_INTERVAL);
    assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// 補抓送出了但沒有拿到答案（5xx、連線失敗）：失敗可能只有它看得到，也沒有問題標示，這段期間報綠燈就是錯的。
/// 所以這個 repo 照舊等 workflow 清單，不因為它是定期重查就放行。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo的預設分支補抓回5xx也不報綠燈() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        h.arrange_stale_repo_with_recent_run();
        add_stale_lint_workflow_with_older_failure(h);
        h.github.override_times(STALE_LINT_SEED_PATH, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    });

    h.drain().await;

    assert_eq!(h.github.count(STALE_LINT_SEED_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::NoData);
    assert!(!went_green(&h, 0));

    h.advance(tuning::SEED_RECHECK).await;

    assert_eq!(h.last().summary.state, OverallState::Failure);
}

/// 同上，E7 沒有拿到答案：PR 分支補抓連排都還沒排，重試成功後才查到失敗。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo的PR清單沒有拿到答案時不報綠燈() {
    for connection_failure in [false, true] {
        let h = create(|h| {
            arrange_stale_repo_with_failure_only_in_pull_request_seed(h);
            h.github.override_times(STALE_PULLS_PATH, 1, move |github, _| {
                if connection_failure {
                    Err(TransportError::new("模擬的連線失敗"))
                } else {
                    Ok(github.error(500, "Server Error", &[]))
                }
            });
        });

        h.drain().await;

        assert_eq!(h.github.count(STALE_PR_SEED_PATH), 0);
        assert_eq!(h.last().summary.state, OverallState::NoData);

        h.advance(tuning::PULL_LIST_TTL).await;

        assert_eq!(h.github.count(STALE_PR_SEED_PATH), 1);
        assert_eq!(h.last().summary.state, OverallState::Failure);
        assert!(!went_green(&h, 0));
    }
}

/// 同上，PR 分支補抓回 5xx。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo的PR分支補抓回5xx也不報綠燈() {
    let h = create(|h| {
        arrange_stale_repo_with_failure_only_in_pull_request_seed(h);
        h.github.override_times(STALE_PR_SEED_PATH, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    });

    h.drain().await;

    assert_eq!(h.github.count(STALE_PR_SEED_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.advance(tuning::QUIET_MAX).await;

    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, 0));
}

/// 同上，E7 被限流：全域暫停期間 PR 分支補抓都還沒排，暫停結束重送才查到失敗。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo的PR清單被限流時不報綠燈() {
    let pause = mins(10);
    let h = create(|h| {
        arrange_stale_repo_with_failure_only_in_pull_request_seed(h);
        h.github.override_times(STALE_PULLS_PATH, 1, move |github, _| {
            let reset = github.reset_epoch(pause).to_string();
            let headers = [("x-ratelimit-remaining", "0"), ("x-ratelimit-used", "5000"), ("x-ratelimit-reset", &reset)];
            Ok(github.error(403, "API rate limit exceeded for user ID 1001.", &headers))
        });
    });

    h.drain().await;

    assert!(h.last().summary.issues.contains(ConnectionIssue::RATE_LIMITED));
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.advance(pause + REQUEST_WINDOW).await;

    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, 0));
}

/// 同上，處理回應時丟出未預期的例外（例如寫快取失敗）：沒有橫幅以外的提示，一樣算沒有拿到答案。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo的PR清單處理時丟例外也不報綠燈() {
    let h = create(|h| {
        arrange_stale_repo_with_failure_only_in_pull_request_seed(h);
        h.github.override_times(STALE_PULLS_PATH, 1, |_, _| panic!("模擬的未預期例外"));
    });

    h.drain().await;

    assert_eq!(h.github.count(STALE_PR_SEED_PATH), 0);
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.advance(tuning::PULL_LIST_TTL).await;

    assert_eq!(h.github.count(STALE_PR_SEED_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert!(!went_green(&h, 0));
}

/// 補抓回 403、404 是有答案的錯誤：403 有問題標示，404 是查的東西不在了，都有自己的重試，不必等 workflow 清單重抓。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo的預設分支補抓回403或404時不必等workflow清單重抓() {
    for status in [403, 404] {
        let h = create(|h| {
            h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
            h.arrange_stale_repo_with_recent_run();
            add_stale_lint_workflow_with_older_failure(h);
            h.github.override_path(STALE_LINT_SEED_PATH, move |github, _| {
                Ok(github.error(
                    status,
                    "Resource not accessible by integration",
                    &[("X-Accepted-GitHub-Permissions", "actions=read")],
                ))
            });
        });

        h.drain().await;

        assert_eq!(h.github.count(STALE_LINT_SEED_PATH), 1);
        assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 1);
        let problem_note = h.repo_row(STALE_REPO_ID).problem_note.unwrap_or_default();
        assert_eq!(!problem_note.is_empty(), status == 403);
        assert_eq!(h.last().summary.state, OverallState::Success);
    }
}

/// 重試拿到答案就不再等：不必等到 workflow 清單的定期重查。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo的PR清單重試成功後不必等workflow清單重抓() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        h.arrange_stale_repo_with_recent_run();
        h.github.override_times(STALE_PULLS_PATH, 1, |github, _| Ok(github.error(500, "Server Error", &[])));
    });
    h.drain().await;
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.advance(tuning::PULL_LIST_TTL).await;

    assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// 一直拿不到答案也不會一直灰：最多等到 workflow 清單的定期重查送出（和等它是定期重查之前一樣）。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo的PR清單一直回5xx時最多等到workflow清單重抓() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        h.arrange_stale_repo_with_recent_run();
        h.github.override_error(STALE_PULLS_PATH, 500, "Server Error");
    });
    h.drain().await;
    h.advance(tuning::PULL_LIST_TTL).await;
    assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.advance(tuning::WORKFLOWS_REFRESH - tuning::PULL_LIST_TTL).await;

    assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 2);
    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// 403 有問題標示，也有自己的重試（每 `PERMISSION_RETRY_INTERVAL`）：同「等錯誤重試的 repo 不等」，不必等 workflow 清單重抓。
#[tokio::test]
async fn 冷啟動時stale轉成監看的repo的PR清單回403時有問題標示而且不必等workflow清單重抓() {
    let h = create(|h| {
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
        h.arrange_stale_repo_with_recent_run();
        h.github.override_path(STALE_PULLS_PATH, |github, _| {
            Ok(github.error(
                403,
                "Resource not accessible by personal access token",
                &[("X-Accepted-GitHub-Permissions", "pull_requests=read")],
            ))
        });
    });

    h.drain().await;

    assert!(h.repo_row(STALE_REPO_ID).problem_note.unwrap_or_default().contains("缺少 Pull requests 權限或無法存取"));
    assert_eq!(h.github.count(STALE_WORKFLOWS_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::Success);
}

// ── 輔助 ──────────────────────────────────────────────────────────

const fn days(count: i64) -> TimeSpan {
    TimeSpan::from_days(count)
}

const fn hours(count: i64) -> TimeSpan {
    TimeSpan::from_hours(count)
}

const fn mins(count: i64) -> TimeSpan {
    TimeSpan::from_mins(count)
}

/// 同 [`EngineHarness::create`]；放在 `Arc` 裡，注入點才能拿 `Weak`。
fn create(arrange: impl FnOnce(&EngineHarness)) -> Arc<EngineHarness> {
    Arc::new(EngineHarness::create(arrange))
}

/// 預設 repo 有一筆昨天完成的 run（9001）。
fn create_with_completed_run() -> Arc<EngineHarness> {
    create(|h| h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1))))
}

/// 靜音一個 repo 的指令。
fn mute(repo_id: i64) -> EngineCommand {
    EngineCommand::SetOverride { repo_id, value: RepoOverride { muted: true, force_included: false } }
}

/// 剛好一筆時回傳它（C# 的 `Assert.Single`）。
fn single<T>(mut items: Vec<T>) -> T {
    assert_eq!(items.len(), 1);
    items.remove(0)
}

fn banner(h: &EngineHarness) -> BannerInfo {
    h.last().banner.clone().expect("快照有橫幅")
}

fn shows_run(h: &EngineHarness, run_id: i64) -> bool {
    h.last().rows.iter().any(|row| row.run.id == run_id)
}

fn lists_repo(h: &EngineHarness, repo_id: i64) -> bool {
    h.last().repos.iter().any(|row| row.repo.id == repo_id)
}

/// 略過前 `skip` 份之後，有沒有任何一份快照的總狀態是成功。
fn went_green(h: &EngineHarness, skip: usize) -> bool {
    h.snapshots()[skip..].iter().any(|snapshot| snapshot.summary.state == OverallState::Success)
}

/// 略過前 `skip` 份之後，每一份快照的總狀態都是成功。
fn always_green(h: &EngineHarness, skip: usize) -> bool {
    h.snapshots()[skip..].iter().all(|snapshot| snapshot.summary.state == OverallState::Success)
}

/// 第一份總狀態是成功的快照。
fn first_green(h: &EngineHarness) -> Arc<MonitorSnapshot> {
    let green = h.snapshots().into_iter().find(|snapshot| snapshot.summary.state == OverallState::Success);
    green.expect("有成功的快照")
}

/// 狀態表裡的總狀態（命令列讀到的 `overall`）。
fn status_overall(h: &EngineHarness) -> String {
    let row = h.cache.get_status_snapshot().unwrap().unwrap();
    let status: serde_json::Value = serde_json::from_str(&row.status_json).unwrap();
    status["overall"].as_str().unwrap().to_owned()
}

fn status_read_kind(h: &EngineHarness) -> StatusReadKind {
    status_snapshot_reader::read(&h.database_path(), tuning::CLI_DB_BUSY_TIMEOUT).unwrap().kind
}

/// 有沒有送往 api.github.com 卻不帶憑證的請求。
fn sent_without_token(h: &EngineHarness) -> bool {
    let requests = h.github.requests();
    requests.iter().any(|request| request.url.host() == API_HOST && request.header("Authorization").is_none())
}

// ── 背景的工作 ────────────────────────────────────────────────────

/// 等到請求被擋住：同一個執行緒上的工作都跑到不能再跑，還沒被擋住就是不會了。
async fn wait_until_held(hold: &Hold) {
    settle().await;
    assert!(hold.is_seen(), "沒有請求被擋住");
}

/// 等背景的工作結束；跑到不能再跑還沒結束時測試失敗，而不是一直等。
async fn finished<T>(task: JoinHandle<T>) -> T {
    settle().await;
    assert!(task.is_finished(), "背景的工作沒有結束");
    task.await.unwrap()
}

fn spawn_step(h: &EngineHarness) -> JoinHandle<i32> {
    let engine = h.engine();
    tokio::spawn(async move { engine.run_once(&Cancel::none()).await.unwrap() })
}

fn spawn_check_connection(h: &EngineHarness) -> JoinHandle<()> {
    let engine = h.engine();
    tokio::spawn(async move {
        engine.check_connection(&Cancel::none()).await.unwrap();
    })
}

async fn copy_failed_log(h: &EngineHarness) -> CopyLogResult {
    h.engine().copy_failed_log(fake_data::REPO_ID, 9001, &Cancel::none()).await.unwrap()
}

fn spawn_copy_failed_log(h: &EngineHarness) -> JoinHandle<CopyLogResult> {
    let engine = h.engine();
    tokio::spawn(async move { engine.copy_failed_log(fake_data::REPO_ID, 9001, &Cancel::none()).await.unwrap() })
}

// ── 假 GitHub 的內容 ──────────────────────────────────────────────

fn user_reply(user: &Item) -> Reply {
    Reply::json(200, user.to_value().to_string())
}

/// /user 依 Authorization 回應：[`FAKE_TOKEN`] 是 alice（擋住，直到放行），[`other_fake_token`] 是 bob，
/// 或回 `other_token_status` 指定的錯誤。
fn hold_first_token_user(h: &EngineHarness, other_token_status: u16) -> Hold {
    h.github.override_path("/user", move |_, request| {
        let other = format!("Bearer {}", other_fake_token());
        Ok(if request.headers.get("Authorization") != Some(other.as_str()) {
            user_reply(&fake_data::user())
        } else if other_token_status == 200 {
            user_reply(&fake_data::user_of(BOB_ID, BOB_LOGIN))
        } else {
            Reply::json(other_token_status, r#"{"message":"Server Error"}"#)
        })
    });
    h.github.hold(|request| {
        let first = format!("Bearer {FAKE_TOKEN}");
        request.url.path_and_query() == "/user" && request.headers.get("Authorization") == Some(first.as_str())
    })
}

/// /user：帶 token 時回 5xx（E1 進入退避），沒帶 token 時回 401（GitHub 對不帶憑證的 /user 的回應）。
fn fail_user_with_token(h: &EngineHarness) {
    h.github.override_path("/user", |github, request| {
        Ok(if request.headers.get("Authorization").is_none() {
            github.error(401, "Requires authentication", &[])
        } else {
            github.error(502, "Server Error", &[])
        })
    });
}

/// 第二個 repo，有一筆昨天成功的 run（9012）。
fn add_other_repo_with_success(h: &EngineHarness) {
    let other = h.github.add_repo(fake_data::repo(OTHER_REPO_ID, OTHER_REPO_NAME, Some(start() - days(3))));
    let run = fake_data::run(9012, 1, "completed", Some("success"), start() - days(1));
    other.runs.lock().push(run.in_repo(OTHER_REPO_ID, OTHER_REPO_NAME));
}

/// 加上預設 repo 一共 [`REPOS_BEYOND_ONE_PAGE`] 個 repo，每個有一筆昨天完成的 run：
/// 越後面的越久沒有 push，所以最舊的在探測的第 1 頁之外，也在完整清單的第 2 頁（依加入的順序）。最舊的那個失敗，其他都成功。
fn add_repos_beyond_first_page(h: &EngineHarness) {
    add_many_repos(h, false, true);
}

/// 同 [`add_repos_beyond_first_page`]，全部都成功。
fn add_successful_repos_beyond_first_page(h: &EngineHarness) {
    add_many_repos(h, false, false);
}

/// 同 [`add_repos_beyond_first_page`]，加到清單 B（沒有預設 repo，所以多加一個）。
fn add_collaborated_repos_beyond_first_page(h: &EngineHarness) {
    add_many_repos(h, true, true);
}

fn add_many_repos(h: &EngineHarness, collaborator: bool, oldest_fails: bool) {
    let added = if collaborator { REPOS_BEYOND_ONE_PAGE } else { REPOS_BEYOND_ONE_PAGE - 1 } as i64;
    let base_id = if collaborator { MANY_COLLABORATOR_REPOS_BASE_ID } else { MANY_REPOS_BASE_ID };
    let owner = if collaborator { "carol" } else { "octo-org" };
    for index in 1..=added {
        let id = base_id + index;
        let name = format!("{owner}/many-{index}");
        let repo = fake_data::repo(id, &name, Some(start() - days(2) - hours(index)));
        let world = if collaborator { h.github.add_collaborated_repo(repo) } else { h.github.add_repo(repo) };
        let conclusion = if oldest_fails && index == added { "failure" } else { "success" };
        let run = fake_data::run(id + MANY_RUNS_ID_OFFSET, 1, "completed", Some(conclusion), start() - days(1));
        world.runs.lock().push(run.in_repo(id, &name));
    }
}

/// 預設 repo 有成功；stale repo（[`EngineHarness::arrange_stale_repo_with_recent_run`]）開啟中 PR 的失敗 run 不在 E4 第 1 頁，
/// 只有補抓看得到。
fn arrange_stale_repo_with_failure_only_in_pull_request_seed(h: &EngineHarness) {
    h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
    h.arrange_stale_repo_with_recent_run();
    add_stale_open_pull_request_with_older_failure(h);
}

fn add_stale_open_pull_request_with_older_failure(h: &EngineHarness) {
    let stale = h.github.world(STALE_REPO_NAME);
    let pull = fake_data::pull_of(17, "feature/login", fake_data::FEATURE_SHA, STALE_REPO_ID, STALE_REPO_NAME);
    stale.pulls.lock().push(pull);
    stale.older_runs.lock().push(
        fake_data::run(9210, 4, "completed", Some("failure"), start() - days(11))
            .branch("feature/login")
            .sha(fake_data::FEATURE_SHA)
            .event("pull_request")
            .pull_requests(&[17])
            .in_repo(STALE_REPO_ID, STALE_REPO_NAME),
    );
}

/// stale repo 的第二個 active workflow（Lint）：預設分支的失敗 run 不在 E4 第 1 頁，只有 E5 看得到。
fn add_stale_lint_workflow_with_older_failure(h: &EngineHarness) {
    let stale = h.github.world(STALE_REPO_NAME);
    let lint = fake_data::workflow_of(LINT_WORKFLOW_ID, LINT_WORKFLOW_NAME, LINT_WORKFLOW_PATH, STALE_REPO_NAME);
    stale.workflows.lock().push(lint);
    stale.older_runs.lock().push(
        fake_data::run(9211, 1, "completed", Some("failure"), start() - days(11))
            .workflow_id(LINT_WORKFLOW_ID)
            .name(Some(LINT_WORKFLOW_NAME))
            .in_repo(STALE_REPO_ID, STALE_REPO_NAME),
    );
}

// ── 推進 ──────────────────────────────────────────────────────────

/// 自動更新時週期性的目標一直會到期，等不到「沒有東西可送」：每次送到節流器擋住，條件成立就停，否則推進一分鐘。
async fn advance_minutes_until(h: &EngineHarness, condition: impl Fn(&EngineHarness) -> bool) {
    for _minute in 0..MAX_DRAIN_MINUTES {
        h.drain().await;
        if condition(h) {
            return;
        }

        h.clock.advance(REQUEST_WINDOW);
    }

    panic!("推進到上限還是沒有等到");
}

/// repo 多的時候一分鐘送不完（`MAX_REQUESTS_PER_MINUTE`）：每次推進一分鐘送到節流器擋住，直到沒有東西可送。
async fn drain_across_request_limit(h: &EngineHarness) {
    for minute in 0..MAX_DRAIN_MINUTES {
        if h.drain().await == 0 && minute > 0 {
            return;
        }

        h.clock.advance(REQUEST_WINDOW);
    }

    panic!("節流器放行之後還是送不完");
}

/// 推進時間後跑 [`IDLE_STEPS`] 步（時間不再前進）。
async fn advance_and_step(h: &EngineHarness, delta: TimeSpan) {
    h.clock.advance(delta);
    for _step in 0..IDLE_STEPS {
        h.step().await;
    }
}

/// 逐 `ENGINE_TICK` 推進到下一次重試，再讓這個時間點的步驟跑完（下一次退避就排好了）。
async fn step_until_next_retry(h: &EngineHarness) {
    let rebuilds = h.engine().database_rebuild_count();
    let mut waited = TimeSpan::ZERO;
    while h.engine().database_rebuild_count() == rebuilds {
        assert!(waited <= tuning::REPO_ERROR_BACKOFF_MAX, "等不到下一次重試");
        h.clock.advance(tuning::ENGINE_TICK);
        h.step().await;
        waited += tuning::ENGINE_TICK;
    }

    advance_and_step(h, TimeSpan::ZERO).await;
}

// ── 持續損毀 ──────────────────────────────────────────────────────

/// 儲存層壞掉的開關，一開始是壞的。
fn broken_storage() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(true))
}

/// 每一次重建之後，第一次在 `inject_in` 裡讀牆鐘時（或 [`DURING_REQUEST`]：第一個請求進來時），
/// 把新的資料庫的 `table` 蓋成垃圾：模擬儲存層持續壞掉，而且損毀要到那之後才讀到。第一次重建由呼叫端觸發。
/// 看重建次數而不是備份數：丟棄不留檔，看備份數的話注入會靜靜停掉。
fn corrupt_after_each_rebuild(h: &Arc<EngineHarness>, inject_in: &'static str, table: &'static str) {
    let corrupted_for = AtomicI64::new(h.engine().database_rebuild_count());
    let weak = Arc::downgrade(h);
    let corrupt_once_per_rebuild = move || {
        let Some(h) = weak.upgrade() else { return };
        let rebuilds = h.engine().database_rebuild_count();
        if rebuilds > corrupted_for.load(Ordering::Relaxed) {
            corrupted_for.store(rebuilds, Ordering::Relaxed);
            h.corrupt_table(table);
        }
    };

    if inject_in == DURING_REQUEST {
        h.github.on_request(move |_| corrupt_once_per_rebuild());
        return;
    }

    h.clock.before_utc_now(move || {
        if hooks::called_from(inject_in) {
            corrupt_once_per_rebuild();
        }
    });
}

/// 模擬儲存層壞掉：`storage_broken` 是 `true` 時，每一次重建之後（`reset_after_database_recovery` 一開始讀時間時）
/// 都把新的資料庫的 [`REBUILT_CORRUPT_TABLE`] 蓋成垃圾，重讀一定讀到損毀。接著弄壞 `first_corrupted`，
/// 下一次寫入它時讀到損毀而重建；時間不前進時跑 [`IDLE_STEPS`] 步，確認連續第 [`REBUILDS_BEFORE_BACKOFF`] 次之後改用退避。
/// 看重建次數而不是備份數：丟棄不留檔，看備份數的話注入會靜靜停掉。
///
/// `first_corrupted`：觸發第一次重建時弄壞的表，一般是 repos；沒有 repo 要寫進 repos 表的帳號要換一張。
async fn enter_rebuild_backoff(h: &Arc<EngineHarness>, storage_broken: &Arc<AtomicBool>, first_corrupted: &str) {
    let corrupted_for = AtomicI64::new(h.engine().database_rebuild_count());
    let (weak, broken) = (Arc::downgrade(h), Arc::clone(storage_broken));
    h.clock.before_utc_now(move || {
        if !broken.load(Ordering::Relaxed) || !hooks::called_from("ResetAfterDatabaseRecovery") {
            return;
        }

        let Some(h) = weak.upgrade() else { return };
        let rebuilds = h.engine().database_rebuild_count();
        if rebuilds > corrupted_for.load(Ordering::Relaxed) {
            corrupted_for.store(rebuilds, Ordering::Relaxed);
            h.corrupt_table(REBUILT_CORRUPT_TABLE);
        }
    });

    let before = h.engine().database_rebuild_count();
    let backups = backup_count(h);
    h.corrupt_table(first_corrupted);

    // 下一次寫入 repos 表（記下成功時間）時讀到損毀；第一次重建後仍損毀時立即再重建一次，之後時間不前進就不再重建，不會塞滿磁碟。
    advance_and_step(h, tuning::QUIET_MAX).await;
    assert_eq!(h.engine().database_rebuild_count(), before + REBUILDS_BEFORE_BACKOFF);
    assert!((backups..=backups + FIRST_BACKUP_ONLY).contains(&backup_count(h)));
}

/// 冷啟動之後依 [`corrupt_after_each_rebuild`] 進入持續損毀：時間不前進時重建到門檻次數，只留第一份備份。
async fn enter_persistent_corruption(inject_in: &'static str, table: &'static str) -> Arc<EngineHarness> {
    let h = create_with_completed_run();
    h.drain().await;
    corrupt_after_each_rebuild(&h, inject_in, table);
    h.corrupt_table("repos");
    advance_and_step(&h, tuning::QUIET_MAX).await;
    assert_rebuilds(&h, REBUILDS_BEFORE_BACKOFF, FIRST_BACKUP_ONLY);
    h
}

/// 冷啟動（只有預設 repo）之後暫停，F5 的回應寫入 repos 表時讀到損毀而重建：新的資料庫是空的，暫停不排完整重抓。
async fn rebuild_while_paused(include_collaborators: bool) -> Arc<EngineHarness> {
    let h = create(|h| {
        h.change_settings(|settings| settings.include_collaborator_repos = include_collaborators);
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start() - days(1)));
    });
    h.drain().await;
    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
    h.step().await;
    h.corrupt_table("repos");
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(h.engine().database_rebuild_count() >= 1);
    assert!(h.last().repos.is_empty());
    assert!(!h.last().repo_list_fetched);
    h
}

/// 沒有任何損毀時的請求數：冷啟動送出幾個，之後又送出幾個。
struct RequestCounts {
    cold_start: usize,
    periodic: usize,
}

/// 對照組，沒有任何損毀：冷啟動送出幾個 API 請求，之後每次推進 `ENGINE_TICK`、共推進 `duration` 又送出幾個。
async fn requests_without_corruption(duration: TimeSpan) -> RequestCounts {
    let h = create_with_completed_run();
    h.drain().await;
    let cold_start = h.github.api_requests().len();
    h.advance_in_steps(duration, tuning::ENGINE_TICK).await;
    RequestCounts { cold_start, periodic: h.github.api_requests().len() - cold_start }
}

/// 冷啟動之後弄壞 repos 觸發第一次重建，之後每次重建都依 [`corrupt_after_each_rebuild`] 注入，每次推進 `ENGINE_TICK`、共推進 `duration`。
/// 回傳這段期間重建了幾次、送出幾個 API 請求。
async fn observe_corruption_after_each_rebuild(
    inject_in: &'static str,
    table: &'static str,
    duration: TimeSpan,
) -> (i64, usize) {
    let h = create_with_completed_run();
    h.drain().await;
    let requests = h.github.api_requests().len();
    corrupt_after_each_rebuild(&h, inject_in, table);
    h.corrupt_table("repos");

    h.advance_in_steps(duration, tuning::ENGINE_TICK).await;
    assert_eq!(backup_count(&h), FIRST_BACKUP_ONLY);
    (h.engine().database_rebuild_count(), h.github.api_requests().len() - requests)
}

/// 上一次等了 `delay` 之後，下一次重試要等多久（和引擎一樣用 `error_backoff` 算）。
fn next_backoff(delay: TimeSpan) -> TimeSpan {
    polling::error_backoff(tuning::ENGINE_TICK, delay, polling::stretch_factor(None))
}

/// 持續損毀時，開始退避之後 `duration` 內最多有幾次重試。
fn backoff_retries_within(duration: TimeSpan) -> i64 {
    let mut retries = 0;
    let mut delay = next_backoff(TimeSpan::ZERO);
    let mut elapsed = delay;
    while elapsed <= duration {
        retries += 1;
        delay = next_backoff(delay);
        elapsed += delay;
    }

    retries
}

/// 第一次在 `place` 裡讀牆鐘時做一次 `action`；回傳的旗標是「做過了」。
fn once_in(h: &EngineHarness, place: &'static str, action: impl Fn() + Send + Sync + 'static) -> Arc<AtomicBool> {
    let done = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&done);
    h.clock.before_utc_now(move || {
        if !flag.load(Ordering::Relaxed) && hooks::called_from(place) && !flag.swap(true, Ordering::Relaxed) {
            action();
        }
    });
    done
}

/// 備份檔名讀時間的時候，在 `-wal` 的位置放一個資料夾：SQLite 開不了 WAL，`create_schema` 持續失敗。
fn block_wal_once(h: &EngineHarness, wal: &Path) -> Arc<AtomicBool> {
    let wal = wal.to_owned();
    once_in(h, "SetAside", move || {
        // 本來就沒有 WAL 也沒關係。
        let _ = std::fs::remove_file(&wal);
        std::fs::create_dir(&wal).unwrap();
    })
}

// ── 備份 ──────────────────────────────────────────────────────────

/// 目前留下的損毀備份（cache.db.corrupt-*.bak）。
fn backup_paths(h: &EngineHarness) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(h.workspace.root()).unwrap().map(|entry| entry.unwrap().path());
    entries
        .filter(|path| {
            let name = file_name(path);
            name.starts_with("cache.db.corrupt-") && name.ends_with(".bak")
        })
        .collect()
}

fn backup_count(h: &EngineHarness) -> usize {
    backup_paths(h).len()
}

/// `first` 以外剛好還有一份備份時回傳它。
fn other_backup(h: &EngineHarness, first: &Path) -> PathBuf {
    single(backup_paths(h).into_iter().filter(|path| path != first).collect())
}

/// 重建次數與備份份數一起驗：只驗備份數的話，退避壞掉（一直重建、一直丟棄）也會通過。
fn assert_rebuilds(h: &EngineHarness, rebuilds: i64, backups: usize) {
    assert_eq!(h.engine().database_rebuild_count(), rebuilds);
    assert_eq!(backup_count(h), backups);
}

/// 放滿編號備份，內容各不相同。回傳每個檔案的路徑與位元組，之後可以比對。
fn add_numbered_backups(h: &EngineHarness) -> Vec<(PathBuf, Vec<u8>)> {
    let numbered = (0..tuning::MAX_CORRUPT_BACKUPS).map(|number| {
        let name = format!("cache.db.corrupt-2026102300000{number}.bak");
        let path = h.workspace.file(&name);
        std::fs::write(&path, &name).unwrap();
        (path, name.into_bytes())
    });
    numbered.collect()
}

/// error.log 裡有幾筆丟棄的紀錄。
fn discard_log_count(h: &EngineHarness) -> usize {
    h.error_log_text().matches(DISCARDED_LOG_CONTEXT).count()
}

/// error.log 裡有一筆「大小 N bytes，磁碟上有 1 份編號備份」，而且 N 大於 0。
#[cfg(windows)]
fn logs_size_and_one_backup(log: &str) -> bool {
    log.split("大小 ").skip(1).any(|rest| {
        rest.split_once(" bytes，磁碟上有 1 份編號備份")
            .is_some_and(|(size, _)| size.parse::<u64>().is_ok_and(|size| size > 0))
    })
}

/// 打開這份備份讀 repo_overrides 的 repo id；讀的是複本（連同 WAL），備份本身不動。
fn override_repo_ids(h: &EngineHarness, backup: &Path) -> Vec<i64> {
    static COPIES: AtomicUsize = AtomicUsize::new(0);
    let copy = h.workspace.file(&format!("inspect-{}.db", COPIES.fetch_add(1, Ordering::Relaxed)));
    std::fs::copy(backup, &copy).unwrap();
    let wal = with_suffix(backup, "-wal");
    if wal.is_file() {
        std::fs::copy(wal, with_suffix(&copy, "-wal")).unwrap();
    }

    let connection = rusqlite::Connection::open(copy).unwrap();
    let mut statement = connection.prepare("SELECT repo_id FROM repo_overrides ORDER BY repo_id;").unwrap();
    let ids = statement.query_map([], |row| row.get(0)).unwrap();
    ids.map(Result::unwrap).collect()
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_str().unwrap().to_owned()
}

/// 附屬檔的路徑：直接接在檔名後面。
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

/// 另一個程式開著這個檔：允許讀寫，不允許刪除，所以不能改名也不能刪。
#[cfg(windows)]
fn open_without_delete_sharing(path: &Path) -> std::fs::File {
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    open_sharing(path, FILE_SHARE_READ | FILE_SHARE_WRITE)
}

/// 另一個程式獨占這個檔。
#[cfg(windows)]
fn open_exclusively(path: &Path) -> std::fs::File {
    open_sharing(path, 0)
}

#[cfg(windows)]
fn open_sharing(path: &Path, share_mode: u32) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).share_mode(share_mode).open(path).unwrap()
}
