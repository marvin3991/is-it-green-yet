//! 寫入（第二階段 spec §3～§6）的測試共用的情境與小工具；C# 版在三個測試類別各寫一份。

use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use iigy_core::cancel::Cancel;
use iigy_core::data::PendingRerun;
use iigy_core::engine::{BannerKind, NotSentReason, WriteOutcome, WriteResult};
use iigy_core::github::WriteAction;
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_test_support::engine_harness::start;
use iigy_test_support::fake_data::{self, Item};
use iigy_test_support::{EngineHarness, settle};
use tokio::task::JoinHandle;

/// 一天前失敗的 run。
pub const FAILED_RUN_ID: i64 = 9001;
/// 進行中的 run。
pub const RUNNING_RUN_ID: i64 = 9002;

pub const FAILED_DETAIL_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9001";
pub const RUNNING_DETAIL_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9002";
pub const RERUN_FAILED_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9001/rerun-failed-jobs";
pub const CANCEL_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9002/cancel";

/// 背景工作的保險上限；正常情況下等待的條件都會立刻成立，不靠時間流逝。
const GUARD: Duration = Duration::from_secs(30);

// ── 情境 ──────────────────────────────────────────────────────────

pub fn now(h: &EngineHarness) -> DateTimeOffset {
    h.clock.utc_now()
}

pub fn one_day_ago() -> DateTimeOffset {
    start() - TimeSpan::from_days(1)
}

/// 一天前失敗、可以重跑的 run，main 分支。
pub fn failed_run() -> Item {
    fake_data::run(FAILED_RUN_ID, 42, "completed", Some("failure"), one_day_ago())
        .updated(one_day_ago() + TimeSpan::from_mins(5))
}

/// 寫入功能打開、預設 repo 的 E4 第 1 頁有 [`failed_run`]；`arrange` 在建立引擎之前呼叫。
pub fn create(arrange: impl FnOnce(&EngineHarness)) -> EngineHarness {
    EngineHarness::create(|h| {
        h.change_settings(|settings| settings.allow_write_actions = true);
        h.main.runs.lock().push(failed_run());
        arrange(h);
    })
}

/// 另一筆進行中的 run（9002，E4 第 1 頁），可以取消。
pub fn add_running(h: &EngineHarness) {
    let created = start() - TimeSpan::from_mins(5);
    h.main.runs.lock().push(fake_data::run(RUNNING_RUN_ID, 43, "in_progress", None, created));
}

/// 假 GitHub 上的這一筆 run；改它的欄位，之後的回應就是新的內容。
pub fn run_item(h: &EngineHarness, run_id: i64) -> Item {
    h.main.all_runs().into_iter().find(|run| run.id() == run_id).expect("the run is on the fake GitHub")
}

/// 另一個程式開著 cache.db，沒有允許刪除：放掉回傳值之前，改名與刪除都會失敗。
#[cfg(windows)]
pub fn hold_database(h: &EngineHarness) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;

    /// `FILE_SHARE_READ | FILE_SHARE_WRITE`，沒有 `FILE_SHARE_DELETE`。
    const SHARE_READ_WRITE: u32 = 1 | 2;
    std::fs::OpenOptions::new().read(true).share_mode(SHARE_READ_WRITE).open(h.database_path()).expect("cache.db")
}

// ── 送出寫入 ──────────────────────────────────────────────────────

/// 加上保險上限：實作錯誤地卡在等待時（例如測試沒有推進時間的寫入間隔），測試失敗而不是一直等。
pub async fn guarded<T>(work: impl Future<Output = T>) -> T {
    tokio::time::timeout(GUARD, work).await.expect("等待的條件一直沒有成立")
}

pub async fn send_to(
    h: &EngineHarness,
    action: WriteAction,
    repo_id: i64,
    run_id: i64,
    expected_attempt: i32,
) -> WriteResult {
    guarded(h.engine().send_write(action, repo_id, run_id, expected_attempt, &Cancel::none()))
        .await
        .expect("a write result")
}

/// 預設的 repo、第 1 次嘗試。
pub async fn send(h: &EngineHarness, action: WriteAction, run_id: i64) -> WriteResult {
    send_to(h, action, fake_data::REPO_ID, run_id, 1).await
}

pub async fn rerun(h: &EngineHarness) -> WriteResult {
    send(h, WriteAction::RerunFailedJobs, FAILED_RUN_ID).await
}

pub async fn cancel_running(h: &EngineHarness) -> WriteResult {
    send(h, WriteAction::Cancel, RUNNING_RUN_ID).await
}

/// 在另一條工作上送出寫入，回傳時已經跑到不能再跑為止（C# 的 async 方法一呼叫就開始跑）。結果用 [`finished`] 拿。
pub async fn start_send(h: &EngineHarness, action: WriteAction, run_id: i64) -> JoinHandle<WriteResult> {
    let engine = h.engine();
    let write = tokio::spawn(async move {
        engine.send_write(action, fake_data::REPO_ID, run_id, 1, &Cancel::none()).await.expect("a write result")
    });
    settle().await;
    write
}

pub async fn start_rerun(h: &EngineHarness) -> JoinHandle<WriteResult> {
    start_send(h, WriteAction::RerunFailedJobs, FAILED_RUN_ID).await
}

pub async fn finished<T>(work: JoinHandle<T>) -> T {
    guarded(work).await.expect("the task does not panic")
}

/// 第一次檢查就停下的寫入：不排隊、不等節流器就回傳。第一次 poll 還沒完成代表進了等待，直接失敗。
pub fn immediately(write: impl Future<Output = WriteResult>) -> WriteResult {
    match pin!(write).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("這個寫入應該在第一次檢查就回傳，不排隊等待。"),
    }
}

// ── 看結果 ────────────────────────────────────────────────────────

#[track_caller]
pub fn assert_not_sent(result: &WriteResult, reason: NotSentReason) {
    assert_eq!(result.outcome, WriteOutcome::NotSent);
    assert_eq!(result.not_sent, Some(reason));
    assert_eq!(result.status_code, 0);
    assert_eq!(result.rejected, None);
}

pub fn banner_kind(h: &EngineHarness) -> Option<BannerKind> {
    h.last().banner.as_ref().map(|banner| banner.kind)
}

/// 第 `before` 個請求之後（不含之前的）有沒有送過 `path`。
pub fn requested_since(h: &EngineHarness, before: usize, path: &str) -> bool {
    h.github.api_requests()[before..].iter().any(|request| request == path)
}

pub fn pending_reruns(h: &EngineHarness) -> Vec<PendingRerun> {
    h.cache.get_pending_reruns(|_, _| {}).expect("pending_reruns")
}

/// 第 1 次嘗試的重跑在 `requested_at` 送出之後，pending_reruns 的一列。
pub fn pending_rerun(run_id: i64, repo_id: i64, requested_at: DateTimeOffset) -> PendingRerun {
    PendingRerun { run_id, repo_id, previous_attempt: 1, requested_at, notify: true }
}
