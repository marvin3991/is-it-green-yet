//! 寫入專用的送出路徑（MonitorEngineWriteTests.cs；第二階段 spec §3.2、§3.3、§5.2～§5.4）：
//! 再檢查、截止時間、寫入間隔、不重送、結果分類。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iigy_core::CoreError;
use iigy_core::auth::AuthStatus;
use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::engine::{
    ActionBlock, BannerKind, CopyLogResult, EngineCommand, NotSentReason, WriteOutcome, WriteResult,
};
use iigy_core::github::{WriteAction, WriteRejectReason};
use iigy_core::http::{Method, TransportError};
use iigy_core::models::RepoOverride;
use iigy_core::time::TimeSpan;
use iigy_core::tuning;
use iigy_test_support::engine_harness::{LIST_A_PATH, PROBE_A_PATH, other_fake_token};
use iigy_test_support::fake_github::API_BASE;
use iigy_test_support::{EngineHarness, FAKE_TOKEN, Hold, Reply, fake_data, settle};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::write_support::{
    CANCEL_PATH, FAILED_DETAIL_PATH, FAILED_RUN_ID, RERUN_FAILED_PATH, RUNNING_DETAIL_PATH, RUNNING_RUN_ID,
    add_running, assert_not_sent, banner_kind, cancel_running, create, failed_run, finished, guarded, immediately, now,
    pending_rerun, pending_reruns, requested_since, rerun, run_item, send, send_to, start_rerun, start_send,
};

const OTHER_REPO_ID: i64 = 2002;

const JOBS_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9001/jobs?filter=latest&per_page=100";

/// 權限不足的 403（第二階段 spec §3.3 第 4 列）。
const NOT_ACCESSIBLE_MESSAGE: &str = "Resource not accessible by personal access token";

/// error.log 裡寫入回應錯誤的那一筆的標題。
const WRITE_ERROR_CONTEXT: &str = "寫入回應錯誤";

/// 模擬的 5xx 與其他錯誤回應的 message（後面另接假 token，驗證遮罩）。
const SERVER_ERROR_MESSAGE: &str = "Server Error";

/// 重建資料庫退避期間連跑幾步（時間不前進），每一步都發布沿用上一份內容的快照。
#[cfg(windows)]
const CARRY_OVER_STEPS: usize = 3;

/// 模擬限流回應的 retry-after（秒）。
const RETRY_AFTER_SECONDS: i64 = 60;

/// 每分鐘上限的視窗要再等多久才空出一格（短於 `MUTATIVE_MAX_QUEUE_WAIT`）。
const SHORT_QUEUE: TimeSpan = TimeSpan::from_secs(10);

const ONE_MILLISECOND: TimeSpan = TimeSpan::from_millis(1);

const CREATED: u16 = 201;
const ACCEPTED: u16 = 202;
const MOVED_PERMANENTLY: u16 = 301;
const BAD_REQUEST: u16 = 400;
const UNAUTHORIZED: u16 = 401;
const FORBIDDEN: u16 = 403;
const METHOD_NOT_ALLOWED: u16 = 405;
const CONFLICT: u16 = 409;
const GONE: u16 = 410;
const TEAPOT: u16 = 418;
const TOO_MANY_REQUESTS: u16 = 429;
const BAD_GATEWAY: u16 = 502;

/// 這個路徑一直回限流，retry-after 是 [`RETRY_AFTER_SECONDS`]。
fn rate_limit(h: &EngineHarness, path: &str) {
    h.github.override_path(path, |github, _| {
        Ok(github.error(TOO_MANY_REQUESTS, "rate limited", &[("retry-after", &RETRY_AFTER_SECONDS.to_string())]))
    });
}

/// 這個路徑一直回 `status`，message 後面接著假 token。
fn fail_with_token_in_message(h: &EngineHarness, path: &str, status: u16) {
    h.github.override_error(path, status, &format!("{SERVER_ERROR_MESSAGE} {FAKE_TOKEN}"));
}

/// 擋住寫入的 POST，直到測試放行。
fn hold_posts(h: &EngineHarness) -> Hold {
    h.github.hold(|request| request.method == Method::Post)
}

/// 複製失敗 log 佔著使用者操作那一條：回傳時它的 job 清單請求已經被 `jobs` 擋住。
async fn start_copy(h: &EngineHarness, jobs: &Hold) -> JoinHandle<CopyLogResult> {
    let engine = h.engine();
    let copy = tokio::spawn(async move {
        engine.copy_failed_log(fake_data::REPO_ID, FAILED_RUN_ID, &Cancel::none()).await.expect("a copy result")
    });
    guarded(jobs.seen()).await;
    copy
}

/// 用「取消已完成的 run 9001」探測 9001 已經不在送出中：還在的話會回送出中，已移除回不能操作（已完成）。
/// 不送 POST，也不受之後的「待確認重跑」影響。
#[track_caller]
fn assert_not_in_flight(h: &EngineHarness) {
    let probe = immediately(send(h, WriteAction::Cancel, FAILED_RUN_ID));
    assert_not_sent(&probe, NotSentReason::Unavailable);
    assert_eq!(probe.block, Some(ActionBlock::Completed));
}

/// §3.3 第 11 列：error.log 有一筆寫入回應錯誤（動作、repo、狀態碼、message）；message 經過遮罩。
#[track_caller]
fn assert_write_error_logged(h: &EngineHarness, action: &str, status: u16) {
    let log = h.error_log_text();
    assert!(log.contains(WRITE_ERROR_CONTEXT), "{log}");
    assert!(log.contains(&format!("{action} {}", fake_data::REPO_NAME)), "{log}");
    assert!(log.contains(&format!("狀態碼 {status}")), "{log}");
    assert!(log.contains(SERVER_ERROR_MESSAGE), "{log}");
    assert!(!log.contains(FAKE_TOKEN));
}

// ── 送出前的檢查（第二階段 spec §5.3 第 3 點、§5.4）──────────────────

#[tokio::test]
async fn 寫入功能關閉時回未送出而且不送post() {
    let h = EngineHarness::create(|h| h.main.runs.lock().push(failed_run()));
    h.drain().await;

    let result = immediately(rerun(&h));

    let expected = WriteResult {
        not_sent: Some(NotSentReason::WritesDisabled),
        snapshot_sequence: h.last().sequence,
        ..WriteResult::new(WriteAction::RerunFailedJobs, WriteOutcome::NotSent)
    };
    assert_eq!(result, expected);
    assert!(h.github.posts().is_empty());

    // 開關是即時讀的：打開之後照常送出（關閉時沒有留下送出中）。
    h.save_settings(|settings| settings.allow_write_actions = true);
    h.step().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
}

#[tokio::test]
async fn 可以重跑時送出post並回受理() {
    for (action, endpoint) in [(WriteAction::RerunFailedJobs, "rerun-failed-jobs"), (WriteAction::RerunAll, "rerun")] {
        let h = create(|_| {});
        h.drain().await;
        let snapshot_sequence = h.last().sequence;

        let result = send(&h, action, FAILED_RUN_ID).await;

        let expected = WriteResult {
            status_code: CREATED.into(),
            snapshot_sequence,
            ..WriteResult::new(action, WriteOutcome::Accepted)
        };
        assert_eq!(result, expected);

        // POST 沒有內容：HttpRequest 沒有地方放，Content-Length: 0 由傳輸層送（iigy-win 的測試）。
        let requests = h.github.requests();
        let posts: Vec<_> = requests.iter().filter(|request| request.method == Method::Post).collect();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].url.path_and_query(), format!("{FAILED_DETAIL_PATH}/{endpoint}"));
        assert_eq!(posts[0].header("Authorization"), Some(format!("Bearer {FAKE_TOKEN}").as_str()));
        assert_eq!(posts[0].header("If-None-Match"), None);
    }
}

