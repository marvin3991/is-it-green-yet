//! 整合審查回報的問題，前半（MonitorEngineReviewTests.cs 第 1～1865 行）：每個測試重現一個情境，當成回歸測試。
//! 測試名稱沿用 C# 版的中文方法名。
#![allow(non_snake_case)]

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use iigy_core::CoreError;
use iigy_core::auth::{AuthStatus, TokenResult, TokenSource};
use iigy_core::cancel::Cancel;
use iigy_core::discovery::SkipReason;
use iigy_core::engine::{BannerKind, CopyLogResult, EngineCommand, LoadingProgress};
use iigy_core::http::TransportError;
use iigy_core::models::{AuthMode, ConnectionIssue, OverallState, RefreshMode, RepoOverride};
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::engine_harness::{
    LIST_A_PATH, PROBE_A_PATH, PULLS_PATH, RUNS_PATH, SEED_PATH, STALE_REPO_ID, WORKFLOWS_PATH, other_fake_token,
    start, stuck_feature_run,
};
use iigy_test_support::fake_data::{self, FEATURE_SHA, Item, REPO_ID, REPO_NAME};
use iigy_test_support::fake_github::{API_BASE, API_HOST};
use iigy_test_support::{EngineHarness, FAKE_TOKEN, FakeGitHub, Reply, settle};
use serde_json::json;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::status::{MUTED, assert_loop_is_idle, banner_kind, wait_until};

const COLLABORATOR: &str = "carol/shared-tool";
const COLLABORATOR_REPO_ID: i64 = 2006;
const COLLABORATOR_RUNS_PATH: &str = "/repos/carol/shared-tool/actions/runs?per_page=30";
const JOBS_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9001/jobs?filter=latest&per_page=100";
const RUN_DETAIL_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9100";
/// head_sha 是 `FEATURE_SHA`。
const PR_SEED_PATH: &str =
    "/repos/octo-org/sample-app/actions/runs?head_sha=1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d&per_page=30";

/// 同一個功能分支上另一個 commit 的假 sha。
const OTHER_FEATURE_SHA: &str = "9f8e7d6c5b4a39281706f5e4d3c2b1a098765432";

const STALE_WORKFLOWS_PATH: &str = "/repos/octo-org/sample-old/actions/workflows?per_page=100";
const STALE_RUNS_PATH: &str = "/repos/octo-org/sample-old/actions/runs?per_page=30";

/// 等重試的測試每次推進的時間：遠短於一小時的重試間隔，又不必一秒一秒推。
const RETRY_STEP: TimeSpan = TimeSpan::from_mins(5);

/// 重建資料庫退避期間連跑幾步（時間不前進），確認不會每一步都重試、都寫 error.log。
const IDLE_STEPS: usize = 20;

/// §5.4 的權限提示開頭（`engine_text::actions_not_found`）。
const ACTIONS_NOT_FOUND_NOTE: &str = "Actions 端點回 404";

/// E4、E5、E6、E3 回權限不足時的問題標示。
const ACTIONS_READ_NOTE: &str = "權限不足，需要 actions=read";

/// E7 回 403 時的問題標示。
const PULLS_NOTE: &str = "缺少 Pull requests 權限或無法存取";

/// 另一個假帳號（換帳號、換 token 的情境）。
const BOB_ID: i64 = 1002;
const BOB_LOGIN: &str = "bob";

/// 預設 repo 的第二個假 workflow。
const LINT_WORKFLOW_ID: i64 = 161336;
const LINT_WORKFLOW_NAME: &str = "Lint";
const LINT_WORKFLOW_PATH: &str = ".github/workflows/lint.yml";

const UNAUTHORIZED: u16 = 401;
const FORBIDDEN: u16 = 403;
const NOT_FOUND: u16 = 404;
const MOVED_PERMANENTLY: u16 = 301;
const BAD_GATEWAY: u16 = 502;

/// 沒有次數上限的覆寫。
const ALWAYS: usize = usize::MAX;

// ── 等錯誤重試的目標 ──────────────────────────────────────────────

#[tokio::test]
async fn E4回404標示問題後暫停再恢復仍每小時重試() {
    let h = create_with_success();
    h.drain().await;
    h.github.override_error(RUNS_PATH, NOT_FOUND, "Not Found");
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(problem_note(&h).contains(ACTIONS_NOT_FOUND_NOTE));
    let runs = h.github.count(RUNS_PATH);

    pause_and_resume(&h).await;

    // 恢復時的全量刷新不提前送等重試的目標；從上一次送出起算一小時後照常重試（spec §5.4）。
    assert_eq!(h.github.count(RUNS_PATH), runs);
    h.advance_in_steps(tuning::NOT_FOUND_RETRY_INTERVAL, RETRY_STEP).await;
    assert!(h.github.count(RUNS_PATH) > runs);
}

#[tokio::test]
async fn E7回403後靜音再取消靜音仍每小時重試() {
    let h = create_with(|h| {
        h.main.runs.lock().push(yesterday_success());
        forbid_pulls(&h.github, ALWAYS);
    });
    h.drain().await;
    assert!(problem_note(&h).contains(PULLS_NOTE));
    let pulls = h.github.count(PULLS_PATH);

    mute_and_unmute(&h).await;

    // 取消靜音不提前重試；每 PERMISSION_RETRY_INTERVAL 照常再試一次（spec §4.2 E7、§6.4 第 3 列）。
    assert_eq!(h.github.count(PULLS_PATH), pulls);
    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, RETRY_STEP).await;
    assert!(h.github.count(PULLS_PATH) > pulls);
}

// ── 問題標示 ──────────────────────────────────────────────────────

#[tokio::test]
async fn 重啟後同一個目標成功就清掉上一次執行的問題標示() {
    let h = create_with(|h| {
        h.main.runs.lock().push(yesterday_success());
        forbid_pulls(&h.github, 1);
    });
    h.drain().await;
    assert!(problem_note(&h).contains(PULLS_NOTE));

    // 你修好權限後重新啟動：這次執行的回應都成功，repo 管理頁不能再顯示舊的問題（spec §5.2 第 9 條）。
    h.advance(TimeSpan::from_mins(5)).await;
    h.restart().await;
    h.drain().await;

    assert_eq!(h.repo_row(REPO_ID).problem_note, None);
    assert_eq!(h.cache.get_repo_states().unwrap()[&REPO_ID].problem_note, None);
}

#[tokio::test]
async fn E6回403標示問題後再次成功就清掉() {
    let stuck = stuck_feature_run();
    let h = create_with(|h| h.main.runs.lock().push(stuck.clone()));
    h.drain().await;

    // 這筆 run 被擠出第 1 頁，之後由 E6 追蹤；第一次 E6 回權限不足。
    push_off_first_page(&h, &stuck);
    forbid_actions(&h.github, RUN_DETAIL_PATH, 1);
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    h.advance_in_steps(tuning::QUIET_MAX, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 1);
    assert!(problem_note(&h).contains(ACTIONS_READ_NOTE));

    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, RETRY_STEP).await;

    assert!(h.github.count(RUN_DETAIL_PATH) >= 2);
    assert_eq!(h.repo_row(REPO_ID).problem_note, None);
}

#[tokio::test]
async fn E6的run完成後不再追蹤時清掉E6的問題標示() {
    let stuck = stuck_feature_run();
    let h = create_with(|h| h.main.runs.lock().push(stuck.clone()));
    h.drain().await;
    push_off_first_page(&h, &stuck);
    forbid_actions(&h.github, RUN_DETAIL_PATH, ALWAYS);
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    h.advance_in_steps(tuning::QUIET_MAX, tuning::ACTIVE_REPO_INTERVAL).await;
    assert!(problem_note(&h).contains(ACTIONS_READ_NOTE));

    // 這筆 run 完成後回到第 1 頁：不再需要 E6，E6 的問題也就不是目前的問題了。
    fake_data::complete(&stuck, "success", h.clock.utc_now());
    h.main.runs.lock().push(stuck);
    h.advance(tuning::QUIET_MAX).await;

    assert_eq!(h.repo_row(REPO_ID).problem_note, None);
}

// ── 排程用單調時鐘 ────────────────────────────────────────────────

#[tokio::test]
async fn 系統時間往回調之後workflow清單仍在一小時內重查() {
    let h = create_with_success();
    h.drain().await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 1);

    // 只把牆鐘往回調一天；暫停再恢復時依「上一次查的時間」重排 workflow 清單。
    h.clock.set_utc_now(h.clock.utc_now() - TimeSpan::from_days(1));
    pause_and_resume(&h).await;

    // 排程用單調時鐘，不受系統時間調整影響（spec §15）：最晚 WORKFLOWS_REFRESH 後就重查。
    h.advance_in_steps(tuning::WORKFLOWS_REFRESH, RETRY_STEP).await;
    assert!(h.github.count(WORKFLOWS_PATH) > 1);
}

// ── 401 ───────────────────────────────────────────────────────────

#[tokio::test]
async fn 重送仍401時即使又能取到不同token也進入未登入() {
    let h = create_with(|h| {
        h.tokens.returns(&other_fake_token()).returns(&third_fake_token());
        h.github.override_error("/user", UNAUTHORIZED, "Bad credentials");
    });

    assert_eq!(h.step().await, 2);

    // spec §13.2 第 2 點：重送仍 401 就進入未登入，不再送第三個無效憑證。
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(banner_kind(&h), Some(BannerKind::Unauthorized));
    assert_eq!(h.drain().await, 0);
    assert_eq!(h.github.requests().len(), 2);
}

// ── 首輪靜默的時間界線 ────────────────────────────────────────────

#[tokio::test]
async fn 補抓排入之後才完成的預設分支失敗要通知() {
    // 預設分支只有一筆進行中的 run：這個鍵沒有 last_decisive，冷啟動時排 E5。
    // 這筆 run 在 E4 之後、E5 之前失敗，第一次看到它完成的是 E5。
    let running = running_run();
    let h = create_with(|h| {
        h.main.runs.lock().push(running.clone());
        complete_when_requested(h, SEED_PATH, &running, None);
    });
    h.drain().await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // 補抓結果受 §9.3 的時間界線約束：完成時間晚於啟動時間，照樣是 N1（spec §7.2、§9.1）。
    assert_eq!(h.github.count(SEED_PATH), 1);
    assert_eq!(toast_titles(&h), ["失敗：octo-org/sample-app · CI #42"]);
}