#[tokio::test]
async fn 對話框開著時run被重跑回已有新的嘗試且不送post() {
    let h = create(|_| {});
    h.drain().await;

    // 對話框上是第 1 次嘗試；這期間有人從網頁重跑，第 2 次嘗試開始執行，下一次輪詢就看到了。
    let run = run_item(&h, FAILED_RUN_ID);
    run.set("run_attempt", 2);
    run.set("status", "in_progress");
    run.set("conclusion", Value::Null);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.last().actions[&FAILED_RUN_ID].run_attempt, 2);

    assert_not_sent(&immediately(rerun(&h)), NotSentReason::AttemptChanged);
    assert!(h.github.posts().is_empty());

    // 未送出不進入操作後追蹤：不排 E6。
    h.step().await;
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 0);
}

#[tokio::test]
async fn 對話框開著時repo被靜音回找不到且不送post() {
    const UNKNOWN_RUN_ID: i64 = 9999;
    let h = create(|_| {});
    h.drain().await;

    // 查表裡沒有的 run、和 repo 對不上的 run 都是找不到。
    assert_not_sent(&immediately(send(&h, WriteAction::RerunFailedJobs, UNKNOWN_RUN_ID)), NotSentReason::NotFound);
    assert_not_sent(
        &immediately(send_to(&h, WriteAction::RerunFailedJobs, OTHER_REPO_ID, FAILED_RUN_ID, 1)),
        NotSentReason::NotFound,
    );

    let value = RepoOverride { muted: true, force_included: false };
    h.post_and_drain(EngineCommand::SetOverride { repo_id: fake_data::REPO_ID, value }).await;
    assert!(!h.last().actions.contains_key(&FAILED_RUN_ID));

    assert_not_sent(&immediately(rerun(&h)), NotSentReason::NotFound);
    assert!(h.github.posts().is_empty());
}

#[tokio::test]
async fn 這個動作依run狀態不能用時回不能操作並帶原因() {
    let h = create(|_| {});
    h.drain().await;

    // 已完成的 run 不能取消（第二階段 spec §7.1）：引擎自己檢查，不只靠 App 停用選單（§5.3 第 4 點）。
    let result = immediately(send(&h, WriteAction::Cancel, FAILED_RUN_ID));

    assert_not_sent(&result, NotSentReason::Unavailable);
    assert_eq!(result.block, Some(ActionBlock::Completed));
    assert!(h.github.posts().is_empty());
}

#[tokio::test]
async fn 同一筆run送出中再送回送出中() {
    let h = create(|_| {});
    h.drain().await;
    let post = hold_posts(&h);

    let first = start_rerun(&h).await;
    guarded(post.seen()).await;

    // 第一個寫入還在等回應：同一筆 run 的其他動作也不能送（第二階段 spec §5.3）。
    assert_not_sent(&immediately(send(&h, WriteAction::RerunAll, FAILED_RUN_ID)), NotSentReason::InFlight);

    post.release();
    assert_eq!(finished(first).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.github.posts(), [RERUN_FAILED_PATH]);
}

#[tokio::test]
async fn 寫入回傳後下一份快照發布前再送同一筆重跑回未送出() {
    let h = create(|_| {});
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);

    // 下一份快照發布前，查表還是送出前的那一份：送出中的紀錄留著，再按一次也不送（第二階段 spec §5.3 第 2 點）。
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::InFlight);
    assert_eq!(h.github.posts().len(), 1);

    // 套用這次寫入的那一步發布快照之後才移除：那一份快照已經不是送出中。
    h.step().await;
    assert_ne!(h.last().actions[&FAILED_RUN_ID].rerun_failed_jobs, ActionBlock::InFlight);
    assert_not_in_flight(&h);
    assert_eq!(h.github.posts().len(), 1);
}

#[tokio::test]
async fn 受理後下一份快照發布後再送同一筆重跑回不能操作而且不送post() {
    for action in [WriteAction::RerunFailedJobs, WriteAction::RerunAll] {
        let h = create(|_| {});
        h.drain().await;
        assert_eq!(send(&h, action, FAILED_RUN_ID).await.outcome, WriteOutcome::Accepted);

        // 套用這次寫入的那一步發布快照：送出中移除，同一份快照已經是待確認的重跑（第二階段 spec §5.3 第 2 點）。
        // 這一步的 E6 讀回的 run 還沒更新（同一個 attempt、仍是已完成的失敗）。
        assert_eq!(h.step().await, 1);
        assert_eq!(h.github.count(FAILED_DETAIL_PATH), 1);
        assert_reruns_blocked_as_pending(&h);
        assert_eq!(h.github.posts().len(), 1);
    }
}

/// 兩種重跑在快照上都是「等待確認的重跑」，再送也是不能操作、不送 POST。
#[track_caller]
fn assert_reruns_blocked_as_pending(h: &EngineHarness) {
    assert_eq!(h.last().actions[&FAILED_RUN_ID].rerun_failed_jobs, ActionBlock::RerunPending);
    assert_eq!(h.last().actions[&FAILED_RUN_ID].rerun_all, ActionBlock::RerunPending);
    for again in [WriteAction::RerunFailedJobs, WriteAction::RerunAll] {
        let result = immediately(send(h, again, FAILED_RUN_ID));
        assert_not_sent(&result, NotSentReason::Unavailable);
        assert_eq!(result.block, Some(ActionBlock::RerunPending));
    }
}

#[tokio::test]
async fn 離線時回未送出而且不等() {
    let h = create(|_| {});
    h.drain().await;
    h.github.set_network_down(true);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(h.last().offline);
    h.github.set_network_down(false);

    // 送了也一定失敗，而且會變成結果不確定（第二階段 spec §5.4）：不等、不送。
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::Offline);
    assert!(h.github.posts().is_empty());
}

#[tokio::test]
async fn 限流暫停中回未送出而且不等() {
    let h = create(|_| {});
    h.drain().await;
    rate_limit(&h, PROBE_A_PATH);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(banner_kind(&h), Some(BannerKind::SecondaryLimit));

    // 複製 log 會等暫停結束再送；寫入不等，否則可能在你按下去很久之後才送出（第二階段 spec §5.3 第 3 點）。
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::RateLimitPaused);
    assert!(h.github.posts().is_empty());
}

#[tokio::test]
async fn 等待中進入全域暫停時不會送出() {
    let h = create(|_| {});
    h.drain().await;
    rate_limit(&h, JOBS_PATH);
    let jobs = h.github.hold_path(JOBS_PATH);

    // 複製失敗 log 佔著使用者操作那一條：寫入通過第一次檢查後排在它後面等。
    let copy = start_copy(&h, &jobs).await;
    let write = start_rerun(&h).await;
    assert!(!write.is_finished());

    // 複製 log 的請求遇到限流而全域暫停；寫入輪到時在節流器的鎖內再檢查一次，不送出。
    jobs.release();
    finished(copy).await;

    assert_not_sent(&finished(write).await, NotSentReason::RateLimitPaused);
    assert!(h.github.posts().is_empty());
}