#[tokio::test]
async fn PR分支補抓排入之後才完成的失敗要通知() {
    let pending = pull_request_run("in_progress", None, start() + TimeSpan::from_mins(3));
    let h = create_with(|h| h.main.runs.lock().push(success_an_hour_ago()));
    h.drain().await;

    // 執行中開了 PR；它的 run 不在 E4 第 1 頁，補抓送出的那一刻才失敗。
    open_pull_request(&h);
    h.main.older_runs.lock().push(pending.clone());
    complete_when_requested(&h, PR_SEED_PATH, &pending, None);
    h.advance(tuning::PULL_LIST_TTL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // 補抓排入之前就完成的才算「追蹤範圍變動」（spec §9.1）；排入之後才完成的是新的失敗。
    assert_eq!(h.github.count(PR_SEED_PATH), 1);
    assert_eq!(toast_titles(&h), ["失敗：octo-org/sample-app · CI #43"]);
}

#[tokio::test]
async fn PR分支補抓看到本地記過的進行中run完成時照一般的完成觀察() {
    // 同一個分支先後兩個 commit 的 run 都在跑；之後都被擠出第 1 頁。PR 的 head 是較舊的那個 commit（例如 force-push 回去）。
    let feature_run = |id, number, sha, minutes| {
        fake_data::run(id, number, "in_progress", None, start() - TimeSpan::from_mins(minutes))
            .branch("feature/login")
            .sha(sha)
    };
    let older = feature_run(9010, 10, FEATURE_SHA, 2);
    let newer = feature_run(9011, 11, OTHER_FEATURE_SHA, 1);
    let h = create_with(|h| h.main.runs.lock().extend([success_an_hour_ago(), older.clone(), newer.clone()]));
    h.drain().await;
    for run in [&older, &newer] {
        h.main.remove_run(run);
        h.main.older_runs.lock().push(run.clone());
    }
    open_pull_request(&h);

    // 本地記過這筆 run 還在跑；它在啟動之後、補抓排入之前完成，第一次看到它完成的是補抓。
    complete_when_requested(&h, PR_SEED_PATH, &older, Some(start() + TimeSpan::from_mins(25)));
    h.advance(tuning::PULL_LIST_TTL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // 這是一般的「從未完成轉成完成」（spec §9.1）：照 §9.3 的界線判定，不因為是補抓看到的就壓掉。
    assert_eq!(h.github.count(PR_SEED_PATH), 1);
    assert_eq!(toast_titles(&h), ["失敗：octo-org/sample-app · CI #10"]);
}

#[tokio::test]
async fn 執行中打開包含協作repo前已完成的協作repo失敗不通知() {
    let h = EngineHarness::new();
    let pushed_at = start() - TimeSpan::from_days(1);
    let repo = fake_data::repo(COLLABORATOR_REPO_ID, COLLABORATOR, Some(pushed_at)).owner(4001, "User");
    let shared = h.github.add_collaborated_repo(repo);
    let failure = |id, number, created, updated| {
        fake_data::run(id, number, "completed", Some("failure"), created)
            .updated(updated)
            .in_repo(COLLABORATOR_REPO_ID, COLLABORATOR)
    };
    let after_start = |minutes| start() + TimeSpan::from_mins(minutes);
    shared.runs.lock().push(failure(9401, 5, after_start(3), after_start(5)));
    h.drain().await;
    h.advance(TimeSpan::from_mins(10)).await;

    h.save_settings(|settings| settings.include_collaborator_repos = true);
    h.drain().await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // 因為你改了設定才開始監看：時間界線是改設定的時間（spec §9.3），之前完成的只記 suppressed。
    let changed_at = after_start(10);
    assert!(sent(&h, COLLABORATOR_RUNS_PATH));
    assert_eq!(h.toasts(), []);
    assert!(h.cache.contains(9401, 1, "failure").unwrap());
    assert_eq!(h.cache.get_repo_states().unwrap()[&COLLABORATOR_REPO_ID].baseline_t0, Some(changed_at));

    // 改設定之後才完成的失敗照常通知。
    let next = failure(9402, 6, changed_at + TimeSpan::from_secs(30), changed_at + TimeSpan::from_mins(1));
    shared.runs.lock().insert(0, next);
    h.advance(TimeSpan::from_mins(5)).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), ["失敗：carol/shared-tool · CI #6"]);
}

#[tokio::test]
async fn 沒有workflow的repo被push後立即重查workflow清單並開始監看() {
    let h = create_with(|h| h.main.workflows.lock().clear());
    h.drain().await;
    assert_eq!(h.repo_row(REPO_ID).reason, SkipReason::NoWorkflows);
    assert_eq!(h.github.count(WORKFLOWS_PATH), 1);

    // 推上第一個 workflow：被第 7 條略過的 repo 在 pushed_at 改變時立即重查 E3（spec §5.3）。
    let pushed_at = start() + TimeSpan::from_secs(20);
    h.main.workflows.lock().push(fake_data::workflow());
    h.main.set_pushed_at(pushed_at);
    let run = fake_data::run(9001, 1, "in_progress", None, pushed_at + TimeSpan::from_secs(5));
    h.main.runs.lock().push(run);
    h.advance(tuning::PROBE_INTERVAL).await;

    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);
    assert!(h.repo_row(REPO_ID).monitored);
    assert!(listed_run_ids(&h).contains(&9001));
    // 因為新的 push 才從略過轉成監看：時間界線是那次的 pushed_at（spec §9.3）。
    assert_eq!(h.cache.get_repo_states().unwrap()[&REPO_ID].baseline_t0, Some(pushed_at));
}

// ── 橫幅 ──────────────────────────────────────────────────────────

#[tokio::test]
async fn 不同的未預期例外在10分鐘後再發生時是新的一則橫幅() {
    let h = create_with_success();
    h.drain().await;
    h.github.override_times(PULLS_PATH, 1, |_, _| panic!("第一個測試例外"));
    h.post_and_drain(EngineCommand::RefreshAll).await;
    let first = h.last().banner.clone().expect("a banner");
    assert_eq!(first.kind, BannerKind::UnexpectedError);

    // 同一則提示在後續快照裡維持同一個識別碼與內容（App 用它記住你關掉的是哪一則）。
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.last().banner.as_ref(), Some(&first));

    h.advance(tuning::ERROR_BANNER_DEDUP_WINDOW).await;
    h.github.override_times(PULLS_PATH, 1, |_, _| panic!("第二個測試例外"));
    h.post_and_drain(EngineCommand::RefreshAll).await;

    // 10 分鐘後的另一個例外要再提示一次（spec §10.2、§15）：不能沿用你已經關掉的那一則。
    let second = h.last().banner.clone().expect("a banner");
    assert_eq!(second.kind, BannerKind::UnexpectedError);
    assert_ne!(second.notice_id, first.notice_id);
}

#[tokio::test]
async fn Deprecation提示之後發生的未預期例外仍會顯示() {
    let h = create_with_success();
    h.drain().await;
    h.github.add_header(PROBE_A_PATH, "Deprecation", "@1798761600");
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(banner_kind(&h), Some(BannerKind::Deprecated));

    h.github.override_times(PULLS_PATH, 1, |_, _| panic!("測試注入的例外"));
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(banner_kind(&h), Some(BannerKind::UnexpectedError));
}

// ── 完成時通知我 ──────────────────────────────────────────────────

#[tokio::test]
async fn 已完成的run不接受完成時通知我的標記() {
    let h = create_with(|h| h.main.runs.lock().push(success_an_hour_ago()));
    h.drain().await;

    h.engine().post(EngineCommand::SetWatched { run_id: 9001, watched: true });
    h.step().await;

    // 已經完成的 run 不會再有完成觀察，標記永遠不會自動取消（spec §9.1 N3）。
    assert!(h.last().watched_run_ids.is_empty());
    assert!(h.cache.get_watched().unwrap().is_empty());
}

// ── 資料庫損毀 ────────────────────────────────────────────────────

#[tokio::test]
async fn 啟動時讀不到損毀的cache_db就改名重建並提示() {
    let h = create_with_success();
    h.drain().await;
    h.restart().await;
    h.corrupt_table("repos");

    h.step().await;

    // spec §10.2、§15：改名保留後重建，提示靜音與強制納入已遺失。時間戳是本地時間（台北 10:00）。
    let backup = "cache.db.corrupt-20261024100000.bak";
    let banner = h.last().banner.clone().expect("a banner");
    assert_eq!(banner.kind, BannerKind::DatabaseRecovered);
    assert_eq!(
        banner.text,
        format!(
            "快取資料庫無法讀取，已改名保留為 {backup} 並重建；repo 的靜音與強制納入設定已遺失，請到 repo 管理重新設定。"
        )
    );
    assert!(h.workspace.file(backup).is_file());

    // 快取丟了只會重抓（spec §14.3）。
    h.drain().await;
    assert!(listed_run_ids(&h).contains(&9001));
    assert_eq!(cached_repo_names(&h), [REPO_NAME]);
}

#[tokio::test]
async fn 啟動時讀不到損毀的cache_db時StartAsync不丟例外並照常開始() {
    let h = create_with_success();
    h.drain().await;
    h.restart().await;
    h.corrupt_table("repos");
    let requests = h.github.requests().len();
    let users = h.github.count("/user");

    h.engine().start(&Cancel::none()).await.unwrap();
    wait_until(|| h.github.count("/user") > users).await;

    let recovered = |kind| kind == BannerKind::DatabaseRecovered;
    assert!(h.snapshots().iter().any(|snapshot| snapshot.banner.as_ref().is_some_and(|it| recovered(it.kind))));
    assert!(h.github.requests().len() > requests);
    h.engine().dispose().await;
}