#[tokio::test]
async fn 等待中進入未登入時不會送出() {
    let h = create(|_| {});
    h.drain().await;
    h.github.override_error(JOBS_PATH, UNAUTHORIZED, "Bad credentials");
    let jobs = h.github.hold_path(JOBS_PATH);

    let copy = start_copy(&h, &jobs).await;
    let write = start_rerun(&h).await;
    assert!(!write.is_finished());

    // 複製 log 收到 401、重新取得 token 拿回同一個值：進入未登入（P1 §13.2）。寫入不能再用被拒的 token 送出。
    h.tokens.returns(FAKE_TOKEN);
    jobs.release();
    finished(copy).await;

    assert_not_sent(&finished(write).await, NotSentReason::NotLoggedIn);
    assert!(h.github.posts().is_empty());
}

#[tokio::test]
async fn 等待期間發布了快照寫入仍照常送出() {
    let h = create(|_| {});
    h.drain().await;
    h.fill_request_window().await;
    h.advance_clock(tuning::REQUEST_WINDOW - SHORT_QUEUE).await;

    let write = start_rerun(&h).await;
    assert!(!write.is_finished());

    // 等待期間迴圈照常發布快照、換上新的查表（輪詢讓寫入先送，不送請求）。新的查表裡這筆 run 是送出中，
    // 那是自己造成的，送出前的再檢查不看它（第二階段 spec §5.3）。
    assert_eq!(h.step().await, 0);
    assert_eq!(h.step().await, 0);
    assert_eq!(h.last().actions[&FAILED_RUN_ID].rerun_failed_jobs, ActionBlock::InFlight);

    h.advance_clock(SHORT_QUEUE).await;

    assert_eq!(finished(write).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.github.posts(), [RERUN_FAILED_PATH]);
}

// ── 幾個原因同時成立（第二階段 spec §5.2 的順序）──────────────────────
// C# 沒有這一段的測試；期望值是拿同樣的情境問過 C# 版的引擎。寫入回的原因和快照上停用的原因（§7.2）順序不同：
// 快照先看缺少權限、離線在限流之前；寫入先看全域狀態、限流在離線之前。

/// 快照上重跑停用的原因。
fn rerun_block(h: &EngineHarness) -> ActionBlock {
    h.last().actions[&FAILED_RUN_ID].rerun_all
}

#[tokio::test]
async fn 開關關閉先於未登入而未登入先於缺少權限() {
    let h = create(|h| h.main.repo.set("permissions", json!({ "admin": false, "push": false, "pull": true })));
    h.drain().await;
    h.tokens.returns_none();
    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_eq!(rerun_block(&h), ActionBlock::MissingPermission);
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::NotLoggedIn);

    h.save_settings(|settings| settings.allow_write_actions = false);
    h.step().await;
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::WritesDisabled);
}

#[tokio::test]
async fn 版本錯誤時不送而未登入先於版本錯誤() {
    let h = create(|_| {});
    h.drain().await;
    h.github.override_error(PROBE_A_PATH, GONE, "This API version is no longer supported.");
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(rerun_block(&h), ActionBlock::VersionError);
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::VersionError);

    h.tokens.returns_none();
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    assert_eq!(rerun_block(&h), ActionBlock::NotLoggedIn);
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::NotLoggedIn);
    assert!(h.github.posts().is_empty());
}

#[tokio::test]
async fn 離線與限流與缺少權限同時成立時寫入和快照的原因不同() {
    let h = create(|_| {});
    h.drain().await;
    h.github.set_network_down(true);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(h.last().offline);

    // 離線判定還在（下一次離線探測才解除），複製失敗 log 已經連得上，但是遇到限流。
    h.github.set_network_down(false);
    rate_limit(&h, JOBS_PATH);
    h.engine().copy_failed_log(fake_data::REPO_ID, FAILED_RUN_ID, &Cancel::none()).await.unwrap();
    h.step().await;
    assert_eq!(rerun_block(&h), ActionBlock::Offline);
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::RateLimitPaused);

    h.engine().mark_write_denied(fake_data::REPO_ID, Some(FAKE_TOKEN));
    h.step().await;
    assert_eq!(rerun_block(&h), ActionBlock::MissingPermission);
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::RateLimitPaused);

    // 暫停照時間到期，離線還沒解除。
    h.advance_clock(TimeSpan::from_secs(RETRY_AFTER_SECONDS)).await;
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::Offline);
    assert!(h.github.posts().is_empty());
}

#[tokio::test]
async fn 缺少權限先於找不到而嘗試編號先於送出中與run狀態() {
    const UNKNOWN_RUN_ID: i64 = 9999;
    let h = create(|_| {});
    h.drain().await;
    let post = hold_posts(&h);
    let write = start_rerun(&h).await;
    guarded(post.seen()).await;

    // 9001 已完成（不能取消），同時送出中。
    let old_attempt = immediately(send_to(&h, WriteAction::Cancel, fake_data::REPO_ID, FAILED_RUN_ID, 2));
    assert_not_sent(&old_attempt, NotSentReason::AttemptChanged);
    assert_not_sent(&immediately(send(&h, WriteAction::Cancel, FAILED_RUN_ID)), NotSentReason::InFlight);
    post.release();
    finished(write).await;

    h.engine().mark_write_denied(fake_data::REPO_ID, Some(FAKE_TOKEN));
    let unknown = immediately(send(&h, WriteAction::RerunAll, UNKNOWN_RUN_ID));
    assert_not_sent(&unknown, NotSentReason::MissingPermission);
}

// ── run 狀態的再檢查：公開查表被送出中或全域代碼蓋掉時（第二階段 spec §5.3 第 3.1 點、第 4 點）──

#[tokio::test]
async fn 取消排隊期間run完成時回不能操作而且不送post() {
    let h = create(add_running);
    h.drain().await;
    let jobs = h.github.hold_path(JOBS_PATH);

    // 複製失敗 log 佔著使用者操作那一條：取消通過第一次檢查後排在它後面等。這段期間輪詢照常送。
    let copy = start_copy(&h, &jobs).await;
    let cancel = start_send(&h, WriteAction::Cancel, RUNNING_RUN_ID).await;
    assert!(!cancel.is_finished());

    // 排隊期間輪詢看到 9002 已經完成。公開的查表因為自己的送出中，四個動作都是送出中，看不到「已完成」。
    fake_data::complete(&run_item(&h, RUNNING_RUN_ID), "success", now(&h));
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.last().actions[&RUNNING_RUN_ID].cancel, ActionBlock::InFlight);

    // 輪到時在節流器的鎖內再檢查 run 狀態：已完成不能取消，不送 POST。
    jobs.release();
    finished(copy).await;
    let result = finished(cancel).await;

    assert_not_sent(&result, NotSentReason::Unavailable);
    assert_eq!(result.block, Some(ActionBlock::Completed));
    assert!(h.github.posts().is_empty());
}

#[tokio::test]
async fn 排隊期間發布過快照而排隊太久之後取消已完成的run回不能操作而且不送post() {
    let h = create(|_| {});
    h.drain().await;
    h.fill_request_window().await;

    // 重跑 9001 排隊等節流器，期間發布的快照把 9001 的四個動作都標成送出中。
    let write = start_rerun(&h).await;
    assert_eq!(h.step().await, 0);
    assert_eq!(h.last().actions[&FAILED_RUN_ID].cancel, ActionBlock::InFlight);
    h.advance_clock(tuning::MUTATIVE_MAX_QUEUE_WAIT).await;
    assert_not_sent(&finished(write).await, NotSentReason::QueueTimeout);

    // 排隊太久就移除送出中；下一份快照發布前公開查表仍是送出中，對已完成的 9001 送取消照樣看得到「已完成」。
    let result = immediately(send(&h, WriteAction::Cancel, FAILED_RUN_ID));

    assert_not_sent(&result, NotSentReason::Unavailable);
    assert_eq!(result.block, Some(ActionBlock::Completed));
    assert!(h.github.posts().is_empty());
}

#[tokio::test]
async fn 全域暫停剛結束而快照還沒更新時取消已完成的run回不能操作而且不送post() {
    let h = create(|_| {});
    h.drain().await;
    rate_limit(&h, PROBE_A_PATH);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.last().actions[&FAILED_RUN_ID].cancel, ActionBlock::RateLimitPaused);

    // 暫停照時間到期，下一份快照還沒組出：公開查表仍是全域代碼，即時狀態已經不在暫停。
    h.advance_clock(TimeSpan::from_secs(RETRY_AFTER_SECONDS)).await;
    let result = immediately(send(&h, WriteAction::Cancel, FAILED_RUN_ID));

    assert_not_sent(&result, NotSentReason::Unavailable);
    assert_eq!(result.block, Some(ActionBlock::Completed));
    assert!(h.github.posts().is_empty());
}

// ── 截止時間與寫入間隔（第二階段 spec §3.2、§5.3 第 3 點）──────────────

#[tokio::test]
async fn 排隊超過15秒回排隊太久() {
    let h = create(|_| {});
    h.drain().await;
    h.fill_request_window().await;

    // 視窗要 60 秒後才空出一格：等滿 MUTATIVE_MAX_QUEUE_WAIT 就放棄，不是一直等到放行。
    let write = start_rerun(&h).await;
    h.advance_clock(tuning::MUTATIVE_MAX_QUEUE_WAIT - ONE_MILLISECOND).await;
    assert!(!write.is_finished());
    h.advance_clock(ONE_MILLISECOND).await;

    assert_not_sent(&finished(write).await, NotSentReason::QueueTimeout);
    assert!(h.github.posts().is_empty());

    // 放棄之後不留下送出中：視窗空出來之後可以再送。
    assert_not_in_flight(&h);
    h.advance_clock(tuning::REQUEST_WINDOW).await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
}

/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 視窗剛好在截止時間空出一格時算排隊太久() {
    let h = create(|_| {});
    h.drain().await;
    h.fill_request_window().await;
    h.advance_clock(tuning::REQUEST_WINDOW - tuning::MUTATIVE_MAX_QUEUE_WAIT).await;

    let write = start_rerun(&h).await;
    h.advance_clock(tuning::MUTATIVE_MAX_QUEUE_WAIT).await;

    assert_not_sent(&finished(write).await, NotSentReason::QueueTimeout);
    assert!(h.github.posts().is_empty());
}

#[tokio::test]
async fn post在第14秒才送出而回應較慢時不是結果不確定() {
    // 「POST 在第 14 秒才送出」：截止時間前 1 秒才放行。
    let one_second = TimeSpan::from_secs(1);
    let late_send = tuning::MUTATIVE_MAX_QUEUE_WAIT - one_second;
    let h = create(|_| {});
    h.drain().await;
    h.fill_request_window().await;
    let post = hold_posts(&h);

    // 視窗在第 14 秒空出一格。
    h.advance_clock(tuning::REQUEST_WINDOW - late_send).await;
    let write = start_rerun(&h).await;
    assert!(!post.is_seen());
    h.advance_clock(late_send).await;
    guarded(post.seen()).await;

    // 回應到之前已經超過 15 秒的截止時間。截止時間只管排隊，不會取消已經送出的請求（逾時交給 HTTP_TIMEOUT），
    // 否則已經送到伺服器的寫入會被當成結果不確定。
    h.advance_clock(tuning::MUTATIVE_MAX_QUEUE_WAIT - late_send + one_second).await;
    post.release();

    let result = finished(write).await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);
    assert_eq!(result.status_code, i32::from(CREATED));
    assert_eq!(h.github.posts().len(), 1);
}

#[tokio::test]
async fn 兩個寫入之間隔1秒() {
    let h = create(add_running);
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);

    // 不同的 run 也要等：兩個寫入請求之間至少隔 MUTATIVE_REQUEST_SPACING（第二階段 spec §3.2）。
    let second = start_send(&h, WriteAction::Cancel, RUNNING_RUN_ID).await;
    h.advance_clock(tuning::MUTATIVE_REQUEST_SPACING - ONE_MILLISECOND).await;
    assert!(!second.is_finished());
    assert_eq!(h.github.posts().len(), 1);

    h.advance_clock(ONE_MILLISECOND).await;

    assert_eq!(finished(second).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.github.posts(), [RERUN_FAILED_PATH, CANCEL_PATH]);
}

/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 寫入等待間隔時輪詢讓它先送() {
    let h = create(add_running);
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);

    // 每分鐘上限還有空位、輪詢目標也到期了，但是有寫入在等：這一步不送。
    let second = start_send(&h, WriteAction::Cancel, RUNNING_RUN_ID).await;
    h.engine().post(EngineCommand::RefreshAll);
    assert_eq!(h.step().await, 0);
    assert!(!second.is_finished());

    h.advance_clock(tuning::MUTATIVE_REQUEST_SPACING).await;
    assert_eq!(finished(second).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
}

/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 寫入也計入每分鐘上限() {
    let h = create(|_| {});
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);

    h.fill_request_window().await;

    assert_eq!(h.github.api_requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);
}

/// App 拿序號和收到的快照比較，判斷快照是不是寫入回傳之後的：要用回傳當下的，不是開始送的時候的。
/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 結果帶回傳當下最後一份快照的序號() {
    let h = create(|_| {});
    h.drain().await;
    let before = h.last().sequence;
    let post = hold_posts(&h);
    let write = start_rerun(&h).await;
    guarded(post.seen()).await;
    h.step().await;
    post.release();

    let result = finished(write).await;

    assert_eq!(result.snapshot_sequence, h.last().sequence);
    assert_eq!(result.snapshot_sequence, before + 1);
}

// ── 不重送：只有 401 換到新 token 重送一次（第二階段 spec §3.2、P1 §13.2）──

#[tokio::test]
async fn _401換到新token後重送一次() {
    let h = create(|_| {});
    h.drain().await;
    h.github.override_times(RERUN_FAILED_PATH, 1, |github, _| Ok(github.error(UNAUTHORIZED, "Bad credentials", &[])));
    h.tokens.returns(&other_fake_token());

    // 401 代表伺服器沒有執行：換到新 token 就重送一次。重送也是寫入，照樣等滿寫入的間隔。
    let write = start_rerun(&h).await;
    assert!(!write.is_finished());
    assert_eq!(h.github.posts().len(), 1);
    h.advance_clock(tuning::MUTATIVE_REQUEST_SPACING).await;

    assert_eq!(finished(write).await.outcome, WriteOutcome::Accepted);
    let requests = h.github.requests();
    let tokens: Vec<_> = requests
        .iter()
        .filter(|request| request.method == Method::Post)
        .map(|request| request.header("Authorization").unwrap_or_default())
        .collect();
    assert_eq!(tokens, [format!("Bearer {FAKE_TOKEN}"), format!("Bearer {}", other_fake_token())]);

    // 待確認重跑的送出時間是重送的那一次。
    assert_eq!(pending_reruns(&h), [pending_rerun(FAILED_RUN_ID, fake_data::REPO_ID, now(&h))]);
}