#[tokio::test]
async fn 啟動時讀DB失敗而不是損毀時退避後重試() {
    const READ_FAILURE: &str = "讀取快取資料庫";
    let h = create_with_success();
    h.drain().await;
    h.restart().await;
    let before = h.github.api_requests().len();
    h.execute("ALTER TABLE repos RENAME TO repos_hidden;");

    // 不是損毀：不改名，照未預期錯誤提示；迴圈照常，不往外丟。
    assert_eq!(h.step().await, 0);
    assert_eq!(banner_kind(&h), Some(BannerKind::UnexpectedError));
    assert_eq!(backup_count(&h), 0);
    assert_eq!(logged(&h, READ_FAILURE), 1);

    // 退避期間不重試，不會每一步都寫一筆 error.log。
    assert_eq!(h.step().await, 0);
    assert_eq!(logged(&h, READ_FAILURE), 1);

    h.execute("ALTER TABLE repos_hidden RENAME TO repos;");
    h.advance(tuning::ENGINE_TICK).await;

    assert_eq!(logged(&h, READ_FAILURE), 1);
    assert!(h.github.api_requests()[before..].iter().any(|path| path == "/user"));
    assert_eq!(h.last().auth, AuthStatus::Ok);
}

#[tokio::test]
async fn 執行中讀寫cache_db遇到損毀就改名重建並重新抓取() {
    let h = create_with_success();
    h.drain().await;
    h.corrupt_table("repos");

    // 下一次寫入 repos 表（記下成功時間）時才讀到損毀。
    h.advance(tuning::QUIET_MAX).await;

    assert_eq!(banner_kind(&h), Some(BannerKind::DatabaseRecovered));
    assert_eq!(backup_count(&h), 1);
    assert!(listed_run_ids(&h).contains(&9001));
    assert_eq!(cached_repo_names(&h), [REPO_NAME]);
    assert!(h.repo_row(REPO_ID).monitored);
}

// ── 背景迴圈與釋放 ────────────────────────────────────────────────

#[tokio::test]
async fn 使用者操作等節流器時背景迴圈不空轉() {
    let h = create_with(|h| h.main.runs.lock().push(recent_failure()));
    h.fill_request_window().await;

    let copy = spawn_copy(&h);
    settle().await;
    assert!(!copy.is_finished());

    // 視窗空出來、但使用者操作的計時器還沒觸發：輪詢讓路，迴圈應該停下來等，不是一直空轉發布快照。
    h.clock.set_utc_now(h.clock.utc_now() + tuning::REQUEST_WINDOW);
    h.clock.advance_monotonic(tuning::REQUEST_WINDOW);
    h.engine().start(&Cancel::none()).await.unwrap();
    assert_loop_is_idle(&h).await;
    assert!(!copy.is_finished());

    h.advance_clock(TimeSpan::ZERO).await;
    copy.await.unwrap().unwrap();
    h.engine().dispose().await;
}

#[tokio::test]
async fn 釋放時等進行中的使用者操作結束而且不寫error_log() {
    let h = create_with(|h| {
        h.main.runs.lock().push(recent_failure());
        h.main.jobs.lock().insert(9001, vec![fake_data::job(7001, "build", Some("failure"))]);
        h.main.logs.lock().insert(7001, fake_data::log_lines("build", 5));
    });
    let hold = h.github.hold(|request| request.url.path().ends_with("/jobs"));
    h.drain().await;

    let copy = spawn_copy(&h);
    hold.seen().await;
    let dispose = spawn_dispose(&h);
    settle().await;
    hold.release();
    dispose.await.unwrap();

    // 程式結束時進行中的操作當成取消：不用已釋放的 HTTP 用戶端繼續送，也不當成未預期錯誤。
    assert!(matches!(copy.await.unwrap(), Err(CoreError::Cancelled)));
    assert_eq!(logged(&h, "ObjectDisposedException"), 0);
    assert_eq!(logged(&h, "複製失敗 log"), 0);
}

#[tokio::test]
async fn 取token期間釋放時StartAsync以取消結束() {
    let (give_token, pending) = oneshot::channel();
    let h = EngineHarness::create_without_token(|h| {
        h.tokens.waits(async { Ok(pending.await.expect("the test gives a token")) });
    });

    let engine = h.engine();
    let started = tokio::spawn(async move { engine.start(&Cancel::none()).await });
    settle().await;
    assert!(!started.is_finished());
    let dispose = spawn_dispose(&h);
    settle().await;
    give_token.send(stored_token()).unwrap();

    // 開機後立刻從系統匣結束：start 以取消結束，不是其他錯誤，也不啟動迴圈。
    assert!(matches!(started.await.unwrap(), Err(CoreError::Cancelled)));
    dispose.await.unwrap();
    assert!(h.github.requests().is_empty());
}

// ── 每分鐘上限 ────────────────────────────────────────────────────

#[tokio::test]
async fn 複製失敗log的E8分頁每一頁都計入每分鐘上限() {
    let second_page = format!("{JOBS_PATH}&page=2");
    let next = format!("<{API_BASE}{second_page}>; rel=\"next\"");
    let h = create_with(|h| {
        h.main.runs.lock().push(recent_failure());
        h.main.logs.lock().insert(7001, fake_data::log_lines("build", 5));
        h.main.logs.lock().insert(7002, fake_data::log_lines("test", 5));
        h.github.override_path(JOBS_PATH, move |_, _| Ok(jobs_page(7001, "build").header("Link", &next)));
        h.github.override_path(&second_page, |_, _| Ok(jobs_page(7002, "test")));
    });
    h.drain().await;

    let copy = h.engine().copy_failed_log(REPO_ID, 9001, &Cancel::none()).await.unwrap();
    assert!(copy.success, "{}", copy.message);
    assert_eq!(h.github.count(&second_page), 1);

    // 同一刻反覆全量刷新到節流器擋住：任何 60 秒視窗內最多 60 個請求（spec §6.3，含分頁的每一頁）。
    h.fill_request_window().await;
    assert_eq!(h.github.api_requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);
}

#[tokio::test]
async fn 跟隨301轉址的請求也計入每分鐘上限() {
    let h = create_with(|h| h.main.runs.lock().push(running_run()));
    h.drain().await;
    h.github.rename(REPO_NAME, "octo-org/sample-app-renamed");

    // 有 run 在跑的 repo 先送：E4 用舊網址收到 301，GitHubClient 照 Location 再送一次。
    h.fill_request_window().await;

    assert!(h.github.responses().iter().any(|(_, status)| *status == MOVED_PERMANENTLY));
    assert_eq!(h.github.api_requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);
}

// ── 寫入與通知 ────────────────────────────────────────────────────

#[tokio::test]
async fn 寫入notified失敗時之後再補上通知() {
    let running = running_run();
    let h = create_with(|h| h.main.runs.lock().push(running.clone()));
    h.drain().await;

    h.execute(
        "CREATE TRIGGER block_notified BEFORE INSERT ON notified BEGIN SELECT RAISE(ABORT, '測試注入的寫入失敗'); END;",
    );
    fake_data::complete(&running, "failure", h.clock.utc_now());
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    assert!(h.error_log_text().contains("測試注入的寫入失敗"));

    // run 與 ETag 已經寫進 DB：之後的回應是 304，也看不出「新的完成」；這筆通知要留著重試。
    h.execute("DROP TRIGGER block_notified;");
    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX, tuning::ACTIVE_REPO_INTERVAL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), ["失敗：octo-org/sample-app · CI #42"]);
    assert!(h.cache.contains(9001, 1, "failure").unwrap());
}

// ── 第 2 輪：一次性目標被移出排程之後 ─────────────────────────────

#[tokio::test]
async fn PR分支補抓排入後暫停再恢復仍會補抓() {
    let h = create_with(EngineHarness::arrange_open_pull_request_with_older_failure);
    h.step_until(|h| h.github.count(PULLS_PATH) == 1).await;
    assert_eq!(h.github.count(PR_SEED_PATH), 0);

    // 補抓已經排入、還沒送出時暫停：暫停移出所有目標，恢復後 E7 帶 ETag 只會回 304。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Auto));
    h.advance_in_steps(TimeSpan::from_hours(2), RETRY_STEP).await;

    // 每個 head sha 仍要補抓一次（spec §7.2），PR 分支的失敗才會被追蹤。
    assert_eq!(h.github.count(PR_SEED_PATH), 1);
    assert_eq!(h.last().summary.failing_count, 1);
}

#[tokio::test]
async fn PR分支補抓排入後重新啟動仍會補抓() {
    let h = create_with(EngineHarness::arrange_open_pull_request_with_older_failure);
    h.step_until(|h| h.github.count(PULLS_PATH) == 1).await;
    assert_eq!(h.github.count(PR_SEED_PATH), 0);

    h.restart().await;
    h.advance_in_steps(TimeSpan::from_hours(2), RETRY_STEP).await;

    assert_eq!(h.github.count(PR_SEED_PATH), 1);
    assert_eq!(h.last().summary.failing_count, 1);
}

#[tokio::test]
async fn stale首次檢查的E3之後暫停再恢復仍會送E4() {
    let h = create_with(|h| drop(h.arrange_stale_repo_with_recent_run()));
    h.step_until(|h| h.github.count(STALE_WORKFLOWS_PATH) == 1).await;
    assert_eq!(h.github.count(STALE_RUNS_PATH), 0);

    pause_and_resume(&h).await;

    // 有 workflow 才 E4、只做一次（spec §5.3、Q7）：被暫停打斷也要做完，10 天前的 run 讓它轉成監看。
    assert_eq!(h.github.count(STALE_RUNS_PATH), 1);
    assert!(h.repo_row(STALE_REPO_ID).monitored);
    assert!(listed_run_ids(&h).contains(&9201));
}

#[tokio::test]
async fn stale首次檢查的E3之後重新啟動仍會送E4() {
    let h = create_with(|h| drop(h.arrange_stale_repo_with_recent_run()));
    h.step_until(|h| h.github.count(STALE_WORKFLOWS_PATH) == 1).await;
    assert_eq!(h.github.count(STALE_RUNS_PATH), 0);

    h.restart().await;
    h.drain().await;

    assert_eq!(h.github.count(STALE_RUNS_PATH), 1);
    assert!(h.repo_row(STALE_REPO_ID).monitored);
    assert!(listed_run_ids(&h).contains(&9201));
}

#[tokio::test]
async fn 冷啟動時E3網路錯誤一次之後F5立即送E3與E4() {
    let h = create_with(|h| {
        h.main.runs.lock().push(recent_failure());
        h.github.override_times(WORKFLOWS_PATH, 1, |_, _| Err(TransportError::new("模擬的連線失敗")));
    });
    h.drain().await;
    assert_eq!(h.github.count(RUNS_PATH), 0);

    // F5 要刷新所有監看中 repo 的 runs（spec §6.6）；workflow 清單還沒查過時先補查。
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);
    assert_eq!(h.github.count(RUNS_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert_eq!(h.last().loading, LoadingProgress { completed: 1, total: 1 });
}

#[tokio::test]
async fn 冷啟動時E3遇到5xx之後以安靜間隔重試而不是等一小時() {
    let h = create_with(|h| {
        h.main.runs.lock().push(recent_failure());
        h.github.override_times(WORKFLOWS_PATH, 1, |github, _| Ok(github.error(BAD_GATEWAY, "Server Error", &[])));
    });
    h.drain().await;
    assert_eq!(h.github.count(RUNS_PATH), 0);

    // 還沒查過的 workflow 清單是一次性的前置檢查：重試沿用一次性目標的安靜間隔上限，不是 WORKFLOWS_REFRESH。
    h.advance(tuning::QUIET_MAX).await;

    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);
    assert_eq!(h.github.count(RUNS_PATH), 1);
    assert_eq!(h.last().summary.state, OverallState::Failure);
}

// ── 第 2 輪：每分鐘上限、5xx 角標 ────────────────────────────────

#[tokio::test]
async fn 視窗已滿時401換到新token的重送等節流器放行才送() {
    let h = create_with(|h| {
        h.main.runs.lock().push(yesterday_success());
        h.tokens.returns(&other_fake_token());
    });
    h.drain().await;

    // 視窗裡第 60 個請求收到 401，重新取得 token 換到另一把。
    let injected = reject_from_request(&h, tuning::MAX_REQUESTS_PER_MINUTE, 1);
    h.fill_request_window().await;

    // 任何 60 秒視窗內最多 60 個請求（spec §6.3），401 的重送也一樣。
    assert!(injected.load(Ordering::Relaxed));
    assert_eq!(h.github.api_requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);

    // 視窗空出來之後才用新 token 重送；之後照常輪詢，不再重取 token。
    h.advance(tuning::REQUEST_WINDOW).await;
    assert!(h.github.api_requests().len() > tuning::MAX_REQUESTS_PER_MINUTE);
    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert_eq!(last_authorization(&h), format!("Bearer {}", other_fake_token()));
    assert_eq!(h.tokens.calls(), 2);
}

#[tokio::test]
async fn 延後的401重送仍收到401時直接進入未登入() {
    let h = create_with(|h| {
        h.main.runs.lock().push(yesterday_success());
        h.tokens.returns(&other_fake_token()).returns(&third_fake_token());
    });
    h.drain().await;

    // 從視窗裡第 60 個請求起全部回 401：第 60 個換到新 token 但視窗已滿，之後用新 token 送出的也被拒。
    reject_from_request(&h, tuning::MAX_REQUESTS_PER_MINUTE, ALWAYS);
    h.fill_request_window().await;
    assert_eq!(h.github.api_requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);

    h.advance(tuning::REQUEST_WINDOW).await;

    // 新 token 的那一次重送仍 401：就是「重送仍 401」（spec §13.2 第 2 點），不再重取第三把、不再送。
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(banner_kind(&h), Some(BannerKind::Unauthorized));
    assert_eq!(h.tokens.calls(), 2);
    assert_eq!(h.github.api_requests().len(), tuning::MAX_REQUESTS_PER_MINUTE + 1);
    assert_eq!(last_authorization(&h), format!("Bearer {}", other_fake_token()));
}

#[tokio::test]
async fn 連續的5xx中間夾著4xx仍算連續並加角標() {
    let h = create_with_success();
    h.drain().await;
    h.github.override_error(PROBE_A_PATH, BAD_GATEWAY, "Server Error");
    h.github.override_error(RUNS_PATH, FORBIDDEN, "Organization access restricted");
    h.github.override_error(PULLS_PATH, BAD_GATEWAY, "Server Error");

    // 探測、runs、PR 清單依優先序各送一次，再全量刷新一次：探測又是 5xx（runs 在等權限重試，不提前）。
    h.engine().post(EngineCommand::RefreshAll);
    for _ in 0..3 {
        assert_eq!(h.step().await, 1);
    }

    h.engine().post(EngineCommand::RefreshAll);
    assert_eq!(h.step().await, 1);

    // 5xx、403、5xx、5xx：中間沒有 2xx 或 304，已經連續 3 個 5xx（spec §6.4）。
    let statuses: Vec<_> = h.github.responses().iter().map(|(_, status)| *status).collect();
    assert_eq!(statuses[statuses.len() - 4..], [BAD_GATEWAY, FORBIDDEN, BAD_GATEWAY, BAD_GATEWAY]);
    assert!(h.last().summary.issues.contains(ConnectionIssue::SERVER_ERRORS));
    assert_eq!(banner_kind(&h), Some(BannerKind::ServerErrors));
}

// ── 第 2 輪：補抓的問題標示 ───────────────────────────────────────

#[tokio::test]
async fn E5回403標示問題後再次成功就清掉() {
    let h = create_with(|h| forbid_actions(&h.github, SEED_PATH, 1));
    h.drain().await;
    assert_eq!(h.github.count(SEED_PATH), 1);
    assert!(problem_note(&h).contains(ACTIONS_READ_NOTE));

    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, RETRY_STEP).await;

    assert_eq!(h.github.count(SEED_PATH), 2);
    assert_eq!(h.repo_row(REPO_ID).problem_note, None);
}

#[tokio::test]
async fn PR分支補抓回403標示問題後再次成功就清掉() {
    let h = create_with(|h| h.main.runs.lock().push(success_an_hour_ago()));
    h.drain().await;
    open_pull_request(&h);
    let failure = pull_request_run("completed", Some("failure"), start() - TimeSpan::from_hours(2));
    h.main.older_runs.lock().push(failure);
    forbid_actions(&h.github, PR_SEED_PATH, 1);
    h.advance(tuning::PULL_LIST_TTL).await;
    assert_eq!(h.github.count(PR_SEED_PATH), 1);
    assert!(problem_note(&h).contains(ACTIONS_READ_NOTE));

    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, RETRY_STEP).await;

    assert_eq!(h.github.count(PR_SEED_PATH), 2);
    assert_eq!(h.repo_row(REPO_ID).problem_note, None);
    assert_eq!(h.last().summary.failing_count, 1);
}

// ── 第 2 輪：完成觀察與時間界線 ───────────────────────────────────

#[tokio::test]
async fn 開PR後第一次看到就已完成的失敗要通知一次() {
    let h = create_with(|h| h.main.runs.lock().push(success_an_hour_ago()));
    h.drain().await;

    // 安靜的 repo 上開了 PR，它的 CI 在下一次 E4 之前就跑完並失敗；本地的 PR 清單還沒有這個 PR。
    open_pull_request(&h);
    let failure = pull_request_run("completed", Some("failure"), start() + TimeSpan::from_secs(30));
    h.main.runs.lock().insert(0, failure.updated(start() + TimeSpan::from_mins(1)));
    h.advance(tuning::QUIET_MAX).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // pull_request 事件的 run 是因為 PR 才產生的：完成時它已經屬於 PR 分支的鍵（spec §9.1 N1），不是追蹤範圍的變動。
    assert_eq!(h.last().summary.failing_count, 1);
    assert_eq!(toast_titles(&h), ["失敗：octo-org/sample-app · CI #43"]);
    assert!(h.cache.contains(9010, 1, "failure").unwrap());
}

#[tokio::test]
async fn PR分支補抓回來的pull_request事件失敗在啟動之後就要通知() {
    let h = create_with(|h| h.main.runs.lock().push(success_an_hour_ago()));
    h.drain().await;

    // 執行中開了 PR；它的 pull_request run 在啟動之後失敗，而且早已被擠出 E4 第 1 頁，只有補抓看得到。
    open_pull_request(&h);
    let failure = pull_request_run("completed", Some("failure"), start() + TimeSpan::from_mins(3));
    h.main.older_runs.lock().push(failure.updated(start() + TimeSpan::from_mins(5)));
    h.advance(tuning::PULL_LIST_TTL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // 補抓結果照 §9.3 的界線（spec §7.2）：PR 早於這筆 run 存在，不是追蹤範圍的變動。
    assert_eq!(h.github.count(PR_SEED_PATH), 1);
    assert_eq!(toast_titles(&h), ["失敗：octo-org/sample-app · CI #43"]);
}

#[tokio::test]
async fn PR分支補抓回來的我觸發的成功照時間界線通知() {
    let h = create_with(|h| h.main.runs.lock().push(success_an_hour_ago()));
    h.drain().await;

    // 我在功能分支上 push 的 run 在啟動之後成功，早已被擠出 E4 第 1 頁；之後才開 PR，補抓才看到它。
    let success = fake_data::run(9010, 43, "completed", Some("success"), start() + TimeSpan::from_mins(3))
        .updated(start() + TimeSpan::from_mins(5))
        .branch("feature/login")
        .sha(FEATURE_SHA);
    h.main.older_runs.lock().push(success);
    h.advance(TimeSpan::from_mins(10)).await;
    open_pull_request(&h);
    h.advance(tuning::PULL_LIST_TTL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // N2 不限追蹤範圍（spec §9.1），只受 §9.3 的時間界線約束：補抓排入的時間不是它的界線。
    assert_eq!(h.github.count(PR_SEED_PATH), 1);
    assert_eq!(toast_titles(&h), ["成功：octo-org/sample-app · CI #43"]);
}

#[tokio::test]
async fn 已靜音的stale_repo取消靜音後靜音期間完成的失敗只記suppressed() {
    let h = create_with(|h| {
        h.main.set_pushed_at(start() - TimeSpan::from_days(200));
        h.cache.set_override(REPO_ID, MUTED).unwrap();
    });
    h.drain().await;
    assert_eq!(h.repo_row(REPO_ID).reason, SkipReason::Muted);
    assert!(!h.github.api_requests().iter().any(|path| path.starts_with("/repos/")));

    // 靜音期間排程 workflow 跑出一筆失敗；取消靜音後 repo 落在第 6 條，經由 stale 首次檢查才轉成監看。
    let failure = fake_data::run(9001, 42, "completed", Some("failure"), start() + TimeSpan::from_mins(3))
        .updated(start() + TimeSpan::from_mins(5))
        .event("schedule");
    h.main.runs.lock().push(failure);
    h.advance(TimeSpan::from_mins(10)).await;
    let unmuted_at = h.clock.utc_now();
    h.post_and_drain(unmute()).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // 因為你的操作才開始監看：界線是操作的時間（spec §9.3），靜音期間完成的只記 suppressed。
    assert!(h.repo_row(REPO_ID).monitored);
    assert_eq!(h.toasts(), []);
    assert!(h.cache.contains(9001, 1, "failure").unwrap());
    assert_eq!(h.cache.get_repo_states().unwrap()[&REPO_ID].baseline_t0, Some(unmuted_at));
    assert_eq!(h.last().summary.failing_count, 1);
}

// ── 第 2 輪：清單內容 ─────────────────────────────────────────────

#[tokio::test]
async fn 暫停自動更新前後主清單內容相同() {
    let stuck = stuck_feature_run();
    let h = create_with(|h| h.main.runs.lock().push(stuck.clone()));
    h.drain().await;

    // 這筆 run 被擠出第 1 頁，之後靠 E6 追蹤（spec §10.10 第 4 類）。
    push_off_first_page(&h, &stuck);
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    let before = listed_run_ids(&h);
    assert!(before.contains(&9100));

    // 暫停只停止週期性輪詢（spec §6.2、§10.3），不改變清單的內容與「N 筆執行」。
    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Paused));
    h.step().await;

    assert_eq!(listed_run_ids(&h), before);
}