#[tokio::test]
async fn _401後token相同不重送() {
    let h = create(|_| {});
    h.drain().await;
    h.github.override_error(RERUN_FAILED_PATH, UNAUTHORIZED, "Bad credentials");
    h.tokens.returns(FAKE_TOKEN);

    let result = rerun(&h).await;

    assert_eq!(result.outcome, WriteOutcome::Rejected);
    assert_eq!(result.rejected, Some(WriteRejectReason::Unauthorized));
    assert_eq!(result.status_code, i32::from(UNAUTHORIZED));
    assert_eq!(h.github.posts().len(), 1);

    // 進入未登入；之後也不再送。
    h.advance(tuning::MUTATIVE_MAX_QUEUE_WAIT).await;
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(h.github.posts().len(), 1);
}

#[tokio::test]
async fn _401換到新token重送仍401時進入未登入而且不再送() {
    let h = create(|_| {});
    h.drain().await;
    h.github.override_error(RERUN_FAILED_PATH, UNAUTHORIZED, "Bad credentials");
    h.tokens.returns(&other_fake_token());

    let write = start_rerun(&h).await;
    h.advance_clock(tuning::MUTATIVE_REQUEST_SPACING).await;
    let result = finished(write).await;

    // 重送仍 401：不再重取 token、不送第三次（P1 §13.2 第 2 點）。
    assert_eq!(result.rejected, Some(WriteRejectReason::Unauthorized));
    assert_eq!(h.github.posts().len(), 2);
    h.advance(tuning::MUTATIVE_MAX_QUEUE_WAIT).await;
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(h.github.posts().len(), 2);
}

/// 重送排隊的期間視窗一直是滿的：兩個請求都沒有被執行，結果是未送出。C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn _401換到新token後重送排隊太久時回未送出() {
    let h = create(|_| {});
    h.drain().await;
    h.github.override_times(RERUN_FAILED_PATH, 1, |github, _| Ok(github.error(UNAUTHORIZED, "Bad credentials", &[])));
    let post = hold_posts(&h);
    let write = start_rerun(&h).await;
    guarded(post.seen()).await;

    // POST 還在等回應時輪詢把每分鐘上限用完。
    h.fill_request_window().await;
    h.tokens.returns(&other_fake_token());
    post.release();
    settle().await;
    h.advance_clock(tuning::MUTATIVE_MAX_QUEUE_WAIT - ONE_MILLISECOND).await;
    assert!(!write.is_finished());
    h.advance_clock(ONE_MILLISECOND).await;

    assert_not_sent(&finished(write).await, NotSentReason::QueueTimeout);
    assert_eq!(h.github.posts(), [RERUN_FAILED_PATH]);
    assert_eq!(pending_reruns(&h), []);
    assert_not_in_flight(&h);
}

/// 截止時間從重送開始排隊時重新起算，不和第一次排隊共用。C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn _401換到新token後重送用新的截止時間() {
    let queue = TimeSpan::from_secs(10);
    let h = create(|_| {});
    h.drain().await;
    // 沒有失敗的 job 時一次複製只送一個請求：只留兩格，給下面的複製與第一次 POST。
    while h.github.requests().len() < tuning::MAX_REQUESTS_PER_MINUTE - 2 {
        h.engine().copy_failed_log(fake_data::REPO_ID, FAILED_RUN_ID, &Cancel::none()).await.unwrap();
    }
    h.advance_clock(tuning::REQUEST_WINDOW - queue * 2.0).await;
    h.github.override_times(RERUN_FAILED_PATH, 1, |github, _| Ok(github.error(UNAUTHORIZED, "Bad credentials", &[])));
    h.tokens.returns(&other_fake_token());

    // 第一次排在複製失敗 log 後面 10 秒；重送時視窗滿了，再等 10 秒才空出來。
    let jobs = h.github.hold_path(JOBS_PATH);
    let copy = start_copy(&h, &jobs).await;
    let write = start_rerun(&h).await;
    h.advance_clock(queue).await;
    assert!(h.github.posts().is_empty());
    jobs.release();
    finished(copy).await;
    settle().await;
    assert_eq!(h.github.posts().len(), 1);
    assert!(!write.is_finished());
    h.advance_clock(queue).await;

    assert_eq!(finished(write).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.github.posts().len(), 2);
}

#[tokio::test]
async fn 逾時回結果不確定而且不重送() {
    let h = create(|_| {});
    h.drain().await;
    let post = hold_posts(&h);

    let write = start_rerun(&h).await;
    guarded(post.seen()).await;

    // 等滿 HTTP_TIMEOUT 還沒有回應：GitHubClient 逾時。請求可能已經生效（第二階段 spec §5.2）。
    h.advance_clock(tuning::HTTP_TIMEOUT).await;
    post.release();
    let result = finished(write).await;

    let expected = WriteResult {
        snapshot_sequence: h.last().sequence,
        ..WriteResult::new(WriteAction::RerunFailedJobs, WriteOutcome::Uncertain)
    };
    assert_eq!(result, expected);
    h.advance(tuning::MUTATIVE_MAX_QUEUE_WAIT).await;
    assert_eq!(h.github.posts().len(), 1);
}

// ── 被拒的分類（第二階段 spec §3.3）────────────────────────────────

#[tokio::test]
async fn 權限不足的403停用這個repo() {
    let h = create(add_running);
    h.drain().await;
    h.github.override_path(RERUN_FAILED_PATH, |github, _| {
        let permissions = [("X-Accepted-GitHub-Permissions", "actions=write")];
        Ok(github.error(FORBIDDEN, NOT_ACCESSIBLE_MESSAGE, &permissions))
    });

    let result = rerun(&h).await;

    let expected = WriteResult {
        status_code: FORBIDDEN.into(),
        rejected: Some(WriteRejectReason::InsufficientPermission),
        server_message: Some(NOT_ACCESSIBLE_MESSAGE.to_owned()),
        accepted_permissions: Some("actions=write".to_owned()),
        snapshot_sequence: h.last().sequence,
        ..WriteResult::new(WriteAction::RerunFailedJobs, WriteOutcome::Rejected)
    };
    assert_eq!(result, expected);

    // 這個 repo 的寫入改成停用（第二階段 spec §4.3）：同一個 repo 的其他 run 馬上再送就是缺少權限，不送 POST。
    assert_not_sent(&immediately(cancel_running(&h)), NotSentReason::MissingPermission);
    assert_eq!(h.github.posts().len(), 1);

    h.step().await;
    assert_eq!(h.last().actions[&RUNNING_RUN_ID].cancel, ActionBlock::MissingPermission);
    assert_eq!(h.last().actions[&FAILED_RUN_ID].rerun_all, ActionBlock::MissingPermission);
}

/// 送出期間換了 token：這個 403 說的是舊的那一把，換回來也不算停用（第二階段 spec §4.3 第 2 點）。
/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 送出期間換過token時權限不足不停用() {
    let h = create(|_| {});
    h.drain().await;
    h.github.override_error(RERUN_FAILED_PATH, FORBIDDEN, NOT_ACCESSIBLE_MESSAGE);
    let post = hold_posts(&h);
    let write = start_rerun(&h).await;
    guarded(post.seen()).await;

    h.tokens.returns(&other_fake_token());
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    post.release();
    assert_eq!(finished(write).await.rejected, Some(WriteRejectReason::InsufficientPermission));

    h.tokens.returns(FAKE_TOKEN);
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    assert_eq!(h.last().actions[&FAILED_RUN_ID].rerun_all, ActionBlock::None);
}