// ── 第 2 輪：使用者操作與執行緒 ───────────────────────────────────

#[tokio::test]
async fn 使用者操作進行中輪詢進入未登入之後不再送API請求() {
    const FIRST_LOG_PATH: &str = "/repos/octo-org/sample-app/actions/jobs/7001/logs";
    const SECOND_LOG_PATH: &str = "/repos/octo-org/sample-app/actions/jobs/7002/logs";
    let h = create_with(|h| {
        h.main.runs.lock().push(recent_failure());
        let jobs = [fake_data::job(7001, "build", Some("failure")), fake_data::job(7002, "test", Some("failure"))];
        h.main.jobs.lock().insert(9001, jobs.into());
        h.main.logs.lock().insert(7001, fake_data::log_lines("build", 5));
        h.main.logs.lock().insert(7002, fake_data::log_lines("test", 5));
    });
    h.drain().await;
    let hold = h.github.hold_path(FIRST_LOG_PATH);

    // 探測的間隔剛好等於 HTTP_TIMEOUT：先走到只差 1 秒才開始複製，被擋住的請求才不會先逾時
    // （C# 的假 GitHub 不理會逾時，可以在擋住之後才一次推進整個間隔）。
    h.advance_clock(tuning::PROBE_INTERVAL - tuning::ENGINE_TICK).await;
    let copy = spawn_copy(&h);
    hold.seen().await;

    // 同一時間輪詢收到 401，重新取得 token 拿回同一個值：進入未登入（spec §13.2 第 2 點）。
    h.tokens.returns(FAKE_TOKEN);
    h.github.override_times(PROBE_A_PATH, 1, |github, _| Ok(github.error(UNAUTHORIZED, "Bad credentials", &[])));
    h.advance_clock(tuning::ENGINE_TICK).await;
    assert_eq!(h.step().await, 1);
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);

    hold.release();
    let result = copy.await.unwrap().unwrap();

    // 未登入之後不再用被拒的 token 送任何請求；已經拿到的 log 照常回給你。
    assert!(!sent(&h, SECOND_LOG_PATH));
    assert!(result.success, "{}", result.message);
    assert_eq!(result.message, "已複製 1 個失敗 job 的 log；1 個拿不到");
    assert!(result.text.unwrap().contains("尚未登入 GitHub。"));
}

/// App 的做法：引擎的執行環境跑在自己的執行緒上，UI 執行緒只把 `start` 交過去。
#[test]
fn StartAsync在背景執行緒上讀DB並發布第一份快照() {
    /// 背景工作的保險上限；正常情況下等待的條件都會立刻成立，不靠時間流逝。
    const GUARD: Duration = Duration::from_secs(30);
    let (give_token, pending) = oneshot::channel();
    let h = EngineHarness::create_without_token(|h| {
        h.tokens.waits(async { Ok(pending.await.expect("the test gives a token")) });
    });
    let (publish, published) = mpsc::channel();
    h.engine().on_snapshot(move |_| {
        // 斷言之後的快照沒有人收。
        let _ = publish.send(thread::current().id());
    });

    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let handle = runtime.handle().clone();
    let (stop, stopped) = oneshot::channel::<()>();
    let background = thread::spawn(move || runtime.block_on(stopped));

    let engine = h.engine();
    let (report, reported) = mpsc::channel();
    handle.spawn(async move { report.send(engine.start(&Cancel::none()).await).unwrap() });

    // 讀 DB、組第一份快照都不能卡住呼叫端（spec §3.1）；事件一律在引擎的執行緒觸發，而且不等 token。
    let snapshot_thread = published.recv_timeout(GUARD).unwrap();
    assert_eq!(snapshot_thread, background.thread().id());
    assert!(reported.try_recv().is_err());

    give_token.send(stored_token()).unwrap();
    reported.recv_timeout(GUARD).unwrap().unwrap();

    let engine = h.engine();
    let (report, disposed) = mpsc::channel();
    handle.spawn(async move {
        engine.dispose().await;
        report.send(()).unwrap();
    });
    disposed.recv_timeout(GUARD).unwrap();
    stop.send(()).unwrap();
    background.join().unwrap().unwrap();
}

// ── 第 3 輪：等錯誤重試的目標不提前送 ─────────────────────────────

#[tokio::test]
async fn E4回403等重試時切換固定刷新秒數不提前重送() {
    let h = create_with_success();
    h.drain().await;
    forbid_actions(&h.github, RUNS_PATH, ALWAYS);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(problem_note(&h).contains(ACTIONS_READ_NOTE));
    let runs = h.github.count(RUNS_PATH);

    // 固定秒數只換掉正常的間隔；等權限重試的 E4 仍是每 PERMISSION_RETRY_INTERVAL 一次（spec §6.1、§6.4 第 3 列）。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Minute1)).await;
    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL - RETRY_STEP, RETRY_STEP).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);

    h.advance_in_steps(RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
}

#[tokio::test]
async fn E4回404等重試時切換固定刷新秒數不提前重送() {
    let h = create_with_success();
    h.drain().await;
    h.github.override_error(RUNS_PATH, NOT_FOUND, "Not Found");
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(problem_note(&h).contains(ACTIONS_NOT_FOUND_NOTE));
    let runs = h.github.count(RUNS_PATH);

    // 完整重抓確認之後改成每 NOT_FOUND_RETRY_INTERVAL 重試一次（spec §5.4），不跟著固定秒數提前。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Seconds30)).await;
    h.advance_in_steps(tuning::NOT_FOUND_RETRY_INTERVAL - RETRY_STEP, RETRY_STEP).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);

    h.advance_in_steps(RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
}

#[tokio::test]
async fn E5回403等重試時暫停再恢復或靜音再取消靜音都不提前重送() {
    let h = create_with(|h| forbid_actions(&h.github, SEED_PATH, ALWAYS));
    h.drain().await;
    assert_eq!(h.github.count(SEED_PATH), 1);
    assert!(problem_note(&h).contains(ACTIONS_READ_NOTE));

    pause_and_resume(&h).await;
    assert_eq!(h.github.count(SEED_PATH), 1);

    mute_and_unmute(&h).await;
    assert_eq!(h.github.count(SEED_PATH), 1);

    // 被移出排程之後照重試間隔排回去：從上一次送出起算 PERMISSION_RETRY_INTERVAL 才再試（spec §6.1 錯誤狀態的目標）。
    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL - RETRY_STEP, RETRY_STEP).await;
    assert_eq!(h.github.count(SEED_PATH), 1);
    h.advance_in_steps(RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.github.count(SEED_PATH), 2);
}

#[tokio::test]
async fn E6回403等重試時暫停再恢復不提前重送() {
    let h = create_with_forbidden_run_detail().await;

    pause_and_resume(&h).await;

    // 恢復時排回去的 E6 從上一次送出起算重試間隔，不是一般的 E6 間隔（spec §6.1）。
    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL - RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 1);
    h.advance_in_steps(RETRY_STEP * 3.0, RETRY_STEP).await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 2);
}

#[tokio::test]
async fn E6回403等重試時標記完成時通知我不提前重送() {
    let h = create_with_forbidden_run_detail().await;

    h.post_and_drain(EngineCommand::SetWatched { run_id: 9100, watched: true }).await;
    assert!(h.last().watched_run_ids.contains(&9100));

    // 被標記的 run 改用所屬 repo 的間隔，但等權限重試的 E6 仍照重試間隔（spec §6.1）。
    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL - RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 1);
    h.advance_in_steps(RETRY_STEP * 3.0, RETRY_STEP).await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 2);
}

// ── 第 3 輪：重新檢查 ─────────────────────────────────────────────

#[tokio::test]
async fn 已登入時重新檢查遇到user回5xx只送一次且照常輪詢() {
    let h = create_with(|h| h.main.runs.lock().push(running_run()));
    h.drain().await;
    assert_eq!(h.last().auth, AuthStatus::Ok);
    let users = h.github.count("/user");
    let runs = h.github.count(RUNS_PATH);

    // 「重新檢查」拿回同一把 token，這次 E1 遇到 5xx。
    h.tokens.returns(FAKE_TOKEN);
    h.github.override_error("/user", BAD_GATEWAY, "Server Error");
    h.engine().post(EngineCommand::RecheckAuth);
    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX, tuning::ACTIVE_REPO_INTERVAL).await;

    // 手動按才送的單一請求，不會變成連續重試（spec §13.2 第 3 點）；其他目標照常輪詢（spec §6.4 單一目標的錯誤）。
    assert_eq!(h.github.count("/user"), users + 1);
    let polled = h.github.count(RUNS_PATH) - runs;
    assert!(polled > 1, "E4 只送了 {polled} 次");
    assert_eq!(h.last().auth, AuthStatus::Ok);
}

// ── 第 3 輪：404 的權限提示 ───────────────────────────────────────

#[tokio::test]
async fn 完整重抓時已經不在清單的repo回404不標示Actions權限問題() {
    let h = create_with_success();
    h.drain().await;

    // repo 被刪除：清單看不到它，E4 回 404。
    h.main.set_listed(false);
    h.github.override_error(RUNS_PATH, NOT_FOUND, "Not Found");
    h.post_and_drain(EngineCommand::RefreshAll).await;

    // 第一輪不見只是還沒確認（spec §5.4 連續兩輪才算）；權限提示只屬於「id 還在、名稱沒變」的情況。
    assert_eq!(h.cache.get_repo_states().unwrap()[&REPO_ID].missing_rounds, 1);
    assert!(!problem_note(&h).contains(ACTIONS_NOT_FOUND_NOTE));

    // 也不會立刻重送 E4 或再重抓清單：照 NOT_FOUND_RETRY_INTERVAL 等下一次。
    let runs = h.github.count(RUNS_PATH);
    let lists = h.github.count(LIST_A_PATH);
    h.advance_in_steps(tuning::QUIET_MAX, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);
    assert_eq!(h.github.count(LIST_A_PATH), lists);

    // 第二輪仍不見就移除；過程中從來沒有顯示權限提示。
    h.advance_in_steps(tuning::REPO_LIST_REFRESH, RETRY_STEP).await;
    assert!(!h.last().repos.iter().any(|row| row.repo.id == REPO_ID));
    let snapshots = h.snapshots();
    let mut notes =
        snapshots.iter().flat_map(|snapshot| snapshot.repos.iter()).filter_map(|row| row.problem_note.as_deref());
    assert!(!notes.any(|note| note.contains(ACTIONS_NOT_FOUND_NOTE)));
}

#[tokio::test]
async fn 清單分頁中途失敗的那一輪不把E4的404標成Actions權限問題() {
    let h = create_with_success();
    h.drain().await;
    h.github.override_error(RUNS_PATH, NOT_FOUND, "Not Found");
    h.github.override_times(LIST_A_PATH, 1, |github, _| Ok(github.error(BAD_GATEWAY, "Server Error", &[])));

    h.post_and_drain(EngineCommand::RefreshAll).await;

    // 這一輪的分頁失敗、沒看到這個 id：還不知道它在不在，不算消失，也不能說是權限問題（spec §5.4）。
    assert!(h.github.responses().contains(&(LIST_A_PATH.to_owned(), BAD_GATEWAY)));
    assert_eq!(h.cache.get_repo_states().unwrap()[&REPO_ID].missing_rounds, 0);
    assert!(!problem_note(&h).contains(ACTIONS_NOT_FOUND_NOTE));
}

// ── 第 3 輪：無法更新的起算點 ─────────────────────────────────────

#[tokio::test]
async fn 執行中才取消靜音的repo從開始監看時起算無法更新() {
    let h = create_with(|h| h.cache.set_override(REPO_ID, MUTED).unwrap());
    h.drain().await;
    h.advance(tuning::STALE_DATA_THRESHOLD * 2.0).await;

    // 程式已經執行 2 小時才取消靜音；之後 workflow 清單一直回 5xx。
    h.github.override_error(WORKFLOWS_PATH, BAD_GATEWAY, "Server Error");
    h.post_and_drain(unmute()).await;
    assert!(h.repo_row(REPO_ID).monitored);

    // 剛開始監看，還沒有機會更新，不是「超過 1 小時沒有任何成功回應」（spec §7.3）。
    assert_eq!(h.last().summary.stale_repo_count, 0);
    assert_eq!(h.last().tray_issue_line, None);
    h.advance_in_steps(tuning::STALE_DATA_THRESHOLD - RETRY_STEP, RETRY_STEP).await;
    assert_eq!(h.last().summary.stale_repo_count, 0);

    // 開始監看之後超過 1 小時仍沒有任何成功回應，才列入無法更新。
    h.advance_in_steps(RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.last().summary.stale_repo_count, 1);
    assert_eq!(h.last().tray_issue_line.as_deref(), Some("1 個 repo 無法更新"));
}

// ── 第 3 輪：執行中損毀而改名失敗 ─────────────────────────────────

/// 改名失敗靠 Windows 的檔案共用規則（開著的檔案沒有允許刪除就不能改名），所以只在 Windows 上執行。
#[cfg(windows)]
#[tokio::test]
async fn 執行中cache_db損毀而改名失敗時退避重試且照常發布快照() {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;

    /// FILE_SHARE_READ | FILE_SHARE_WRITE，沒有 FILE_SHARE_DELETE。
    const SHARE_READ_WRITE: u32 = 3;
    let h = create_with_success();
    h.drain().await;
    h.corrupt_table("workflows");

    // 另一個程式開著 cache.db（沒有允許刪除），改名一定失敗。
    let opened = OpenOptions::new().read(true).share_mode(SHARE_READ_WRITE).open(h.database_path()).unwrap();

    // E4 第 1 頁多了一筆 run：寫入後重新讀這個 repo 的資料（含 workflows 表）時遇到損毀。
    let run = fake_data::run(9002, 43, "completed", Some("success"), start() + TimeSpan::from_mins(1));
    h.main.runs.lock().insert(0, run.updated(start() + TimeSpan::from_mins(2)));
    h.advance(tuning::QUIET_MAX).await;
    assert_eq!(logged(&h, "重建快取資料庫"), 1);
    assert_eq!(banner_kind(&h), Some(BannerKind::UnexpectedError));

    // 退避期間不重試改名、不重讀 DB：每一步照樣發布快照（沿用上一份的內容），error.log 不再增加。
    let log = h.error_log_text();
    let published = h.snapshots().len();
    for _ in 0..IDLE_STEPS {
        assert_eq!(h.step().await, 0);
    }

    assert_eq!(h.error_log_text(), log);
    assert_eq!(h.snapshots().len(), published + IDLE_STEPS);
    assert_eq!(banner_kind(&h), Some(BannerKind::UnexpectedError));
    drop(opened);

    // 檔案放開之後，下一次重試就改名重建並重新抓取（spec §15）。
    h.advance(tuning::REPO_ERROR_BACKOFF_MAX).await;

    assert_eq!(banner_kind(&h), Some(BannerKind::DatabaseRecovered));
    assert_eq!(backup_count(&h), 1);
    assert!(listed_run_ids(&h).contains(&9002));
}

// ── 第 4 輪：404 的補抓也照重試間隔 ───────────────────────────────

#[tokio::test]
async fn E5回404後暫停再恢復或靜音再取消靜音不提前重送() {
    let h = create_with(|h| h.github.override_error(SEED_PATH, NOT_FOUND, "Not Found"));
    h.drain().await;
    assert_eq!(h.github.count(SEED_PATH), 1);

    pause_and_resume(&h).await;
    assert_eq!(h.github.count(SEED_PATH), 1);

    mute_and_unmute(&h).await;
    assert_eq!(h.github.count(SEED_PATH), 1);

    // 錯誤狀態的目標從上一次送出起算 NOT_FOUND_RETRY_INTERVAL 才再試（spec §6.1），被移出排程再排回去也一樣。
    h.advance_in_steps(tuning::NOT_FOUND_RETRY_INTERVAL - RETRY_STEP, RETRY_STEP).await;
    assert_eq!(h.github.count(SEED_PATH), 1);
    h.advance_in_steps(RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.github.count(SEED_PATH), 2);
}

#[tokio::test]
async fn PR分支補抓回404後暫停再恢復不提前重送() {
    let h = create_with(|h| {
        h.arrange_open_pull_request_with_older_failure();
        h.github.override_error(PR_SEED_PATH, NOT_FOUND, "Not Found");
    });
    h.drain().await;
    assert_eq!(h.github.count(PR_SEED_PATH), 1);

    // 恢復時 E7 回 304 會重新挑補抓對象：等 404 重試的補抓不能因此立即重送。
    pause_and_resume(&h).await;
    assert_eq!(h.github.count(PR_SEED_PATH), 1);

    h.advance_in_steps(tuning::NOT_FOUND_RETRY_INTERVAL - RETRY_STEP, RETRY_STEP).await;
    assert_eq!(h.github.count(PR_SEED_PATH), 1);
    h.advance_in_steps(RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.github.count(PR_SEED_PATH), 2);
}

// ── 第 4 輪：未登入時的重新檢查 ───────────────────────────────────

#[tokio::test]
async fn 未登入時重新檢查遇到user回5xx只送一次() {
    let h = create_with(|h| {
        h.tokens.returns(&other_fake_token());
        h.github.override_error("/user", UNAUTHORIZED, "Bad credentials");
    });
    assert_eq!(h.step().await, 2);
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);

    // 「重新檢查」拿回的仍是被拒的那一把（之後每 AUTH_RECHECK_INTERVAL 的重新檢查也一樣），這次 E1 遇到 5xx。
    let observed = TimeSpan::from_mins(30);
    for _ in 0..=(observed / tuning::AUTH_RECHECK_INTERVAL) as usize {
        h.tokens.returns(&other_fake_token());
    }

    h.github.remove_overrides("/user");
    h.github.override_error("/user", BAD_GATEWAY, "Server Error");
    h.engine().post(EngineCommand::RecheckAuth);
    h.advance_in_steps(observed, tuning::OFFLINE_PROBE_INITIAL).await;

    // 手動按才送的單一請求，不會變成用被拒的 token 連續重試（spec §13.2 第 3 點）；仍是未登入。
    assert_eq!(h.github.count("/user"), 3);
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
}

#[tokio::test]
async fn 未登入時換到的新token驗證遇到5xx後再按重新檢查仍會重試到驗證成功() {
    let h = create_with(|h| {
        h.tokens.returns(&other_fake_token());
        h.github.override_error("/user", UNAUTHORIZED, "Bad credentials");
    });
    assert_eq!(h.step().await, 2);
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);

    // 重新檢查換到新的 token，它的 E1 遇到 5xx：新 token 要記住「還沒驗證」、退避後再送（handoff Task 10）。
    h.github.remove_overrides("/user");
    h.github.override_error("/user", BAD_GATEWAY, "Server Error");
    h.tokens.returns(&third_fake_token()).returns(&third_fake_token());
    h.engine().post(EngineCommand::RecheckAuth);
    assert_eq!(h.step().await, 1);

    // 驗證還沒成功時又按一次「重新檢查」，拿回同一把新 token：它不是被拒的那一把，仍要驗證到成功為止。
    h.engine().post(EngineCommand::RecheckAuth);
    assert_eq!(h.step().await, 1);
    h.github.remove_overrides("/user");
    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX, tuning::OFFLINE_PROBE_INITIAL).await;

    assert_eq!(h.last().auth, AuthStatus::Ok);
    let requests = h.github.requests();
    let last_user = requests.iter().rfind(|request| request.url.path() == "/user").unwrap();
    assert_eq!(last_user.header("Authorization"), Some(format!("Bearer {}", third_fake_token()).as_str()));
}