#[tokio::test]
async fn _409回被拒並帶伺服器message() {
    const MESSAGE: &str = "Cannot cancel a workflow run that is completed.";
    let h = create(add_running);
    h.drain().await;
    h.github.override_error(CANCEL_PATH, CONFLICT, MESSAGE);

    let result = cancel_running(&h).await;

    let expected = WriteResult {
        status_code: CONFLICT.into(),
        rejected: Some(WriteRejectReason::Conflict),
        server_message: Some(MESSAGE.to_owned()),
        snapshot_sequence: h.last().sequence,
        ..WriteResult::new(WriteAction::Cancel, WriteOutcome::Rejected)
    };
    assert_eq!(result, expected);
    assert!(!h.error_log_text().contains(WRITE_ERROR_CONTEXT));
}

#[tokio::test]
async fn _3xx回位置改變並重抓repo清單() {
    const MOVED_PATH: &str = "/repos/octo-org/sample-app-renamed/actions/runs/9001/rerun-failed-jobs";
    for status in [301, 302, 307, 308] {
        let h = create(|_| {});
        h.drain().await;
        h.github.override_path(RERUN_FAILED_PATH, move |_, _| {
            Ok(Reply::status(status).header("Location", &format!("{API_BASE}{MOVED_PATH}")))
        });
        let before = h.github.api_requests().len();

        let result = rerun(&h).await;

        // 寫入不跟隨轉址（第二階段 spec §3.2）：先讓 repo 清單更新成新名稱，你再按一次才送到新的位置。
        assert_eq!(result.outcome, WriteOutcome::Rejected);
        assert_eq!(result.rejected, Some(WriteRejectReason::Moved));
        assert_eq!(result.status_code, i32::from(status));
        assert_eq!(h.github.posts(), [RERUN_FAILED_PATH]);

        h.drain().await;
        assert!(requested_since(&h, before, LIST_A_PATH));
        assert_eq!(h.github.posts(), [RERUN_FAILED_PATH]);
    }
}

/// 重抓 repo 清單用使用者操作的優先序：全量刷新的其他目標同時到期，也排在它們前面。
/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 位置改變時重抓清單緊接在e6後面() {
    let h = create(|_| {});
    h.drain().await;
    h.github.override_path(RERUN_FAILED_PATH, |_, _| {
        Ok(Reply::status(MOVED_PERMANENTLY).header("Location", &format!("{API_BASE}/repositories/2001/rerun")))
    });
    assert_eq!(rerun(&h).await.rejected, Some(WriteRejectReason::Moved));

    h.engine().post(EngineCommand::RefreshAll);
    let before = h.github.api_requests().len();
    h.step().await;
    h.step().await;

    assert_eq!(h.github.api_requests()[before..], [FAILED_DETAIL_PATH, LIST_A_PATH]);
}

#[tokio::test]
async fn _5xx回結果不確定並寫error_log而且重跑記成待確認() {
    for status in [500, 502, 503, 504] {
        let h = create(|_| {});
        h.drain().await;
        fail_with_token_in_message(&h, RERUN_FAILED_PATH, status);

        let result = rerun(&h).await;

        // 5xx 可能已經生效（第二階段 spec §3.2；GitHub 處理太久會自己回 5xx）：結果不確定，帶狀態碼與伺服器 message。
        assert_eq!(result.outcome, WriteOutcome::Uncertain);
        assert_eq!(result.rejected, None);
        assert_eq!(result.status_code, i32::from(status));
        assert!(result.server_message.unwrap().starts_with(SERVER_ERROR_MESSAGE));
        assert_write_error_logged(&h, "RerunFailedJobs", status);

        // 同其他結果不確定的重跑：寫進 pending_reruns；套用的那一步發布之後兩種重跑都擋住，不送第二個 POST（§6.2、§7.3）。
        assert_eq!(pending_reruns(&h), [pending_rerun(FAILED_RUN_ID, fake_data::REPO_ID, now(&h))]);
        assert_eq!(h.step().await, 1);
        assert_reruns_blocked_as_pending(&h);
        assert_eq!(h.github.posts().len(), 1);
    }
}

#[tokio::test]
async fn 取消收到5xx回結果不確定而且只查一次e6() {
    let h = create(add_running);
    h.drain().await;
    fail_with_token_in_message(&h, CANCEL_PATH, BAD_GATEWAY);

    let result = cancel_running(&h).await;

    assert_eq!(result.outcome, WriteOutcome::Uncertain);
    assert_eq!(result.status_code, i32::from(BAD_GATEWAY));
    assert_write_error_logged(&h, "Cancel", BAD_GATEWAY);
    assert_eq!(pending_reruns(&h), []);

    // 取消的結果不確定（§6.2）：不標成取消中，一般取消仍可用；第一次 E6 有回應就結束。
    assert_eq!(h.step().await, 1);
    assert!(h.last().cancelling.is_empty());
    assert_eq!(h.last().actions[&RUNNING_RUN_ID].cancel, ActionBlock::None);
    h.advance_in_steps(tuning::QUIET_MAX * 2.0, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(RUNNING_DETAIL_PATH), 1);
    assert_eq!(h.github.posts(), [CANCEL_PATH]);
}

#[tokio::test]
async fn 表上沒列的狀態碼回被拒並寫error_log() {
    for status in [TEAPOT, METHOD_NOT_ALLOWED] {
        let h = create(|_| {});
        h.drain().await;
        fail_with_token_in_message(&h, RERUN_FAILED_PATH, status);

        let result = rerun(&h).await;

        assert_eq!(result.outcome, WriteOutcome::Rejected);
        assert_eq!(result.rejected, Some(WriteRejectReason::Other));
        assert_eq!(result.status_code, i32::from(status));
        assert_write_error_logged(&h, "RerunFailedJobs", status);

        // 被拒不是待確認的重跑。
        assert_eq!(pending_reruns(&h), []);
        assert_eq!(h.github.posts().len(), 1);
    }
}

#[tokio::test]
async fn _400回被拒但不寫error_log() {
    for status in [BAD_REQUEST, GONE] {
        let h = create(|_| {});
        h.drain().await;
        h.github.override_error(RERUN_FAILED_PATH, status, "Bad Request");

        let result = rerun(&h).await;

        assert_eq!(result.outcome, WriteOutcome::Rejected);
        assert_eq!(result.rejected, Some(WriteRejectReason::Other));
        assert_eq!(result.status_code, i32::from(status));
        assert!(!h.error_log_text().contains(WRITE_ERROR_CONTEXT));

        // 寫入回 400／410 不當成 API 版本錯誤（§3.3 第 9 列）：輪詢照常。
        assert!(h.post_and_drain(EngineCommand::RefreshAll).await > 0);
        assert_ne!(banner_kind(&h), Some(BannerKind::VersionError));
    }
}

#[tokio::test]
async fn 寫入收到限流時全域暫停() {
    let h = create(add_running);
    h.drain().await;
    rate_limit(&h, RERUN_FAILED_PATH);

    let result = rerun(&h).await;

    // 限流照 P1 §6.4 全域暫停：之後的寫入也不送。
    assert_eq!(result.rejected, Some(WriteRejectReason::RateLimited));
    assert_not_sent(&immediately(cancel_running(&h)), NotSentReason::RateLimitPaused);
    h.step().await;
    assert_eq!(banner_kind(&h), Some(BannerKind::SecondaryLimit));
    assert_eq!(h.github.posts().len(), 1);
}

// ── 待確認的重跑與操作後追蹤的交接（第二階段 spec §5.3 第 2 點、§6.2）──