#[tokio::test]
async fn 未登入時重新檢查拿回同一把token而E1成功就恢復輪詢() {
    let h = create_with(|h| {
        h.main.runs.lock().push(yesterday_success());
        h.tokens.returns(&other_fake_token());
        h.github.override_times("/user", 2, |github, _| Ok(github.error(UNAUTHORIZED, "Bad credentials", &[])));
    });
    assert_eq!(h.step().await, 2);
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);

    // 例如你在 GitHub 上重新授權了同一把 token：重新檢查的那一次 E1 成功就恢復輪詢（spec §13.2 第 3 點）。
    h.tokens.returns(&other_fake_token());
    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert_eq!(h.github.count("/user"), 3);
    assert!(sent(&h, RUNS_PATH));
}

// ── 第 4 輪：錯誤退避與刷新模式 ───────────────────────────────────

#[tokio::test]
async fn E4持續5xx退避中切換固定刷新秒數不重設退避() {
    let h = create_with_success();
    h.drain().await;
    h.github.override_error(RUNS_PATH, BAD_GATEWAY, "Server Error");

    // 安靜的 repo 每 QUIET_MAX 一次；這一次 5xx 之後退避到 REPO_ERROR_BACKOFF_MAX（spec §6.4）。
    h.advance(tuning::QUIET_MAX).await;
    let runs = h.github.count(RUNS_PATH);
    let responses = h.github.responses();
    assert_eq!(responses.iter().rfind(|(path, _)| path == RUNS_PATH).unwrap().1, BAD_GATEWAY);

    // 剛送出就切到固定 1 分：只換掉正常的間隔，退避等級不變；成功一次才恢復正常間隔（spec §6.4）。
    let step = tuning::ACTIVE_REPO_INTERVAL;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Minute1)).await;
    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX - step, step).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);

    h.advance_in_steps(step * 2.0, step).await;
    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
}

#[tokio::test]
async fn E6持續5xx退避中標記完成時通知我不重設退避() {
    let stuck = stuck_feature_run();
    let h = create_with(|h| h.main.runs.lock().push(stuck.clone()));
    h.drain().await;

    // 這筆 run 被擠出第 1 頁、改由 E6 以 QUIET_MAX 追蹤；E6 一律回 5xx，第一次送出之後退避到 REPO_ERROR_BACKOFF_MAX。
    let step = tuning::ACTIVE_REPO_INTERVAL;
    push_off_first_page(&h, &stuck);
    h.github.override_error(RUN_DETAIL_PATH, BAD_GATEWAY, "Server Error");
    h.advance(step).await;
    h.advance_in_steps(tuning::QUIET_MAX, step).await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 1);

    // 剛送出就標記「完成時通知我」：改用所屬 repo 的間隔，但退避中的不短於退避後的間隔（spec §6.4）。
    h.post_and_drain(EngineCommand::SetWatched { run_id: 9100, watched: true }).await;
    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX - step, step).await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 1);

    h.advance_in_steps(step * 2.0, step).await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 2);
}

// ── 第 4 輪：無法更新用單調時鐘 ───────────────────────────────────

#[tokio::test]
async fn 系統時間往回調之後一直失敗的repo仍在1小時後列入無法更新() {
    let h = create_with_success();
    h.drain().await;
    for path in [RUNS_PATH, PULLS_PATH, WORKFLOWS_PATH, SEED_PATH] {
        h.github.override_error(path, BAD_GATEWAY, "Server Error");
    }

    // 只把牆鐘往回調一天；之後這個 repo 的每個請求都失敗。
    h.clock.set_utc_now(h.clock.utc_now() - TimeSpan::from_days(1));
    h.advance_in_steps(tuning::STALE_DATA_THRESHOLD * 2.0, RETRY_STEP).await;

    // 「超過 1 小時沒有任何成功回應」看的是本機經過的時間（spec §7.3），不受系統時間調整影響（spec §15）。
    assert_eq!(h.last().summary.stale_repo_count, 1);
    assert!(h.last().tray_issue_line.as_ref().unwrap().contains("1 個 repo 無法更新"));
}

#[tokio::test]
async fn 系統時間往前調時正常更新的repo不算無法更新() {
    let h = create_with(|h| h.main.runs.lock().push(running_run()));
    h.drain().await;
    h.advance_in_steps(tuning::STALE_DATA_THRESHOLD + RETRY_STEP, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.last().summary.stale_repo_count, 0);
    assert_eq!(h.last().summary.pending_count, 1);

    // 只把牆鐘往前調 2 小時：這一步沒有送出任何請求，判定結果不能因此改變（spec §15）。
    h.clock.set_utc_now(h.clock.utc_now() + tuning::STALE_DATA_THRESHOLD * 2.0);
    assert_eq!(h.step().await, 0);

    assert_eq!(h.last().summary.stale_repo_count, 0);
    assert_eq!(h.last().summary.pending_count, 1);
    assert_eq!(h.last().tray_issue_line, None);
}

// ── 第 4 輪：暫停模式 ─────────────────────────────────────────────

#[tokio::test]
async fn 以暫停模式啟動後恢復時立即完整重抓() {
    let h = create_with(|h| h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused));
    h.drain().await;
    assert_eq!(h.github.count(LIST_A_PATH), 0);

    h.advance(RETRY_STEP).await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;

    // 這次執行還沒做過啟動時的完整重抓：恢復時補做（spec §5.3），之後每 REPO_LIST_REFRESH 一次。
    assert_eq!(h.github.count(LIST_A_PATH), 1);
    h.advance_in_steps(tuning::REPO_LIST_REFRESH - RETRY_STEP, RETRY_STEP).await;
    assert_eq!(h.github.count(LIST_A_PATH), 1);
    h.advance_in_steps(RETRY_STEP * 2.0, RETRY_STEP).await;
    assert_eq!(h.github.count(LIST_A_PATH), 2);
}

#[tokio::test]
async fn 暫停模式下E4和E7回403超過重試間隔後F5各送一次() {
    let h = create_with_success();
    h.drain().await;
    forbid_actions(&h.github, RUNS_PATH, 1);
    forbid_pulls(&h.github, 1);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(problem_note(&h).contains(ACTIONS_READ_NOTE));
    assert!(problem_note(&h).contains(PULLS_NOTE));
    let runs = h.github.count(RUNS_PATH);
    let pulls = h.github.count(PULLS_PATH);

    // 你修好權限之後切成暫停：重試間隔內按 F5 仍不提前送（spec §6.1）。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);
    assert_eq!(h.github.count(PULLS_PATH), pulls);

    // 超過重試間隔之後：暫停時 F5 是唯一的刷新方式（spec §6.2、§6.6），E4 與 E7 各送一次，問題標示跟著清掉。
    h.advance(tuning::PERMISSION_RETRY_INTERVAL + RETRY_STEP).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
    assert_eq!(h.github.count(PULLS_PATH), pulls + 1);
    assert_eq!(h.repo_row(REPO_ID).problem_note, None);
}

#[tokio::test]
async fn 暫停模式下第一次E3回403超過重試間隔後F5再送E3並接著送E4() {
    let h = create_with(|h| {
        h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused);
        forbid_actions(&h.github, WORKFLOWS_PATH, 1);
    });
    h.drain().await;

    // 暫停模式下按 F5 才發現這個 repo；第一次 E3 回權限不足，有 workflow 才 E4，所以 E4 也還沒送。
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 1);
    assert!(problem_note(&h).contains(ACTIONS_READ_NOTE));

    // 重試間隔內按 F5 不提前送（spec §6.1）。
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 1);

    // 超過重試間隔之後的 F5 再送 E3，查到 workflow 就接著送 E4（spec §6.2、§6.6、§5.3）。
    h.advance(tuning::PERMISSION_RETRY_INTERVAL + RETRY_STEP).await;
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);
    assert_eq!(h.github.count(RUNS_PATH), 1);
    assert_eq!(h.repo_row(REPO_ID).problem_note, None);
}

// ── 第 4 輪：時間界線 ─────────────────────────────────────────────

#[tokio::test]
async fn 執行中重建資料庫後損毀那一步完成的追蹤失敗通知一次且重建前通知過的不重發() {
    let running = running_run();
    let h = create_with(|h| {
        let lint = fake_data::workflow_of(LINT_WORKFLOW_ID, LINT_WORKFLOW_NAME, LINT_WORKFLOW_PATH, REPO_NAME);
        h.main.workflows.lock().push(lint);
        h.main.runs.lock().push(running.clone());
    });
    h.drain().await;

    // 啟動之後 Lint 失敗：通知一次（spec §9.1 N1）。
    let lint_failure = fake_data::run(9002, 7, "completed", Some("failure"), start() + TimeSpan::from_secs(5))
        .updated(start() + TimeSpan::from_secs(10))
        .workflow_id(LINT_WORKFLOW_ID)
        .name(Some(LINT_WORKFLOW_NAME));
    h.main.runs.lock().insert(0, lint_failure);
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;
    let lint_title = "失敗：octo-org/sample-app · Lint #7";
    assert_eq!(toast_titles(&h), [lint_title]);
    h.engine().post(EngineCommand::ToastDismissed);

    // run_attempts 表損毀；同時 CI 失敗：寫入這次完成時才讀到損毀，改名重建後重新抓取。
    h.corrupt_table("run_attempts");
    fake_data::complete(&running, "failure", h.clock.utc_now());
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;
    assert_eq!(backup_count(&h), 1);

    // 界線仍是程式啟動時間（spec §9.3、§14.3）：損毀那一步完成的 CI 失敗照常通知一次；
    // 重建前已經通知過的 Lint 失敗不再通知（notified 跟著清空了，靠這次執行記下的去重鍵）。
    assert_eq!(toast_titles(&h), [lint_title, "失敗：octo-org/sample-app · CI #42"]);
    assert!(h.cache.contains(9001, 1, "failure").unwrap());
}