#[tokio::test]
async fn 重跑受理時寫入待確認重跑() {
    for action in [WriteAction::RerunFailedJobs, WriteAction::RerunAll] {
        let h = create(|_| {});
        h.drain().await;

        assert_eq!(send(&h, action, FAILED_RUN_ID).await.outcome, WriteOutcome::Accepted);

        // 拿到結果就直接寫進 DB，不經下一步（結束前一刻送出的重跑也不漏記）。
        assert_eq!(pending_reruns(&h), [pending_rerun(FAILED_RUN_ID, fake_data::REPO_ID, now(&h))]);
    }
}

#[tokio::test]
async fn 重跑結果不確定也寫入待確認重跑() {
    let h = create(|_| {});
    h.drain().await;
    h.github.override_path(RERUN_FAILED_PATH, |_, _| Err(TransportError::new("模擬的連線中斷")));

    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Uncertain);

    assert_eq!(pending_reruns(&h), [pending_rerun(FAILED_RUN_ID, fake_data::REPO_ID, now(&h))]);
}

#[tokio::test]
async fn 待確認重跑寫入失敗仍回受理並排e6() {
    let h = create(|_| {});
    h.drain().await;
    h.execute(
        "CREATE TRIGGER block_pending BEFORE INSERT ON pending_reruns BEGIN SELECT RAISE(ABORT, '測試注入的寫入失敗'); END;",
    );

    let result = rerun(&h).await;

    assert_eq!(result.outcome, WriteOutcome::Accepted);
    assert!(h.error_log_text().contains("測試注入的寫入失敗"));
    assert_eq!(pending_reruns(&h), []);

    let before = h.github.api_requests().len();
    assert_eq!(h.step().await, 1);
    assert_eq!(h.github.api_requests()[before], FAILED_DETAIL_PATH);
}

#[tokio::test]
async fn 取消不寫待確認重跑() {
    let h = create(add_running);
    h.drain().await;

    let result = cancel_running(&h).await;

    assert_eq!(result.outcome, WriteOutcome::Accepted);
    assert_eq!(result.status_code, i32::from(ACCEPTED));
    assert_eq!(h.github.posts(), [CANCEL_PATH]);
    assert_eq!(pending_reruns(&h), []);
}

#[tokio::test]
async fn 有回應的寫入都用使用者優先序排一次e6() {
    for expected in [WriteOutcome::Accepted, WriteOutcome::Rejected, WriteOutcome::Uncertain] {
        let h = create(|_| {});
        h.drain().await;
        if expected == WriteOutcome::Rejected {
            h.github.override_error(RERUN_FAILED_PATH, CONFLICT, "Conflict");
        } else if expected == WriteOutcome::Uncertain {
            h.github.override_path(RERUN_FAILED_PATH, |_, _| Err(TransportError::new("模擬的連線中斷")));
        }

        assert_eq!(rerun(&h).await.outcome, expected);

        // 同一刻全量刷新：探測、runs、PR 清單都到期，E6 仍排在最前面（P1 §6.3 第 1 級）。
        h.engine().post(EngineCommand::RefreshAll);
        let before = h.github.api_requests().len();
        assert_eq!(h.step().await, 1);
        assert_eq!(h.github.api_requests()[before], FAILED_DETAIL_PATH);

        h.drain().await;
        assert_eq!(h.github.count(FAILED_DETAIL_PATH), 1);
    }
}

// ── 錯誤、結束與 log ──────────────────────────────────────────────

#[tokio::test]
async fn 前一個使用者操作的結果套用失敗時寫入的結果照常套用() {
    let h = create(|_| {});
    h.drain().await;
    h.execute(
        "CREATE TRIGGER block_account BEFORE INSERT ON account BEGIN SELECT RAISE(ABORT, '測試注入的寫入失敗'); END;",
    );

    // 檢查連線的 E1 成功時交給下一步記下帳號（寫 DB 會失敗），接著寫入的結果也交給下一步。
    assert!(h.engine().check_connection(&Cancel::none()).await.unwrap().ok);
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);

    // 同一步依序套用：前一個失敗只寫 error.log，寫入的結果照常套用（E6 照排、送出中在這一步發布快照後移除）。
    let before = h.github.api_requests().len();
    assert_eq!(h.step().await, 1);
    assert!(h.error_log_text().contains("測試注入的寫入失敗"));
    assert_eq!(h.github.api_requests()[before], FAILED_DETAIL_PATH);
    assert_not_in_flight(&h);
}

#[tokio::test]
async fn 未預期例外時清除送出中() {
    let h = create(|_| {});
    h.drain().await;
    let thrown = AtomicBool::new(false);
    h.github.on_request(move |request| {
        if request.method == Method::Post && !thrown.swap(true, Ordering::Relaxed) {
            panic!("測試注入的未預期例外");
        }
    });

    let result = rerun(&h).await;

    // 交給傳輸層之後才發生：請求可能已經送到，當成結果不確定（第二階段 spec §5.2），寫 error.log。
    assert_eq!(result.outcome, WriteOutcome::Uncertain);
    assert!(h.error_log_text().contains("測試注入的未預期例外"));

    h.step().await;
    assert_eq!(banner_kind(&h), Some(BannerKind::UnexpectedError));
    assert_not_in_flight(&h);
}

/// 還沒交給傳輸層就出錯：沒有送出。C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 放行時出錯回未送出並寫error_log() {
    let h = create(|_| {});
    h.drain().await;
    let armed = AtomicBool::new(true);
    h.clock.before_utc_now(move || {
        // 放行時記下送出的時間，是這條路徑上第一次讀牆鐘。
        if armed.swap(false, Ordering::Relaxed) {
            panic!("測試注入的未預期例外");
        }
    });

    let result = rerun(&h).await;

    assert_not_sent(&result, NotSentReason::Unexpected);
    let log = h.error_log_text();
    assert!(log.contains("送出寫入") && log.contains("測試注入的未預期例外"), "{log}");
    assert!(h.github.posts().is_empty());
    assert_eq!(pending_reruns(&h), []);
    assert_not_in_flight(&h);

    h.step().await;
    assert_eq!(banner_kind(&h), Some(BannerKind::UnexpectedError));
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 0);
}

/// 已經收到回應、套用時才出錯：請求可能已經生效，照樣記成待確認。
/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 收到回應之後才出錯回結果不確定() {
    let h = create(|_| {});
    h.drain().await;
    let answered = Arc::new(AtomicBool::new(false));
    let failing = answered.clone();
    h.clock.before_utc_now(move || assert!(!failing.load(Ordering::Relaxed), "測試注入的未預期例外"));
    h.github.override_path(RERUN_FAILED_PATH, move |github, _| {
        // 假 GitHub 組回應時也讀時間，組好之後才開始出錯。
        let reply = github.error(TOO_MANY_REQUESTS, "rate limited", &[("retry-after", "60")]);
        answered.store(true, Ordering::Relaxed);
        Ok(reply)
    });

    let result = rerun(&h).await;
    h.clock.clear_before_utc_now();

    assert_eq!(result.outcome, WriteOutcome::Uncertain);
    assert_eq!(result.rejected, None);
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::RateLimitPaused);
    assert_eq!(pending_reruns(&h).len(), 1);
}

/// 結束時被取消不是未預期的錯誤：error.log 沒有任何一筆例外。
#[track_caller]
fn assert_no_errors_logged(h: &EngineHarness) {
    let log = h.error_log_text();
    assert!(!log.contains("Exception") && !log.contains("Panic"), "{log}");
}