#[tokio::test]
async fn 改用另一個帳號之前完成的失敗不通知改了之後才完成的照常通知() {
    const BOB_REPO_ID: i64 = 2050;
    const BOB_REPO: &str = "bob/tool";
    const BOB_RUNS_PATH: &str = "/repos/bob/tool/actions/runs?per_page=30";
    let failure = |id, number, created, updated| {
        fake_data::run(id, number, "completed", Some("failure"), created)
            .updated(updated)
            .in_repo(BOB_REPO_ID, BOB_REPO)
            .actor(BOB_ID, BOB_LOGIN)
    };
    let h = create_with_success();
    h.drain().await;
    h.advance(TimeSpan::from_hours(3)).await;

    // 設定改成 PAT，貼上的是另一個帳號 bob 的 token；bob 的 repo 在改設定之前 2 小時就失敗了。
    let failed_at = start() + TimeSpan::from_hours(1);
    let bob = h.github.add_repo(fake_data::repo(BOB_REPO_ID, BOB_REPO, Some(failed_at)).owner(BOB_ID, "User"));
    bob.runs.lock().push(failure(9501, 3, failed_at, failed_at + TimeSpan::from_mins(2)));
    h.github.set_user(fake_data::user_of(BOB_ID, BOB_LOGIN));
    h.tokens.returns_from(&other_fake_token(), TokenSource::Pat);
    let changed_at = h.clock.utc_now();
    h.save_settings(|settings| settings.auth_mode = AuthMode::Pat);
    h.drain().await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // 換了帳號是因為你改了設定才開始監看（spec §9.3）：新帳號的 repo 以那個時間為界線，之前完成的只記 suppressed。
    assert_eq!(h.cache.get_account().unwrap().map(|account| account.user_id), Some(BOB_ID));
    assert!(sent(&h, BOB_RUNS_PATH));
    assert!(h.repo_row(BOB_REPO_ID).monitored);
    assert_eq!(h.toasts(), []);
    assert!(h.cache.contains(9501, 1, "failure").unwrap());
    assert_eq!(h.cache.get_repo_states().unwrap()[&BOB_REPO_ID].baseline_t0, Some(changed_at));

    // 改了之後才完成的失敗照常通知。
    let next = failure(9502, 4, changed_at + TimeSpan::from_secs(30), changed_at + TimeSpan::from_mins(1));
    bob.runs.lock().insert(0, next);
    h.advance(tuning::QUIET_MAX).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), ["失敗：bob/tool · CI #4"]);
}

// ── 輔助：情境 ────────────────────────────────────────────────────

fn create_with(arrange: impl FnOnce(&EngineHarness)) -> EngineHarness {
    EngineHarness::create(arrange)
}

/// 預設 repo 有一筆昨天成功的 run（9001）。
fn create_with_success() -> EngineHarness {
    create_with(|h| h.main.runs.lock().push(yesterday_success()))
}

/// 冷啟動後 [`stuck_feature_run`] 被擠出第 1 頁、改由 E6 追蹤；E6 一律回權限不足，第一次送出之後就在等權限重試。
async fn create_with_forbidden_run_detail() -> EngineHarness {
    let stuck = stuck_feature_run();
    let h = create_with(|h| h.main.runs.lock().push(stuck.clone()));
    h.drain().await;
    push_off_first_page(&h, &stuck);
    forbid_actions(&h.github, RUN_DETAIL_PATH, ALWAYS);
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    h.advance_in_steps(tuning::QUIET_MAX, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 1);
    assert!(problem_note(&h).contains(ACTIONS_READ_NOTE));
    h
}

/// 第三把假 token：由 [`FAKE_TOKEN`] 改幾個字元而來，格式相同。
pub(super) fn third_fake_token() -> String {
    FAKE_TOKEN.replace('0', "2")
}

fn stored_token() -> TokenResult {
    TokenResult { token: Some(FAKE_TOKEN.to_owned()), source: TokenSource::GhStored, problem: None }
}

fn yesterday_success() -> Item {
    fake_data::run(9001, 42, "completed", Some("success"), start() - TimeSpan::from_days(1))
}

fn success_an_hour_ago() -> Item {
    fake_data::run(9001, 42, "completed", Some("success"), start() - TimeSpan::from_hours(1))
}

/// 半小時前開始、20 分鐘前失敗。
fn recent_failure() -> Item {
    fake_data::run(9001, 42, "completed", Some("failure"), start() - TimeSpan::from_mins(30))
        .updated(start() - TimeSpan::from_mins(20))
}

/// 一分鐘前開始、還在跑。
fn running_run() -> Item {
    fake_data::run(9001, 42, "in_progress", None, start() - TimeSpan::from_mins(1)).updated(start())
}

/// PR 17 的 pull_request 事件 run（9010）。
fn pull_request_run(status: &str, conclusion: Option<&str>, created: DateTimeOffset) -> Item {
    fake_data::run(9010, 43, status, conclusion, created)
        .branch("feature/login")
        .sha(FEATURE_SHA)
        .event("pull_request")
        .pull_requests(&[17])
}

fn open_pull_request(h: &EngineHarness) {
    h.main.pulls.lock().push(fake_data::pull(17, "feature/login", FEATURE_SHA));
}

/// 預設 repo 唯一的 run 被擠出 E4 第 1 頁，E6 仍查得到。
fn push_off_first_page(h: &EngineHarness, run: &Item) {
    h.main.runs.lock().clear();
    h.main.older_runs.lock().push(run.clone());
}

/// 這個路徑的請求送出的那一刻，`run` 才失敗；`at` 是失敗的時間，沒有指定時是現在。
fn complete_when_requested(h: &EngineHarness, path: &'static str, run: &Item, at: Option<DateTimeOffset>) {
    let (run, clock) = (run.clone(), h.clock.clone());
    h.github.on_request(move |request| {
        if request.url.path_and_query() == path {
            fake_data::complete(&run, "failure", at.unwrap_or_else(|| clock.utc_now()));
        }
    });
}

/// E3～E6 的路徑回權限不足，最多 `times` 次。
fn forbid_actions(github: &FakeGitHub, path: &str, times: usize) {
    github.override_times(path, times, |github, _| {
        let needed = [("X-Accepted-GitHub-Permissions", "actions=read")];
        Ok(github.error(FORBIDDEN, "Resource not accessible by integration", &needed))
    });
}

/// E7 回權限不足，最多 `times` 次。
fn forbid_pulls(github: &FakeGitHub, times: usize) {
    github.override_times(PULLS_PATH, times, |github, _| {
        let needed = [("X-Accepted-GitHub-Permissions", "pull_requests=read")];
        Ok(github.error(FORBIDDEN, "Resource not accessible by personal access token", &needed))
    });
}

/// 從第 `first` 個 api.github.com 請求起回 401，最多 `times` 個；回傳有沒有發生過。
pub(super) fn reject_from_request(h: &EngineHarness, first: usize, times: usize) -> Arc<AtomicBool> {
    let rejected = Arc::new(AtomicBool::new(false));
    let (flag, github) = (rejected.clone(), Arc::downgrade(&h.github));
    let last = first.saturating_add(times);
    h.github.on_request(move |request| {
        let github = github.upgrade().expect("the fake is alive while it is used");
        let number = github.api_requests().len();
        if request.url.host() == API_HOST && (first..last).contains(&number) {
            flag.store(true, Ordering::Relaxed);
            let path = request.url.path_and_query();
            github.override_times(&path, 1, |github, _| Ok(github.error(UNAUTHORIZED, "Bad credentials", &[])));
        }
    });
    rejected
}

/// E8 的一頁：一個失敗的 job，兩頁共 2 個。
fn jobs_page(id: i64, name: &str) -> Reply {
    let job = fake_data::job(id, name, Some("failure")).to_value();
    Reply::json(200, json!({ "total_count": 2, "jobs": [job] }).to_string())
}

// ── 輔助：操作 ────────────────────────────────────────────────────

fn unmute() -> EngineCommand {
    EngineCommand::SetOverride { repo_id: REPO_ID, value: RepoOverride::NONE }
}

async fn pause_and_resume(h: &EngineHarness) {
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;
}

async fn mute_and_unmute(h: &EngineHarness) {
    h.post_and_drain(EngineCommand::SetOverride { repo_id: REPO_ID, value: MUTED }).await;
    h.post_and_drain(unmute()).await;
}

/// 在另一個工作裡複製 run 9001 的失敗 log。
fn spawn_copy(h: &EngineHarness) -> JoinHandle<iigy_core::Result<CopyLogResult>> {
    let engine = h.engine();
    tokio::spawn(async move { engine.copy_failed_log(REPO_ID, 9001, &Cancel::none()).await })
}

fn spawn_dispose(h: &EngineHarness) -> JoinHandle<()> {
    let engine = h.engine();
    tokio::spawn(async move { engine.dispose().await })
}

// ── 輔助：看結果 ──────────────────────────────────────────────────

/// 預設 repo 的問題標示；沒有時是空字串。
fn problem_note(h: &EngineHarness) -> String {
    h.repo_row(REPO_ID).problem_note.unwrap_or_default()
}

/// 主清單上的 run，依顯示順序。
fn listed_run_ids(h: &EngineHarness) -> Vec<i64> {
    h.last().rows.iter().map(|row| row.run.id).collect()
}

fn toast_titles(h: &EngineHarness) -> Vec<String> {
    h.toasts().into_iter().map(|toast| toast.title).collect()
}

fn cached_repo_names(h: &EngineHarness) -> Vec<String> {
    h.cache.get_repos().unwrap().into_iter().map(|repo| repo.full_name).collect()
}

fn sent(h: &EngineHarness, path: &str) -> bool {
    h.github.count(path) > 0
}

/// 最後一個請求的 Authorization。
pub(super) fn last_authorization(h: &EngineHarness) -> String {
    let requests = h.github.requests();
    requests.last().and_then(|request| request.header("Authorization")).unwrap_or_default().to_owned()
}

/// error.log 裡這段文字出現幾次。
fn logged(h: &EngineHarness, text: &str) -> usize {
    h.error_log_text().matches(text).count()
}

/// 目前留下幾份損毀的備份（cache.db.corrupt-*.bak）。
fn backup_count(h: &EngineHarness) -> usize {
    let names =
        fs::read_dir(h.workspace.root()).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
    names.filter(|name| name.starts_with("cache.db.corrupt-") && name.ends_with(".bak")).count()
}