#[tokio::test]
async fn 程式結束時等待中的寫入回未送出() {
    let h = create(|_| {});
    h.drain().await;
    h.fill_request_window().await;
    let write = start_rerun(&h).await;
    assert!(!write.is_finished());

    guarded(h.engine().dispose()).await;

    // App 結束時被取消：不送、不當成未預期錯誤（App 不顯示，同複製 log）。
    assert_not_sent(&finished(write).await, NotSentReason::ShuttingDown);
    assert!(h.github.posts().is_empty());
    assert_no_errors_logged(&h);
}

#[tokio::test]
async fn 程式結束時送出中的重跑回結果不確定而且已寫入待確認重跑() {
    let h = create(|_| {});
    h.drain().await;
    let post = hold_posts(&h);
    let write = start_rerun(&h).await;
    guarded(post.seen()).await;

    // POST 已經交給傳輸層才結束 App：請求可能已經生效（第二階段 spec §5.2）。dispose 等這個寫入結束，
    // 結束時 pending_reruns 已經寫好，重新啟動後才能接著追（§5.3 第 2 點）。
    guarded(h.engine().dispose()).await;
    assert_eq!(pending_reruns(&h).iter().map(|row| row.run_id).collect::<Vec<_>>(), [FAILED_RUN_ID]);

    assert_eq!(finished(write).await.outcome, WriteOutcome::Uncertain);
    assert_no_errors_logged(&h);
}

/// 結束期間才發生的錯誤不寫 error.log；可能已經送出，照樣寫進 pending_reruns。
/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 程式結束時送出中的重跑出錯也回結果不確定而且不寫error_log() {
    let h = create(|_| {});
    h.drain().await;
    h.github.override_path(RERUN_FAILED_PATH, |_, _| panic!("測試注入的未預期例外"));
    let post = hold_posts(&h);
    let write = start_rerun(&h).await;
    guarded(post.seen()).await;

    // 這裡不讓出執行緒：開始釋放之後，被放行的請求才輪得到，而且在看到取消之前就出錯。
    post.release();
    guarded(h.engine().dispose()).await;

    assert_eq!(finished(write).await.outcome, WriteOutcome::Uncertain);
    assert_eq!(pending_reruns(&h).len(), 1);
    assert_no_errors_logged(&h);
}

/// 在另一條工作上送出重跑，用 `cancel` 取消。
fn start_cancellable_rerun(h: &EngineHarness, cancel: &CancellationToken) -> JoinHandle<WriteResult> {
    let (engine, cancel) = (h.engine(), Cancel::from(cancel.clone()));
    tokio::spawn(async move {
        let write = engine.send_write(WriteAction::RerunFailedJobs, fake_data::REPO_ID, FAILED_RUN_ID, 1, &cancel);
        write.await.expect("a write result")
    })
}

/// 呼叫端取消和程式結束一樣：交給傳輸層之前是未送出，之後是結果不確定。
/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 呼叫端取消時依有沒有送出回未送出或結果不確定() {
    // 排隊中。
    let h = create(|_| {});
    h.drain().await;
    h.fill_request_window().await;
    let cancel = CancellationToken::new();
    let write = start_cancellable_rerun(&h, &cancel);
    settle().await;
    // 同一刻也到了截止時間：先算取消，同 C# 的 catch 順序（C# 的計時器回呼是同步的，排不出同一刻，這一點沒有問過）。
    h.clock.advance(tuning::MUTATIVE_MAX_QUEUE_WAIT);
    cancel.cancel();
    assert_not_sent(&finished(write).await, NotSentReason::ShuttingDown);
    assert!(h.github.posts().is_empty());
    assert_not_in_flight(&h);
    assert_no_errors_logged(&h);

    // 收到 401、正在重新取得 token：伺服器沒有執行。
    let h = create(|_| {});
    h.drain().await;
    h.github.override_error(RERUN_FAILED_PATH, UNAUTHORIZED, "Bad credentials");
    let cancel = CancellationToken::new();
    let cancelled = cancel.clone();
    h.tokens.waits(async move {
        cancelled.cancelled().await;
        Err(CoreError::Cancelled)
    });
    let write = start_cancellable_rerun(&h, &cancel);
    settle().await;
    assert_eq!(h.github.posts().len(), 1);
    cancel.cancel();
    assert_not_sent(&finished(write).await, NotSentReason::ShuttingDown);
    assert_eq!(pending_reruns(&h), []);
    assert_no_errors_logged(&h);

    // 等回應中。
    let h = create(|_| {});
    h.drain().await;
    let post = hold_posts(&h);
    let cancel = CancellationToken::new();
    let write = start_cancellable_rerun(&h, &cancel);
    guarded(post.seen()).await;
    cancel.cancel();
    assert_eq!(finished(write).await.outcome, WriteOutcome::Uncertain);
    assert_eq!(pending_reruns(&h).len(), 1);
    assert_no_errors_logged(&h);
}

#[tokio::test]
async fn api_log有一行post而且沒有token() {
    let h = create(|_| {});
    h.drain().await;

    rerun(&h).await;

    let log = h.api_log_text();
    let posts: Vec<_> = log.lines().filter(|line| line.contains("\tPOST\t")).collect();
    assert_eq!(posts.len(), 1);
    assert!(posts[0].contains(&format!("\tPOST\t{RERUN_FAILED_PATH}\t201\t")), "{}", posts[0]);
    assert!(!log.contains(FAKE_TOKEN));
    assert!(!log.contains("Bearer"));
}

// ── 發布時釋放（controller 的 ruling：只在 build_snapshot 成功發布時釋放）──

/// 改名失敗靠 Windows 的檔案共用規則（開著的檔案沒有允許刪除就不能改名），所以只在 Windows 上執行。
#[cfg(windows)]
#[tokio::test]
async fn 資料庫重建等待期間發布的快照不釋放送出中() {
    use crate::write_support::hold_database;
    use iigy_test_support::engine_harness::start;

    let h = create(|_| {});
    h.drain().await;
    h.corrupt_table("workflows");

    // 另一個程式開著 cache.db（沒有允許刪除），改名重建一定失敗。
    let held = hold_database(&h);

    // E4 第 1 頁多了一筆 run：重新讀這個 repo 的資料時遇到損毀，改名重建失敗而退避；之後每一步沿用上一份快照的內容。
    let created = start() + TimeSpan::from_mins(1);
    let run = fake_data::run(9003, 44, "completed", Some("success"), created).updated(start() + TimeSpan::from_mins(2));
    h.main.runs.lock().insert(0, run);
    h.advance(tuning::QUIET_MAX).await;
    assert!(h.error_log_text().contains("重建快取資料庫"));

    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    for _ in 0..CARRY_OVER_STEPS {
        h.step().await;
    }

    // 沿用的查表沒有這筆待確認的操作：這種快照發布時不能移除送出中，否則再按一次就會再送（第二階段 spec §5.3 第 2 點）。
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::InFlight);
    assert_eq!(h.github.posts().len(), 1);
    drop(held);

    // 重建成功、build_snapshot 重新組出快照並發布之後才移除。
    h.advance(tuning::REPO_ERROR_BACKOFF_MAX).await;
    assert_eq!(banner_kind(&h), Some(BannerKind::DatabaseRecovered));
    assert!(h.last().actions.contains_key(&FAILED_RUN_ID));
    assert_not_in_flight(&h);
    assert_eq!(h.github.posts().len(), 1);
}
