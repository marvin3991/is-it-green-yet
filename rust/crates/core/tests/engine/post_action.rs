//! 操作後追蹤（MonitorEnginePostActionTests.cs；第二階段 spec §6、§8）：重跑等新的 attempt（放棄條件、重新啟動後接著追）、
//! 取消中與強制取消、被拒只查一次 E6、重跑後自動「完成時通知我」與 ETA 樣本。

use std::sync::{Arc, Weak};

use iigy_core::data::PendingRerun;
use iigy_core::discovery::SkipReason;
use iigy_core::engine::{
    ActionBlock, BannerKind, CancellingInfo, EngineCommand, MonitorEngine, NotSentReason, WriteOutcome, WriteResult,
};
use iigy_core::filtering::RunRow;
use iigy_core::github::WriteAction;
use iigy_core::hooks::called_from;
use iigy_core::http::{Method, TransportError};
use iigy_core::models::{RefreshMode, RepoOverride};
use iigy_core::notifications::NotificationKind;
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::EngineHarness;
use iigy_test_support::engine_harness::{LIST_A_PATH, PROBE_A_PATH, start};
use iigy_test_support::fake_data::{self, Item, REPO_ID, complete};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

#[cfg(windows)]
use crate::write_support::hold_database;
use crate::write_support::{
    CANCEL_PATH, FAILED_DETAIL_PATH, FAILED_RUN_ID, RERUN_FAILED_PATH, RUNNING_DETAIL_PATH, RUNNING_RUN_ID,
    add_running, assert_not_sent, banner_kind, cancel_running, create, failed_run, finished, guarded, immediately, now,
    one_day_ago, pending_rerun, pending_reruns, requested_since, rerun, run_item, send, send_to, start_rerun,
    start_send,
};

/// 別人進行中的 run（[`add_others_running`]）。
const OTHERS_RUN_ID: i64 = 9003;

/// 另一個帳號：它的 run 成功不會觸發 N2。
const BOB_ID: i64 = 1002;
const BOB_LOGIN: &str = "bob";

const FORCE_CANCEL_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9002/force-cancel";

/// 沒有開啟中 PR 的功能分支：上面的 run 不屬於任何追蹤鍵（P1 §7.2），失敗不會觸發 N1。
const UNTRACKED_BRANCH: &str = "feature/x";

/// 啟動時略過 pending_reruns 讀不懂的一列時 error.log 的標題（post_action.rs），後面接「（run N）」。
const PENDING_RERUN_SKIPPED_TITLE: &str = "略過讀不懂的待確認重跑";

/// 單一失敗 run 的提示標題（預設語言）。
const FAILURE_TOAST_TITLE: &str = "失敗：octo-org/sample-app · CI #42";

/// 單一成功 run 的提示標題（預設語言）。
const SUCCESS_TOAST_TITLE: &str = "成功：octo-org/sample-app · CI #42";
const RUNNING_SUCCESS_TITLE: &str = "成功：octo-org/sample-app · CI #43";
const OTHERS_SUCCESS_TITLE: &str = "成功：octo-org/sample-app · CI #44";

/// pending_reruns 裡 repo 不在清單上的一列（舊版本留下的孤兒）。
const ORPHAN_RUN_ID: i64 = 7777;
const ORPHAN_REPO_ID: i64 = 999999;

/// 設定不納入 fork 時，靠強制納入才監看的 fork。
const FORK_REPO_ID: i64 = 2100;
const FORK_NAME: &str = "octo-org/forked-tool";
const FORK_RUN_ID: i64 = 9100;

/// 設定不納入協作 repo 時，靠強制納入才監看的協作 repo；擁有者不是我。
const COLLABORATOR_REPO_ID: i64 = 2006;
const COLLABORATOR_NAME: &str = "carol/shared-tool";
const COLLABORATOR_OWNER_ID: i64 = 4001;
const COLLABORATOR_RUN_ID: i64 = 9401;

/// 重建後重讀 DB 時讀不到的表：`load_from_database` 在帳號、repo 與狀態之後、「完成時通知我」的標記之前讀它；
/// 監看的其他步驟不讀不寫（只有靜音與強制納入會寫），刪掉之後不影響後面的監看。
const UNREADABLE_TABLE: &str = "repo_overrides";

/// 讀 [`UNREADABLE_TABLE`] 時 SQLite 的錯誤訊息（SQLITE_ERROR，不是損毀）。
const UNREADABLE_TABLE_ERROR: &str = "no such table: repo_overrides";

const CONFLICT: u16 = 409;
const SERVER_ERROR: u16 = 500;
const NOT_FOUND: u16 = 404;

/// 重跑確認與取消前 5 分鐘的 E6 間隔：`ACTIVE_REPO_INTERVAL` × k（額度充足，k = 1）。
const INTERVAL: TimeSpan = tuning::ACTIVE_REPO_INTERVAL;

const ONE_MINUTE: TimeSpan = TimeSpan::from_mins(1);

/// 離下一次寫入 repos 表還有多久時送出寫入：短於 `HTTP_TIMEOUT`，重建會發生在 POST 還在等回應的時候。
const SOON: TimeSpan = TimeSpan::from_secs(10);

/// 重跑的第 2 次嘗試跑了多久（耗時的期望值）。
const RERUN_DURATION: TimeSpan = TimeSpan::from_mins(3);

const MUTED: RepoOverride = RepoOverride { muted: true, force_included: false };
const FORCE_INCLUDED: RepoOverride = RepoOverride { muted: false, force_included: true };

// ── 情境 ──────────────────────────────────────────────────────────

/// 9001 不在 E4 第 1 頁：只有預設分支補抓（E5）查得到，P1 的輪詢不會再查這筆已完成的 run（spec §6.1）。
fn move_off_first_page(h: &EngineHarness) {
    h.main.runs.lock().clear();
    h.main.older_runs.lock().push(failed_run());
}

/// 9001 在沒有追蹤鍵的分支上（E4 第 1 頁）。
fn use_untracked_branch(h: &EngineHarness) {
    *h.main.runs.lock() = vec![failed_run().branch(UNTRACKED_BRANCH).sha(fake_data::FEATURE_SHA)];
}

/// 另一個帳號在沒有追蹤鍵的分支上進行中的 run（9003，E4 第 1 頁）：成功不觸發 N2、失敗不觸發 N1，
/// 完成時只有「完成時通知我」會通知（N3）。
fn add_others_running(h: &EngineHarness) {
    h.main.runs.lock().push(
        fake_data::run(OTHERS_RUN_ID, 44, "in_progress", None, start() - TimeSpan::from_mins(5))
            .branch(UNTRACKED_BRANCH)
            .sha(fake_data::FEATURE_SHA)
            .actor(BOB_ID, BOB_LOGIN),
    );
}

/// GitHub 開始新的一次嘗試：run_attempt 加 1、回到進行中，run_started_at 重設。
fn start_new_attempt(run: &Item, at: DateTimeOffset) {
    let attempt = run.get("run_attempt").as_i64().expect("run_attempt");
    run.set("run_attempt", attempt + 1);
    run.set("status", "in_progress");
    run.set("conclusion", Value::Null);
    run.set("run_started_at", fake_data::time(at));
    run.set("updated_at", fake_data::time(at));
}

/// 9001 開始第 2 次嘗試。
fn start_second_attempt(h: &EngineHarness) -> Item {
    let run = run_item(h, FAILED_RUN_ID);
    start_new_attempt(&run, now(h));
    run
}

async fn watch_others_run(h: &EngineHarness) {
    h.engine().post(EngineCommand::SetWatched { run_id: OTHERS_RUN_ID, watched: true });
    h.step().await;
}

async fn set_override(h: &EngineHarness, repo_id: i64, value: RepoOverride) {
    h.post_and_drain(EngineCommand::SetOverride { repo_id, value }).await;
}

async fn mute(h: &EngineHarness) {
    set_override(h, REPO_ID, MUTED).await;
    assert!(!h.repo_row(REPO_ID).monitored);
}

async fn unmute(h: &EngineHarness) {
    set_override(h, REPO_ID, RepoOverride::NONE).await;
    assert!(h.repo_row(REPO_ID).monitored);
}

/// 寫入的 POST 還在等回應時（寫入不經過步驟的閘門）做 `while_in_flight`，做完才放行。
/// 回傳時寫入路徑已經跑完，結果還沒套用：下一步才套用（`user_effects`）。
///
/// `while_in_flight` 推進的時間要短於 `HTTP_TIMEOUT`，否則 POST 會逾時。C# 的假 GitHub 不理會取消，擋再久都還是受理；
/// 要等更久的情境在送出之前先推進到只差一點（[`SOON`]）。
async fn answer_after(
    h: &EngineHarness,
    action: WriteAction,
    run_id: i64,
    while_in_flight: impl Future<Output = ()>,
) -> WriteResult {
    let post = h.github.hold(|request| request.method == Method::Post);
    let write = start_send(h, action, run_id).await;
    guarded(post.seen()).await;
    let sent_at = h.clock.timestamp();
    while_in_flight.await;
    assert!(h.clock.elapsed_since(sent_at) < tuning::HTTP_TIMEOUT, "POST 已經逾時，測不到回應晚到的情境");
    post.release();
    let result = finished(write).await;
    h.github.clear_on_request();
    result
}

/// 每次推進一個 tick 跑一步，直到 `done` 成立。
async fn tick_until(h: &EngineHarness, done: impl Fn(&EngineHarness) -> bool) {
    // 下一次寫入 repos 表最晚在 QUIET_MAX 之內，多留一倍餘裕。
    let limit = 2 * (tuning::QUIET_MAX / tuning::ENGINE_TICK) as usize;
    let mut steps = 0;
    while !done(h) {
        assert!(steps < limit);
        h.clock.advance(tuning::ENGINE_TICK);
        h.step().await;
        steps += 1;
    }
}

/// 清單抓回來時第 6 條把預設的 repo 算成過舊、還沒轉回監看。
fn main_repo_is_stale(h: &EngineHarness) -> bool {
    let last = h.last();
    let row = last.repos.iter().find(|row| row.repo.id == REPO_ID);
    row.is_some_and(|row| !row.monitored && row.reason == SkipReason::Stale)
}

// ── 資料庫重建 ────────────────────────────────────────────────────

/// 每次改名重建之後記下的 API 請求數；第 n 筆是第 n 次重建。
struct Rebuilds(Arc<Mutex<Vec<usize>>>);

impl Rebuilds {
    fn happened(&self) -> bool {
        !self.0.lock().is_empty()
    }

    fn request_counts(&self) -> Vec<usize> {
        self.0.lock().clone()
    }
}

/// 每次改名重建之後、寫回與重讀之前（`ResetAfterDatabaseRecovery` 一開始讀時間），記下當時已經送出的 API 請求數；
/// 第一次另外對新的資料庫做 `first`（C# 測試的 `BlockInsertsAfterRebuild`、`OnceAfterRebuild` 與 `RequestsAtRebuilds`）。
fn after_rebuild(h: &Arc<EngineHarness>, first: impl Fn(&EngineHarness) + Send + Sync + 'static) -> Rebuilds {
    let counts: Arc<Mutex<Vec<usize>>> = Arc::default();
    let recorded = counts.clone();
    // 掛鉤放在時鐘裡，時鐘屬於 h：拿 Weak 才不會互相抓著。
    let h: Weak<EngineHarness> = Arc::downgrade(h);
    let clock = h.upgrade().expect("the harness is alive").clock.clone();
    clock.before_utc_now(move || {
        if !called_from("ResetAfterDatabaseRecovery") {
            return;
        }
        let Some(h) = h.upgrade() else { return };
        let rebuild = {
            let mut counts = recorded.lock();
            if counts.len() as i64 >= h.engine().database_rebuild_count() {
                return;
            }
            counts.push(h.github.api_requests().len());
            counts.len()
        };
        if rebuild == 1 {
            first(&h);
        }
    });
    Rebuilds(counts)
}

/// 在資料庫建 trigger，擋住 `table` 的新增。
fn block_inserts(h: &EngineHarness, table: &str, message: &str) {
    h.execute(&format!(
        "CREATE TRIGGER block_{table} BEFORE INSERT ON {table} BEGIN SELECT RAISE(ABORT, '{message}'); END;"
    ));
}

/// 刪掉 [`UNREADABLE_TABLE`]：重讀 DB 讀到它時回報不是損毀類的 SQLite 錯誤。
fn drop_unreadable_table(h: &EngineHarness) {
    h.execute(&format!("DROP TABLE {UNREADABLE_TABLE};"));
}

fn corrupt_unreadable_table(h: &EngineHarness) {
    h.corrupt_table(UNREADABLE_TABLE);
}

/// 留了幾份損毀的資料庫備份。
fn backups(h: &EngineHarness) -> usize {
    let names =
        std::fs::read_dir(h.workspace.root()).expect("workspace").map(|entry| entry.expect("entry").file_name());
    names
        .filter(|name| {
            let name = name.to_string_lossy();
            name.starts_with("cache.db.corrupt-") && name.ends_with(".bak")
        })
        .count()
}

/// 下一次寫入 repos 表（記下成功時間）時讀到損毀：改名重建，並跑完重建後的第一輪清單。
async fn rebuild(h: &EngineHarness) {
    let rebuilds = h.engine().database_rebuild_count();
    h.corrupt_table("repos");
    h.advance(tuning::QUIET_MAX).await;
    assert_eq!(h.engine().database_rebuild_count(), rebuilds + 1);
    assert!(h.last().repo_list_fetched);
}

/// 重跑已追蹤之後 repo 不再列出、資料庫重建：重建清空了 `repos`，這個 repo 不在 `finish_round` 的 known 裡，輪不到 `remove_repo`。
/// 跑完時重建後的第一輪清單已經抓完。
async fn rebuild_while_unlisted(h: &EngineHarness) {
    h.drain().await;
    assert_eq!(rerun(h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
    h.main.set_listed(false);

    rebuild(h).await;

    assert_eq!(h.cache.get_repos().unwrap(), []);
}

// ── 看結果 ────────────────────────────────────────────────────────

fn row(h: &EngineHarness, run_id: i64) -> RunRow {
    h.last().rows.iter().find(|row| row.run.id == run_id).cloned().expect("the run is in the snapshot")
}

fn is_watched(h: &EngineHarness, run_id: i64) -> bool {
    h.last().watched_run_ids.contains(&run_id)
}

fn is_watched_in_database(h: &EngineHarness, run_id: i64) -> bool {
    h.cache.get_watched().unwrap().contains(&run_id)
}

fn rerun_failed_block(h: &EngineHarness) -> ActionBlock {
    h.last().actions[&FAILED_RUN_ID].rerun_failed_jobs
}

fn is_listed_in_database(h: &EngineHarness, repo_id: i64) -> bool {
    h.cache.get_repos().unwrap().iter().any(|repo| repo.id == repo_id)
}

fn pending_run_ids(h: &EngineHarness) -> Vec<i64> {
    pending_reruns(h).iter().map(|row| row.run_id).collect()
}

fn toast_titles(h: &EngineHarness) -> Vec<String> {
    h.toasts().into_iter().map(|toast| toast.title).collect()
}

/// notified 表裡這一組 (run_id, run_attempt) 記的通知種類；沒有這一列或種類是 null 時是 `None`。
fn notified_kind(h: &EngineHarness, run_id: i64, attempt: i32) -> Option<String> {
    Connection::open(h.database_path())
        .and_then(|connection| {
            connection
                .query_row(
                    "SELECT kind FROM notified WHERE run_id = ?1 AND run_attempt = ?2;",
                    (run_id, attempt),
                    |row| row.get(0),
                )
                .optional()
        })
        .expect("notified")
        .flatten()
}

#[track_caller]
fn assert_second_attempt_notified_as_watched(h: &EngineHarness) {
    assert_eq!(notified_kind(h, FAILED_RUN_ID, 2).as_deref(), Some(NotificationKind::WatchedRunDone.name()));
}

/// 別人的 run 完成之後照常發 N3、取消標記；這段期間監看沒有停。
async fn assert_watched_run_still_notifies(h: &EngineHarness) {
    complete(&run_item(h, OTHERS_RUN_ID), "success", now(h));
    let before = h.github.api_requests().len();
    h.advance_in_steps(ONE_MINUTE, INTERVAL).await;

    assert_eq!(toast_titles(h), [OTHERS_SUCCESS_TITLE]);
    assert!(!is_watched(h, OTHERS_RUN_ID));
    assert!(requested_since(h, before, PROBE_A_PATH));
}

/// 記憶體裡的帳號照常沿用：自己的 run 成功照常發 N2（比對 actor.id，spec §9.1）；這段期間監看沒有停。
async fn assert_my_run_still_notifies(h: &EngineHarness) {
    complete(&run_item(h, RUNNING_RUN_ID), "success", now(h));
    let before = h.github.api_requests().len();
    h.advance_in_steps(ONE_MINUTE, INTERVAL).await;

    assert_eq!(toast_titles(h), [RUNNING_SUCCESS_TITLE]);
    assert!(requested_since(h, before, PROBE_A_PATH));
}

/// repo 已經不在 repos 表裡：pending_reruns 沒有留下這筆重跑，改名重建與重新啟動之後也沒有（重新啟動後讀回不會排 E6，永遠清不掉）。
async fn assert_no_orphan_pending_rerun(h: &EngineHarness) {
    h.drain().await;
    assert!(!is_listed_in_database(h, REPO_ID));
    assert_no_pending_rerun(h).await;
}

/// pending_reruns 是空的，改名重建與重新啟動之後也是。
async fn assert_no_pending_rerun(h: &EngineHarness) {
    assert_eq!(pending_reruns(h), []);

    // 記憶體裡也沒有追蹤這一筆：有的話改名重建時 write_back_pending_reruns 會把孤兒列寫回新的資料庫。要在重新啟動之前驗（重新啟動會清掉記憶體）。
    let rebuilds = h.engine().database_rebuild_count();
    h.corrupt_table("status_snapshot");
    h.advance(tuning::STATUS_HEARTBEAT_INTERVAL).await;
    h.drain().await;
    assert!(h.engine().database_rebuild_count() > rebuilds);
    assert_eq!(pending_reruns(h), []);

    h.restart().await;
    h.drain().await;
    assert_eq!(pending_reruns(h), []);
}

// ── 重跑：一直追到新的 attempt（第二階段 spec §6.1、§6.2）────────────

#[tokio::test]
async fn 重跑舊的已完成run後一定查到新的attempt() {
    let h = create(move_off_first_page);
    h.drain().await;
    assert_eq!(row(&h, FAILED_RUN_ID).run.run_attempt, 1);

    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 1);

    // GitHub 在第一次 E6 之後才開始第 2 次嘗試：本地仍顯示已完成，只有操作後追蹤的 E6 會再去查。
    start_second_attempt(&h);
    h.advance(INTERVAL).await;

    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 2);
    assert_eq!(row(&h, FAILED_RUN_ID).run.run_attempt, 2);
    assert_eq!(pending_reruns(&h), []);

    // 新的 attempt 還沒完成：轉成「完成時通知我」（spec §8.1 第 2 步）。
    assert!(is_watched(&h, FAILED_RUN_ID));
    assert!(is_watched_in_database(&h, FAILED_RUN_ID));
}

#[tokio::test]
async fn 重跑結果不確定時也繼續追到新的attempt() {
    let h = create(move_off_first_page);
    h.drain().await;
    fail_connection(&h, RERUN_FAILED_PATH);

    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Uncertain);
    assert_eq!(h.step().await, 1);
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);

    // 其實已經生效：之後的 E6 看到第 2 次嘗試。
    start_second_attempt(&h);
    h.advance(INTERVAL).await;

    assert_eq!(row(&h, FAILED_RUN_ID).run.run_attempt, 2);
    assert_eq!(pending_reruns(&h), []);
    assert!(is_watched(&h, FAILED_RUN_ID));
}

fn fail_connection(h: &EngineHarness, path: &str) {
    h.github.override_path(path, |_, _| Err(TransportError::new("模擬的連線中斷")));
}

#[tokio::test]
async fn 第一次e6還看不到新attempt時繼續追() {
    let h = create(|_| {});
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);

    // 第一次 E6（使用者操作的優先序）與之後兩次都還是第 1 次嘗試：每 ACTIVE_REPO_INTERVAL 再查一次，重跑一直停用。
    assert_eq!(h.step().await, 1);
    h.advance(INTERVAL).await;
    h.advance(INTERVAL).await;
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 3);
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);
    assert_eq!(pending_reruns(&h).len(), 1);

    start_second_attempt(&h);
    h.advance(INTERVAL).await;

    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 4);
    assert_eq!(h.last().actions[&FAILED_RUN_ID].run_attempt, 2);
    assert_eq!(rerun_failed_block(&h), ActionBlock::NotCompleted);
    assert_eq!(pending_reruns(&h), []);
}

/// GitHub 有時先把狀態改回未完成、嘗試編號還沒加 1：也算重跑已經開始（第二階段 spec §6.2）。
/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 重跑後狀態先變成未完成而嘗試編號還沒變也算開始() {
    let h = create(|_| {});
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    let run = run_item(&h, FAILED_RUN_ID);
    run.set("status", "queued");
    run.set("conclusion", Value::Null);
    assert_eq!(h.step().await, 1);

    assert_eq!(pending_reruns(&h), []);
    assert!(is_watched(&h, FAILED_RUN_ID));
    assert_eq!(rerun_failed_block(&h), ActionBlock::NotCompleted);
}

/// 額度低於 25% 時所有間隔拉長 k 倍：剩 5%，k = 5。C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 額度低時重跑的確認也拉長間隔() {
    const REMAINING: i32 = 250;
    const STRETCH: f64 = 5.0;
    let h = create(|_| {});
    h.drain().await;
    h.github.set_rate_remaining(REMAINING);
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);

    h.advance_in_steps(INTERVAL * (STRETCH - 1.0), INTERVAL).await;
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 1);
    h.advance(INTERVAL).await;
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 2);
}

/// `never_sent`：寫入那一層丟出取消以外的錯誤，可能根本沒有送出，也當成結果不確定（Task 5），照同一個放棄規則收掉，
/// 不會讓重跑在這次執行剩下的時間一直停用（controller 的 ruling）。
#[tokio::test]
async fn 放棄要超過5分鐘而且收到3次回應() {
    for never_sent in [false, true] {
        let h = create(|_| {});
        h.drain().await;
        if never_sent {
            h.github.override_path(RERUN_FAILED_PATH, |_, _| panic!("測試注入的未預期例外"));
        }

        let expected = if never_sent { WriteOutcome::Uncertain } else { WriteOutcome::Accepted };
        assert_eq!(rerun(&h).await.outcome, expected);
        assert_eq!(h.step().await, 1);

        // 30 秒內已經收到 3 次回應，但送出還不到 RERUN_CONFIRM_TIMEOUT：不放棄。
        h.advance_in_steps(INTERVAL * 2.0, INTERVAL).await;
        assert_eq!(h.github.count(FAILED_DETAIL_PATH), 3);
        assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);

        h.advance_in_steps(tuning::RERUN_CONFIRM_TIMEOUT - INTERVAL * 3.0, INTERVAL).await;
        assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);
        assert_eq!(pending_reruns(&h).len(), 1);

        // 送出滿 RERUN_CONFIRM_TIMEOUT 的那一次回應：兩個條件都成立，放棄並刪除資料列，不通知（spec §8.1 第 4 步）。
        h.advance(INTERVAL).await;
        assert_eq!(rerun_failed_block(&h), ActionBlock::None);
        assert_eq!(pending_reruns(&h), []);
        assert!(!is_watched(&h, FAILED_RUN_ID));

        // 已完成、在第 1 頁的 run：放棄後不再查 E6。
        let details = h.github.count(FAILED_DETAIL_PATH);
        h.advance_in_steps(tuning::QUIET_MAX, INTERVAL).await;
        assert_eq!(h.github.count(FAILED_DETAIL_PATH), details);
    }
}

#[tokio::test]
async fn 鎖定中重跑仍每15秒查一次() {
    let h = create(|_| {});
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);

    // 剛送出就鎖定：其他目標套用 LOCKED_MIN_INTERVAL，重跑的確認不套用（spec §6.2，最多 5 分鐘、額度可以忽略）。
    h.engine().post(EngineCommand::SetLocked(true));
    assert_eq!(h.step().await, 1);
    h.advance_in_steps(INTERVAL * 3.0, INTERVAL).await;

    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 4);
}

/// 只有重跑的確認不套用鎖定下限（spec §6.2）。C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 鎖定中追蹤取消套用鎖定下限() {
    let h = create(add_running);
    h.drain().await;
    h.post_and_drain(EngineCommand::SetLocked(true)).await;
    assert_eq!(cancel_running(&h).await.outcome, WriteOutcome::Accepted);

    // 受理後的第一次照送；下一次本來是 ACTIVE_REPO_INTERVAL 之後，鎖定時改成 LOCKED_MIN_INTERVAL。
    h.step().await;
    h.advance_in_steps(tuning::LOCKED_MIN_INTERVAL - INTERVAL, INTERVAL).await;
    assert_eq!(h.github.count(RUNNING_DETAIL_PATH), 1);
    h.advance(INTERVAL).await;
    assert_eq!(h.github.count(RUNNING_DETAIL_PATH), 2);
}

#[tokio::test]
async fn 離線期間不算回應次數() {
    let h = create(|_| {});
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);

    h.github.set_network_down(true);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(h.last().offline);

    // 離線超過 RERUN_CONFIRM_TIMEOUT：只送離線探測，E6 送不出去，不算回應。
    h.advance_in_steps(tuning::RERUN_CONFIRM_TIMEOUT + INTERVAL, INTERVAL).await;
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 1);

    h.github.set_network_down(false);
    h.advance(tuning::OFFLINE_PROBE_MAX).await;
    assert!(!h.last().offline);

    // 恢復後接著追：時間早已超過，但送出後只收到 2 次回應，還不放棄。
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 2);
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);

    h.advance(INTERVAL).await;
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 3);
    assert_eq!(rerun_failed_block(&h), ActionBlock::None);
    assert_eq!(pending_reruns(&h), []);
}

#[tokio::test]
async fn 自動更新暫停時重跑仍查到新attempt() {
    let h = create(|_| {});
    h.drain().await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;

    // 暫停的是週期性輪詢；你按下去的寫入照送，操作後追蹤也照常（spec §5.4、§6.2）。
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
    start_second_attempt(&h);
    h.advance(INTERVAL).await;

    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 2);
    assert_eq!(h.last().actions[&FAILED_RUN_ID].run_attempt, 2);
    assert_eq!(pending_reruns(&h), []);
}

#[tokio::test]
async fn 自動更新暫停時取消中仍會清除() {
    let h = create(add_running);
    h.drain().await;
    assert_eq!(cancel_running(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
    assert!(h.last().cancelling.contains_key(&RUNNING_RUN_ID));

    // 切到暫停：追蹤取消的 E6 不移出排程（spec §6.2），E4 不再輪詢。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    complete(&run_item(&h, RUNNING_RUN_ID), "cancelled", now(&h));
    h.advance(INTERVAL).await;

    assert_eq!(h.github.count(RUNNING_DETAIL_PATH), 2);
    assert!(h.last().cancelling.is_empty());
    assert_eq!(h.last().actions[&RUNNING_RUN_ID].cancel, ActionBlock::Completed);
}

// ── 重新啟動與資料庫重建（第二階段 spec §6.2 第 6 點）─────────────────

#[tokio::test]
async fn 重跑受理後立刻結束app重新啟動仍接著追() {
    let h = create(move_off_first_page);
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);

    // 受理後還沒輪到下一步就結束 App：待確認的重跑已經寫進 pending_reruns（spec §5.3 第 2 點）。
    h.restart().await;
    h.drain().await;

    // 啟動時讀回、重新追蹤：排 E6，重跑仍停用（controller 的 ruling：讀回的也算待確認）。
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 1);
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);

    start_second_attempt(&h);
    h.advance(INTERVAL).await;

    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 2);
    assert_eq!(row(&h, FAILED_RUN_ID).run.run_attempt, 2);
    assert_eq!(pending_reruns(&h), []);
    assert!(is_watched(&h, FAILED_RUN_ID));
}

#[tokio::test]
async fn 重跑送出途中結束app重新啟動仍接著追() {
    let h = create(move_off_first_page);
    h.drain().await;
    let post = h.github.hold_path(RERUN_FAILED_PATH);
    let write = start_rerun(&h).await;
    guarded(post.seen()).await;

    // POST 已經交給傳輸層才結束 App：被取消、結果不確定，結束前已經寫進 pending_reruns（spec §5.2、§5.3 第 2 點）。
    guarded(h.engine().dispose()).await;
    assert_eq!(finished(write).await.outcome, WriteOutcome::Uncertain);
    assert_eq!(pending_run_ids(&h), [FAILED_RUN_ID]);

    // 其實已經生效：重新啟動後讀回的 E6 看到第 2 次嘗試就結束追蹤。
    h.github.clear_on_request();
    start_second_attempt(&h);
    h.restart().await;
    h.drain().await;

    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 1);
    assert_eq!(row(&h, FAILED_RUN_ID).run.run_attempt, 2);
    assert_eq!(pending_reruns(&h), []);
    assert!(is_watched(&h, FAILED_RUN_ID));
}

/// 資料列記著不通知的（這個版本一律寫通知）：照樣追到新的 attempt，只是不自動「完成時通知我」（第二階段 spec §8.1）。
/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 讀回不通知的重跑時看到新attempt就結束而且不通知() {
    for finished in [false, true] {
        let h = create(use_untracked_branch);
        h.drain().await;
        let row = PendingRerun { notify: false, ..pending_rerun(FAILED_RUN_ID, REPO_ID, now(&h)) };
        h.cache.upsert_pending_rerun(&row).unwrap();
        h.restart().await;
        let run = start_second_attempt(&h);
        if finished {
            complete(&run, "failure", now(&h));
        }

        h.drain().await;
        h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

        assert_eq!(row_attempt(&h), 2);
        assert_eq!(pending_reruns(&h), []);
        assert!(!is_watched(&h, FAILED_RUN_ID));
        assert!(h.toasts().is_empty());
    }
}

/// 9001 在快照裡是第幾次嘗試。
fn row_attempt(h: &EngineHarness) -> i32 {
    row(h, FAILED_RUN_ID).run.run_attempt
}

#[tokio::test]
async fn 重新啟動後收到3次回應仍看不到就放棄並刪除() {
    let h = create(move_off_first_page);
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    h.restart().await;

    // 單調時間戳不能跨程序比較：重新啟動後視為已超過 RERUN_CONFIRM_TIMEOUT，只看回應次數（spec §6.2 第 6 點）。
    h.drain().await;
    h.advance(INTERVAL).await;
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 2);
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);
    assert_eq!(pending_reruns(&h).len(), 1);

    h.advance(INTERVAL).await;
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 3);
    assert_eq!(pending_reruns(&h), []);
    assert_eq!(rerun_failed_block(&h), ActionBlock::None);
    assert!(!is_watched(&h, FAILED_RUN_ID));

    h.advance_in_steps(tuning::QUIET_MAX, INTERVAL).await;
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 3);
}

#[tokio::test]
async fn pending_reruns有一列時間讀不懂時仍完成初始化而且其他列照常追() {
    const UNREADABLE_RUN_ID: i64 = 9100;
    let h = create(move_off_first_page);
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    h.restart().await;

    // 另一列的時間欄不是這個程式寫的格式（例如被別的工具改過）。
    h.cache.upsert_pending_rerun(&pending_rerun(UNREADABLE_RUN_ID, REPO_ID, now(&h))).unwrap();
    h.execute(&format!("UPDATE pending_reruns SET requested_at = '不是時間' WHERE run_id = {UNREADABLE_RUN_ID};"));

    // 讀不懂的那一列略過並寫 error.log，不讓初始化一直退避重試；9001 照常讀回、排 E6、重跑仍停用。
    h.drain().await;
    assert!(h.error_log_text().contains(&format!("{PENDING_RERUN_SKIPPED_TITLE}（run {UNREADABLE_RUN_ID}）")));
    assert_ne!(banner_kind(&h), Some(BannerKind::UnexpectedError));
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 1);
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);

    start_second_attempt(&h);
    h.advance(INTERVAL).await;

    assert_eq!(row(&h, FAILED_RUN_ID).run.run_attempt, 2);
    assert!(!pending_run_ids(&h).contains(&FAILED_RUN_ID));
    assert!(is_watched(&h, FAILED_RUN_ID));
}

#[tokio::test]
async fn 資料庫重建時待確認重跑寫回失敗仍照常追蹤而且監看不停() {
    const INJECTED: &str = "測試注入的待確認重跑寫回失敗";
    let h = Arc::new(create(|_| {}));
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
    h.corrupt_table("repos");
    let blocked = after_rebuild(&h, |h| block_inserts(h, "pending_reruns", INJECTED));

    // 下一次寫入 repos 表時讀到損毀、改名重建；寫回失敗只回報，重建照樣做完（重讀 DB、重新排程）。
    h.advance(tuning::QUIET_MAX).await;
    assert!(blocked.happened());
    assert!(h.error_log_text().contains(INJECTED));
    assert_eq!(pending_reruns(&h), []);
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);

    // 記憶體裡的追蹤照常：重新抓回這個 repo 之後看到新的 attempt 就結束；監看沒有停。
    start_second_attempt(&h);
    let before = h.github.api_requests().len();
    h.advance_in_steps(INTERVAL * 2.0, INTERVAL).await;

    // 新的 attempt 還沒完成：照常轉成「完成時通知我」（§8.1）。
    assert_eq!(h.last().actions[&FAILED_RUN_ID].run_attempt, 2);
    assert!(is_watched(&h, FAILED_RUN_ID));
    assert!(requested_since(&h, before, PROBE_A_PATH));
}

#[tokio::test]
async fn 資料庫重建時帳號寫回失敗仍沿用記憶體裡的帳號而且監看不停() {
    const INJECTED: &str = "測試注入的帳號寫回失敗";
    let h = Arc::new(create(|h| {
        add_running(h);
        add_others_running(h);
    }));
    h.drain().await;
    watch_others_run(&h).await;
    assert!(is_watched_in_database(&h, OTHERS_RUN_ID));
    h.corrupt_table("repos");
    let blocked = after_rebuild(&h, |h| block_inserts(h, "account", INJECTED));

    // 下一次寫入 repos 表時讀到損毀、改名重建；帳號寫回失敗只回報，「完成時通知我」的標記照常寫回，重建照樣做完（重讀 DB、重新排程）。
    h.advance(tuning::QUIET_MAX).await;
    assert!(blocked.happened());
    assert!(h.error_log_text().contains(INJECTED));
    assert_eq!(h.cache.get_account().unwrap(), None);
    assert!(is_watched_in_database(&h, OTHERS_RUN_ID));

    assert_my_run_still_notifies(&h).await;
}

#[tokio::test]
async fn 資料庫重建時完成時通知我的標記寫回失敗仍照常通知而且監看不停() {
    const INJECTED: &str = "測試注入的完成時通知我標記寫回失敗";
    let h = Arc::new(create(add_others_running));
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
    watch_others_run(&h).await;
    assert!(is_watched(&h, OTHERS_RUN_ID));
    h.corrupt_table("repos");
    let blocked = after_rebuild(&h, |h| block_inserts(h, "watched_runs", INJECTED));

    // 下一次寫入 repos 表時讀到損毀、改名重建；標記寫回失敗只回報，後面的待確認重跑照常寫回，重建照樣做完（重讀 DB、重新排程）。
    h.advance(tuning::QUIET_MAX).await;
    assert!(blocked.happened());
    assert!(h.error_log_text().contains(INJECTED));
    assert!(h.cache.get_watched().unwrap().is_empty());
    assert_eq!(pending_reruns(&h).len(), 1);
    assert!(is_watched(&h, OTHERS_RUN_ID));

    assert_watched_run_still_notifies(&h).await;
}

#[tokio::test]
async fn 資料庫重建後重讀失敗仍保留完成時通知我的標記而且監看不停() {
    let h = Arc::new(create(add_others_running));
    h.drain().await;
    watch_others_run(&h).await;
    assert!(is_watched_in_database(&h, OTHERS_RUN_ID));
    h.corrupt_table("repos");
    let failed = after_rebuild(&h, drop_unreadable_table);

    // 下一次寫入 repos 表時讀到損毀、改名重建；標記照常寫回，重讀 DB 讀到一半失敗（不是損毀，不會再改名重建）只回報，補回標記與重新排程照常做。
    h.advance(tuning::QUIET_MAX).await;
    assert!(failed.happened());
    assert!(h.error_log_text().contains(UNREADABLE_TABLE_ERROR));
    assert!(is_watched_in_database(&h, OTHERS_RUN_ID));
    assert!(is_watched(&h, OTHERS_RUN_ID));
    assert_eq!(backups(&h), 1);

    // 重讀失敗不是損毀，之後也不會再改名重建。
    assert_watched_run_still_notifies(&h).await;
    assert_eq!(backups(&h), 1);
}

#[tokio::test]
async fn 資料庫重建時帳號寫回與重讀都失敗仍沿用記憶體裡的帳號而且監看不停() {
    const INJECTED: &str = "測試注入的帳號寫回失敗";
    let h = Arc::new(create(add_running));
    h.drain().await;
    h.corrupt_table("repos");
    let injected = after_rebuild(&h, |h| {
        block_inserts(h, "account", INJECTED);
        drop_unreadable_table(h);
    });

    // 下一次寫入 repos 表時讀到損毀、改名重建；帳號寫回失敗，重讀 DB 讀到的帳號是空的、接著讀到一半失敗，都只回報。
    h.advance(tuning::QUIET_MAX).await;
    assert!(injected.happened());
    let log = h.error_log_text();
    assert!(log.contains(INJECTED));
    assert!(log.contains(UNREADABLE_TABLE_ERROR));
    assert_eq!(h.cache.get_account().unwrap(), None);

    assert_my_run_still_notifies(&h).await;
}

#[tokio::test]
async fn 資料庫重建後重讀時新的資料庫也損毀就再重建一次而且標記不遺失() {
    let h = Arc::new(create(add_others_running));
    h.drain().await;
    watch_others_run(&h).await;
    h.corrupt_table("repos");
    let corrupted = after_rebuild(&h, corrupt_unreadable_table);

    // 下一次寫入 repos 表時讀到損毀、改名重建；重讀時新的資料庫也讀到損毀，記下來交給下一個步驟再重建一次（spec §15）。
    // 第一次留備份；第二次是這個程序自己重建的檔、沒有設過靜音或強制納入，不留。
    h.advance(tuning::QUIET_MAX).await;
    h.step().await;
    assert!(corrupted.happened());
    assert_eq!(h.engine().database_rebuild_count(), 2);
    assert_eq!(backups(&h), 1);
    assert_eq!(banner_kind(&h), Some(BannerKind::DatabaseRecovered));
    assert!(is_watched_in_database(&h, OTHERS_RUN_ID));
    assert!(is_watched(&h, OTHERS_RUN_ID));

    assert_watched_run_still_notifies(&h).await;
}

/// 改名失敗靠 Windows 的檔案共用規則（開著的檔案沒有允許刪除就不能改名），所以只在 Windows 上執行。
#[cfg(windows)]
#[tokio::test]
async fn 資料庫在步驟開頭重建後重讀時新的資料庫也損毀就先不送請求而且同一步結尾再重建一次() {
    let h = Arc::new(create(add_others_running));
    h.drain().await;
    watch_others_run(&h).await;
    h.corrupt_table("repos");
    let corrupted = after_rebuild(&h, corrupt_unreadable_table);

    // 另一個程式開著 cache.db（沒有允許刪除）：下一次寫入 repos 表時讀到損毀，步驟結尾改名重建失敗而退避。
    let held = hold_database(&h);
    h.advance(tuning::QUIET_MAX).await;
    assert!(h.error_log_text().contains("重建快取資料庫"));
    assert_eq!(backups(&h), 0);
    assert!(!corrupted.happened());
    drop(held);

    // 檔案放開之後，退避結束的那一步在步驟開頭改名重建；重讀時新的資料庫也讀到損毀：這一步不送請求
    // （不對已知損毀的資料庫抓 repo 清單、扣額度），交給同一步結尾再重建一次（spec §15）。第一次留備份，第二次不留。
    h.advance(tuning::REPO_ERROR_BACKOFF_MAX).await;
    assert_eq!(h.engine().database_rebuild_count(), 2);
    assert_eq!(backups(&h), 1);
    let requests = corrupted.request_counts();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
    assert_eq!(banner_kind(&h), Some(BannerKind::DatabaseRecovered));
    assert!(is_watched_in_database(&h, OTHERS_RUN_ID));
    assert!(is_watched(&h, OTHERS_RUN_ID));

    assert_watched_run_still_notifies(&h).await;
}

/// 鎖住重讀又損毀時「照常重新排程」的取捨：不能改成重建後讀到損毀就不排程，否則再改名重建失敗時排程一直是空的、監看停到改名成功為止。
/// 改名失敗靠 Windows 的檔案共用規則（開著的檔案沒有允許刪除就不能改名），所以只在 Windows 上執行。
#[cfg(windows)]
#[tokio::test]
async fn 資料庫重建後重讀時新的資料庫也損毀而且再改名重建失敗時監看不停() {
    let h = Arc::new(create(add_others_running));
    h.drain().await;
    watch_others_run(&h).await;
    h.corrupt_table("repos");
    let held_new: Arc<Mutex<Option<std::fs::File>>> = Arc::default();
    let holder = held_new.clone();
    let corrupted = after_rebuild(&h, move |h| {
        // 重讀時新的資料庫也讀到損毀，而且另一個程式開著新的 cache.db：再改名重建一定失敗。
        corrupt_unreadable_table(h);
        *holder.lock() = Some(hold_database(h));
    });

    // 另一個程式開著 cache.db（沒有允許刪除）：下一次寫入 repos 表時讀到損毀，步驟結尾改名重建失敗而退避。
    let held = hold_database(&h);
    h.advance(tuning::QUIET_MAX).await;
    assert_eq!(backups(&h), 0);
    assert!(!corrupted.happened());
    drop(held);

    // 檔案放開之後，退避結束的那一步在步驟開頭改名重建，重讀時讀到損毀；再重建時新的 cache.db 開著，丟棄失敗而退避。
    let before = h.github.api_requests().len();
    h.advance(tuning::REPO_ERROR_BACKOFF_MAX).await;
    assert!(corrupted.happened());
    assert_eq!(backups(&h), 1);

    // 退避期間監看照常（重建時已經重新排程），不會停到改名重建成功為止。
    h.advance_in_steps(ONE_MINUTE, INTERVAL).await;
    assert_eq!(backups(&h), 1);
    assert!(requested_since(&h, before, PROBE_A_PATH));
    drop(held_new.lock().take());

    // 檔案放開之後，下一次重試就改名重建；完成就發 N3、取消標記。
    complete(&run_item(&h, OTHERS_RUN_ID), "success", now(&h));
    let released = h.github.api_requests().len();
    h.advance(tuning::REPO_ERROR_BACKOFF_MAX).await;
    h.advance_in_steps(ONE_MINUTE, INTERVAL).await;

    assert_eq!(h.engine().database_rebuild_count(), 2);
    assert_eq!(backups(&h), 1);
    assert_eq!(toast_titles(&h), [OTHERS_SUCCESS_TITLE]);
    assert!(!is_watched(&h, OTHERS_RUN_ID));
    assert!(requested_since(&h, released, PROBE_A_PATH));
}

#[tokio::test]
async fn 資料庫重建後待確認重跑仍在() {
    let h = create(|_| {});
    h.drain().await;
    let sent_at = now(&h);
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
    h.corrupt_table("repos");

    // 下一次寫入 repos 表（記下成功時間）時讀到損毀：改名重建，記憶體裡的待確認重跑寫回新的資料庫（同完成時通知我的標記）。
    h.advance(tuning::QUIET_MAX).await;
    assert_eq!(banner_kind(&h), Some(BannerKind::DatabaseRecovered));
    assert_eq!(pending_reruns(&h), [pending_rerun(FAILED_RUN_ID, REPO_ID, sent_at)]);
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);

    // 重新抓回這個 repo 之後照常追：看到新的 attempt 就結束。
    start_second_attempt(&h);
    h.advance_in_steps(INTERVAL * 2.0, INTERVAL).await;

    assert_eq!(h.last().actions[&FAILED_RUN_ID].run_attempt, 2);
    assert_eq!(pending_reruns(&h), []);
}

/// 執行中重建時重讀 pending_reruns 不蓋掉記憶體裡已經有的：讀回來的沒有送出的時間，會提早放棄。
/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 資料庫重建後待確認重跑沿用原本的送出時間() {
    let h = create(|_| {});
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);

    // 下一次 E6 記下成功時間時讀到損毀、改名重建。
    h.corrupt_table("repos");
    h.advance(INTERVAL).await;
    assert_eq!(h.engine().database_rebuild_count(), 1);

    // 回應次數早就夠了，送出還不到 RERUN_CONFIRM_TIMEOUT：不放棄。
    h.advance_in_steps(tuning::RERUN_CONFIRM_TIMEOUT - INTERVAL * 2.0, INTERVAL).await;
    assert!(h.github.count(FAILED_DETAIL_PATH) > tuning::RERUN_CONFIRM_MIN_RESPONSES as usize);
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);
    assert_eq!(pending_run_ids(&h), [FAILED_RUN_ID]);

    h.advance(INTERVAL).await;
    assert_eq!(rerun_failed_block(&h), ActionBlock::None);
    assert_eq!(pending_reruns(&h), []);
}

#[tokio::test]
async fn 寫入待確認重跑時讀到損毀而重建後仍寫進新的資料庫而且重新啟動後接著追() {
    let h = create(|_| {});
    h.drain().await;
    h.corrupt_table("pending_reruns");

    // 寫入路徑寫 pending_reruns 時讀到損毀（spec §5.3 第 2 點）：下一步開頭先改名重建，之後才套用重跑的結果。
    // 改名重建時記憶體裡還沒有這一筆，套用時要寫進當下（新的）資料庫，重新啟動後才接得上（spec §6.2 第 6 點）。
    let sent_at = now(&h);
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    h.step().await;
    assert_eq!(backups(&h), 1);
    assert_eq!(pending_reruns(&h), [pending_rerun(FAILED_RUN_ID, REPO_ID, sent_at)]);

    h.restart().await;
    h.drain().await;
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);
}

/// 改名失敗靠 Windows 的檔案共用規則（開著的檔案沒有允許刪除就不能改名），所以只在 Windows 上執行。
#[cfg(windows)]
#[tokio::test]
async fn 資料庫改名重建退避期間送出的重跑在重建後仍寫進新的資料庫而且重新啟動後接著追() {
    let h = create(|_| {});
    h.drain().await;
    h.corrupt_table("repos");

    // 另一個程式開著 cache.db（沒有允許刪除）：下一次寫入 repos 表時讀到損毀，改名重建失敗而退避。
    // 退避期間送出重跑：寫入路徑把 pending_reruns 寫進舊的資料庫，套用結果的那一步還沒跑。
    let held = hold_database(&h);
    h.advance(tuning::QUIET_MAX).await;
    assert_eq!(backups(&h), 0);
    let sent_at = now(&h);
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    drop(held);

    // 檔案放開之後，退避結束的那一步先改名重建（舊的資料庫連同那一列改名保留），之後才套用重跑的結果：要寫進新的資料庫。
    h.advance_clock(tuning::REPO_ERROR_BACKOFF_MAX).await;
    h.step().await;
    assert_eq!(backups(&h), 1);
    assert_eq!(pending_reruns(&h), [pending_rerun(FAILED_RUN_ID, REPO_ID, sent_at)]);

    h.restart().await;
    h.drain().await;
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);
}

/// 改名失敗靠 Windows 的檔案共用規則（開著的檔案沒有允許刪除就不能改名），所以只在 Windows 上執行。
#[cfg(windows)]
#[tokio::test]
async fn 資料庫改名重建退避期間送出的重跑在重建兩次後仍寫進新的資料庫而且重新啟動後接著追() {
    let h = Arc::new(create(|_| {}));
    h.drain().await;
    h.corrupt_table("repos");
    let corrupted = after_rebuild(&h, corrupt_unreadable_table);

    // 另一個程式開著 cache.db（沒有允許刪除）：下一次寫入 repos 表時讀到損毀，改名重建失敗而退避；退避期間送出重跑。
    let held = hold_database(&h);
    h.advance(tuning::QUIET_MAX).await;
    assert!(!corrupted.happened());
    let sent_at = now(&h);
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    drop(held);

    // 檔案放開之後，退避結束的那一步開頭改名重建，重讀時新的資料庫也讀到損毀：這一步不套用使用者操作的結果，
    // 同一步結尾再改名重建一次。下一步才套用重跑的結果，要寫進第二次重建的資料庫。
    h.advance_clock(tuning::REPO_ERROR_BACKOFF_MAX).await;
    h.step().await;
    assert!(corrupted.happened());
    assert_eq!(h.engine().database_rebuild_count(), 2);
    assert_eq!(backups(&h), 1);
    h.drain().await;
    assert_eq!(h.engine().database_rebuild_count(), 2);
    assert_eq!(backups(&h), 1);
    assert_eq!(pending_reruns(&h), [pending_rerun(FAILED_RUN_ID, REPO_ID, sent_at)]);

    h.restart().await;
    h.drain().await;
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);
}

/// 重跑的動作與結果；結果不確定的是連線中斷。
const RERUN_CASES: [(WriteAction, WriteOutcome); 3] = [
    (WriteAction::RerunFailedJobs, WriteOutcome::Accepted),
    (WriteAction::RerunFailedJobs, WriteOutcome::Uncertain),
    (WriteAction::RerunAll, WriteOutcome::Accepted),
];

#[tokio::test]
async fn repo被移除的那一步送出重跑時不追蹤也不留下待確認的重跑() {
    for (action, outcome) in RERUN_CASES {
        let h = create(|_| {});
        h.drain().await;
        h.main.set_listed(false);
        h.advance(tuning::REPO_LIST_REFRESH).await;
        if outcome == WriteOutcome::Uncertain {
            fail_connection(&h, RERUN_FAILED_PATH);
        }

        // 第二輪不見：完整清單的請求進行中送出重跑（寫入不經過步驟的閘門）。寫入路徑寫的那一列被這一步結尾的 remove_repo→delete_repo 刪掉，
        // 下一步才套用重跑的結果，不能再寫回去（spec §5.4、第二階段 §6.2）。
        let result: Arc<Mutex<Option<WriteResult>>> = Arc::default();
        let written = result.clone();
        let engine: Weak<MonitorEngine> = Arc::downgrade(&h.engine());
        h.github.on_request_async(move |request| {
            if written.lock().is_some() || request.url.path_and_query() != LIST_A_PATH {
                return Box::pin(std::future::ready(()));
            }
            let written = written.clone();
            let engine = engine.upgrade().expect("the engine is running");
            Box::pin(async move {
                let cancel = iigy_core::cancel::Cancel::none();
                let sent = guarded(engine.send_write(action, REPO_ID, FAILED_RUN_ID, 1, &cancel)).await;
                *written.lock() = Some(sent.expect("a write result"));
            })
        });

        h.advance(tuning::REPO_LIST_REFRESH).await;

        assert_eq!(result.lock().as_ref().map(|result| result.outcome), Some(outcome));
        assert_no_orphan_pending_rerun(&h).await;
    }
}

#[tokio::test]
async fn 重跑的回應晚於repo被移除時不追蹤也不留下待確認的重跑() {
    let h = create(|_| {});
    h.drain().await;
    h.main.set_listed(false);
    h.advance(tuning::REPO_LIST_REFRESH).await;
    h.advance_clock(tuning::REPO_LIST_REFRESH).await;

    // POST 還在等回應時第二輪不見、repo 被移除；放行之後寫入路徑才寫那一列（寫入晚於 delete_repo），套用結果時要把它刪掉。
    let result = answer_after(&h, WriteAction::RerunFailedJobs, FAILED_RUN_ID, async {
        h.drain().await;
        assert!(!is_listed_in_database(&h, REPO_ID));
    })
    .await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);
    assert_eq!(pending_run_ids(&h), [FAILED_RUN_ID]);

    assert_no_orphan_pending_rerun(&h).await;
}

// ── repo 不在清單上的待確認重跑（第二階段 spec §6.2，輪數同 spec §5.4）──

#[tokio::test]
async fn 已追蹤的重跑在重建後repo連續兩輪沒有列出就清除() {
    let h = create(|_| {});
    rebuild_while_unlisted(&h).await;

    // 只不見一輪，可能只是暫時漏列：還不清。
    assert_eq!(pending_run_ids(&h), [FAILED_RUN_ID]);

    h.advance(tuning::REPO_LIST_REFRESH).await;

    assert_no_orphan_pending_rerun(&h).await;
}

#[tokio::test]
async fn 重跑的回應跨過重建而且repo不再列出時連續兩輪沒有列出就清除() {
    let h = create(|_| {});
    h.drain().await;
    // 不在清單上的 repo 只有 E4（安靜間隔）會寫 repos 表。
    h.advance(tuning::QUIET_MAX - SOON).await;
    h.main.set_listed(false);

    // POST 還在等回應時重建：清單還沒抓回來，不知道 repo 還在不在，這時套用的結果照常追蹤。
    let result = answer_after(&h, WriteAction::RerunFailedJobs, FAILED_RUN_ID, async {
        h.corrupt_table("repos");
        tick_until(&h, |h| h.engine().database_rebuild_count() > 0).await;
        assert!(!h.last().repo_list_fetched);
    })
    .await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);

    // 套用結果之後清單才抓完：第 1 輪不見，還不清。套用的這一步排的 E6 送不出去（repo 還沒抓回來），這一步不送請求，所以要另外走。
    h.step().await;
    h.drain().await;
    assert!(h.last().repo_list_fetched);
    assert_eq!(pending_run_ids(&h), [FAILED_RUN_ID]);

    h.advance(tuning::REPO_LIST_REFRESH).await;

    assert_no_orphan_pending_rerun(&h).await;
}

#[tokio::test]
async fn 重跑在重建後repo只漏列一輪又回來時仍然追蹤而且完成時通知() {
    // 關掉「我的 run 成功」（N2）：這筆是我的 run，成功時的提示只可能來自重跑自動標記的「完成時通知我」（N3）。
    let h = create(|h| h.change_settings(|settings| settings.notify_my_run_success = false));
    rebuild_while_unlisted(&h).await;

    let run = start_second_attempt(&h);
    h.main.set_listed(true);
    h.advance(tuning::REPO_LIST_REFRESH).await;
    assert!(is_watched(&h, FAILED_RUN_ID));
    assert_eq!(pending_reruns(&h), []);

    complete(&run, "success", now(&h));
    h.advance(tuning::QUIET_MAX).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), [SUCCESS_TOAST_TITLE]);
    assert_second_attempt_notified_as_watched(&h);
}

#[tokio::test]
async fn 待確認的重跑沒有連續兩輪不見就不清除() {
    let h = create(|_| {});
    rebuild_while_unlisted(&h).await;

    // 下一輪回來：不見的輪數歸零（這筆重跑還沒收到放棄所需的回應次數）。
    h.main.set_listed(true);
    h.advance(tuning::REPO_LIST_REFRESH).await;
    assert!(h.repo_row(REPO_ID).monitored);

    // 再一次重建後又不見：這是新的第 1 輪，還不清。
    h.main.set_listed(false);
    rebuild(&h).await;

    assert_eq!(h.cache.get_repos().unwrap(), []);
    assert_eq!(pending_run_ids(&h), [FAILED_RUN_ID]);
}

#[tokio::test]
async fn 清單抓不完整的那幾輪不算repo沒有列出() {
    let h = create(|_| {});
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
    h.main.set_listed(false);
    h.github.override_error(LIST_A_PATH, SERVER_ERROR, "模擬的伺服器錯誤");
    h.corrupt_table("repos");
    h.advance(tuning::QUIET_MAX).await;

    // 這一輪中途失敗就不算數（spec §5.4）：失敗幾輪都不清。退避後不會比正常間隔短，所以每 REPO_LIST_REFRESH 重試一次。
    let requests = h.github.count(LIST_A_PATH);
    let rounds = tuning::REMOVAL_CONFIRM_ROUNDS;
    h.advance_in_steps(tuning::REPO_LIST_REFRESH * f64::from(rounds), tuning::REPO_LIST_REFRESH).await;
    assert_eq!(h.github.count(LIST_A_PATH), requests + rounds as usize);
    assert!(!h.last().repo_list_fetched);
    assert_eq!(pending_reruns(&h).len(), 1);

    // 恢復之後才開始算：第 1 輪不見還不清，第 2 輪才清。
    h.github.remove_overrides(LIST_A_PATH);
    h.advance(tuning::REPO_LIST_REFRESH).await;
    assert!(h.last().repo_list_fetched);
    assert_eq!(pending_reruns(&h).len(), 1);

    h.advance(tuning::REPO_LIST_REFRESH).await;

    assert_no_orphan_pending_rerun(&h).await;
}

#[tokio::test]
async fn 重新啟動讀回repo不在清單上的待確認重跑時連續兩輪沒有列出就清除而其他列不受影響() {
    let h = create(|_| {});
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
    h.cache.upsert_pending_rerun(&pending_rerun(ORPHAN_RUN_ID, ORPHAN_REPO_ID, start())).unwrap();

    h.restart().await;
    h.drain().await;
    assert_eq!(pending_reruns(&h).len(), 2);

    h.advance(tuning::REPO_LIST_REFRESH).await;

    assert_eq!(pending_run_ids(&h), [FAILED_RUN_ID]);
}

// ── 送出之後、套用之前 repo 停止監看或被移除（第二階段 spec §6.2、§6.3）──

#[tokio::test]
async fn 重跑的回應晚於repo被靜音時不追蹤也不留下待確認的重跑() {
    for (action, outcome) in RERUN_CASES {
        let h = create(|_| {});
        h.drain().await;
        if outcome == WriteOutcome::Uncertain {
            fail_connection(&h, RERUN_FAILED_PATH);
        }

        // POST 還在等回應時靜音：on_stop_monitoring 已經跑過，當時還沒有追蹤可以清。放行之後寫入路徑才寫那一列，套用結果時要把它刪掉。
        let result = answer_after(&h, action, FAILED_RUN_ID, mute(&h)).await;
        assert_eq!(result.outcome, outcome);
        assert_eq!(pending_run_ids(&h), [FAILED_RUN_ID]);

        h.drain().await;
        assert_eq!(pending_reruns(&h), []);

        h.restart().await;
        h.drain().await;
        assert_eq!(pending_reruns(&h), []);

        // 取消靜音之後不是待確認：重跑立刻可用。
        unmute(&h).await;
        assert_eq!(rerun_failed_block(&h), ActionBlock::None);
    }
}

#[tokio::test]
async fn 重跑的回應晚於repo被靜音時取消靜音後不多發通知() {
    let h = create(use_untracked_branch);
    h.drain().await;
    let result = answer_after(&h, WriteAction::RerunFailedJobs, FAILED_RUN_ID, mute(&h)).await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);
    h.drain().await;

    // 靜音期間重跑跑完：不屬於追蹤鍵，N1 不會發；還記著待確認的話，取消靜音後會看到新的 attempt、直接發 N3。
    complete(&start_second_attempt(&h), "failure", now(&h));
    h.advance(tuning::QUIET_MAX).await;

    unmute(&h).await;
    h.advance(tuning::QUIET_MAX).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert!(h.toasts().is_empty());
}

/// 最後一次 push 在 `STALE_REPO_DAYS` 天之前，靠最近的 run 才監看。
fn push_long_ago(h: &EngineHarness) {
    h.main.set_pushed_at(start() - TimeSpan::from_days(200));
}

#[tokio::test]
async fn 重跑的回應跨過重建而且repo暫時算過舊時仍然追蹤() {
    let h = create(push_long_ago);
    h.drain().await;
    assert!(h.repo_row(REPO_ID).monitored);
    // 下一次探測會寫 repos 表。
    h.advance_clock(tuning::PROBE_INTERVAL - SOON).await;

    // 重建後本地沒有 run：清單抓回來時第 6 條算過舊，E4 的首次檢查回來才轉回監看。在這之間套用重跑的結果。
    let result = answer_after(&h, WriteAction::RerunFailedJobs, FAILED_RUN_ID, async {
        h.corrupt_table("repos");
        tick_until(&h, main_repo_is_stale).await;
    })
    .await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);

    h.drain().await;
    assert!(h.repo_row(REPO_ID).monitored);
    assert_eq!(pending_run_ids(&h), [FAILED_RUN_ID]);
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);
}

#[tokio::test]
async fn 取消的回應晚於repo被靜音時不顯示取消中() {
    let h = create(add_running);
    h.drain().await;

    // POST 還在等回應時靜音：on_stop_monitoring 已經跑過。之後不輪詢這個 repo、看不到完成，記成取消中就清不掉。
    let result = answer_after(&h, WriteAction::Cancel, RUNNING_RUN_ID, mute(&h)).await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);

    h.drain().await;
    assert!(h.last().cancelling.is_empty());

    unmute(&h).await;
    assert!(h.last().cancelling.is_empty());
    assert_eq!(h.last().actions[&RUNNING_RUN_ID].cancel, ActionBlock::None);
}

#[tokio::test]
async fn 強制取消的回應晚於repo被靜音時不顯示取消中() {
    let h = create(add_running);
    h.drain().await;
    assert_eq!(cancel_running(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
    h.advance_in_steps(tuning::CANCEL_GRACE_BEFORE_FORCE, INTERVAL).await;
    assert!(h.last().actions[&RUNNING_RUN_ID].show_force_cancel);

    // 靜音清掉了原本的取消中；強制取消的結果不能再新增一筆。
    let result = answer_after(&h, WriteAction::ForceCancel, RUNNING_RUN_ID, mute(&h)).await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);

    h.drain().await;
    assert!(h.last().cancelling.is_empty());

    unmute(&h).await;
    assert!(h.last().cancelling.is_empty());
    assert_eq!(h.last().actions[&RUNNING_RUN_ID].cancel, ActionBlock::None);
}

#[tokio::test]
async fn 取消的回應晚於repo被移除時不顯示取消中() {
    let h = create(add_running);
    h.drain().await;
    h.main.set_listed(false);
    h.advance(tuning::REPO_LIST_REFRESH).await;
    h.advance_clock(tuning::REPO_LIST_REFRESH).await;

    // POST 還在等回應時第二輪不見、repo 被移除：forget_repo_post_actions 已經跑過，之後也沒有 E6 清得掉。
    let result = answer_after(&h, WriteAction::Cancel, RUNNING_RUN_ID, async {
        h.drain().await;
        assert!(!is_listed_in_database(&h, REPO_ID));
    })
    .await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);

    h.drain().await;
    assert!(h.last().cancelling.is_empty());
}

// ── 重建之後才知道 repo 不再監看（第二階段 spec §6.2、§14.3 強制納入遺失）──

/// 設定不納入 fork，fork 上有一筆 run，強制納入之後監看中。
async fn create_forced_fork(status: &str, conclusion: Option<&str>) -> EngineHarness {
    let h = create(|h| {
        h.change_settings(|settings| settings.include_forks = false);
        let fork = h.github.add_repo(fake_data::repo(FORK_REPO_ID, FORK_NAME, Some(one_day_ago())).fork());
        let run = fake_data::run(FORK_RUN_ID, 5, status, conclusion, one_day_ago());
        fork.runs.lock().push(run.in_repo(FORK_REPO_ID, FORK_NAME));
    });
    h.drain().await;
    set_override(&h, FORK_REPO_ID, FORCE_INCLUDED).await;
    assert!(h.repo_row(FORK_REPO_ID).monitored);
    h
}

#[tokio::test]
async fn 已追蹤的重跑在重建後強制納入遺失而fork不再監看時清除() {
    let h = create_forced_fork("completed", Some("failure")).await;
    let result = send_to(&h, WriteAction::RerunFailedJobs, FORK_REPO_ID, FORK_RUN_ID, 1).await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);
    h.step().await;
    assert_eq!(pending_run_ids(&h), [FORK_RUN_ID]);

    // 重建清空了 classes：這一次分類沒有「之前在監看」，走不到 on_stop_monitoring；fork 又還在清單上，連續兩輪的清除也碰不到。
    rebuild(&h).await;
    assert_eq!(h.repo_row(FORK_REPO_ID).reason, SkipReason::Fork);

    assert_no_pending_rerun(&h).await;
}

#[tokio::test]
async fn 取消中在重建後強制納入遺失而fork不再監看時清除() {
    let h = create_forced_fork("in_progress", None).await;
    let result = send_to(&h, WriteAction::Cancel, FORK_REPO_ID, FORK_RUN_ID, 1).await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);
    h.step().await;
    assert!(h.last().cancelling.contains_key(&FORK_RUN_ID));

    rebuild(&h).await;

    assert_eq!(h.repo_row(FORK_REPO_ID).reason, SkipReason::Fork);
    assert!(h.last().cancelling.is_empty());
}

#[tokio::test]
async fn 已追蹤的重跑在重建後repo已封存時清除() {
    let h = create(|_| {});
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    h.step().await;
    h.main.repo.set("archived", true);

    rebuild(&h).await;
    assert_eq!(h.repo_row(REPO_ID).reason, SkipReason::Archived);

    assert_no_pending_rerun(&h).await;
}

#[tokio::test]
async fn 已追蹤的重跑在重建後強制納入遺失而協作repo不再列出時連續兩輪清除() {
    let h = create(|h| {
        h.change_settings(|settings| settings.include_collaborator_repos = true);
        let repo = fake_data::repo(COLLABORATOR_REPO_ID, COLLABORATOR_NAME, Some(one_day_ago()))
            .owner(COLLABORATOR_OWNER_ID, "User")
            .push(true);
        let run = fake_data::run(COLLABORATOR_RUN_ID, 5, "completed", Some("failure"), one_day_ago());
        let shared = h.github.add_collaborated_repo(repo);
        shared.runs.lock().push(run.in_repo(COLLABORATOR_REPO_ID, COLLABORATOR_NAME));
    });
    h.drain().await;
    h.engine().post(EngineCommand::SetOverride { repo_id: COLLABORATOR_REPO_ID, value: FORCE_INCLUDED });
    h.step().await;
    h.save_settings(|settings| settings.include_collaborator_repos = false);
    h.drain().await;
    assert!(h.repo_row(COLLABORATOR_REPO_ID).monitored);
    let result = send_to(&h, WriteAction::RerunFailedJobs, COLLABORATOR_REPO_ID, COLLABORATOR_RUN_ID, 1).await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);
    h.step().await;

    // 強制納入遺失之後不需要清單 B：這個 repo 不再列出，走連續兩輪的清除。
    rebuild(&h).await;
    assert!(!is_listed_in_database(&h, COLLABORATOR_REPO_ID));
    assert_eq!(pending_run_ids(&h), [COLLABORATOR_RUN_ID]);

    h.advance(tuning::REPO_LIST_REFRESH).await;

    assert_no_pending_rerun(&h).await;
}

#[tokio::test]
async fn 已追蹤的重跑在重建後repo暫時算過舊時仍然追蹤() {
    let h = create(push_long_ago);
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    h.step().await;

    // 重建後本地沒有 run：清單抓回來時第 6 條算過舊，E4 的首次檢查回來才轉回監看。這段期間不能清。
    h.corrupt_table("repos");
    tick_until(&h, main_repo_is_stale).await;
    assert_eq!(pending_run_ids(&h), [FAILED_RUN_ID]);

    h.drain().await;
    assert!(h.repo_row(REPO_ID).monitored);
    assert_eq!(pending_run_ids(&h), [FAILED_RUN_ID]);
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);
}

#[tokio::test]
async fn 重新啟動讀回靜音中repo的待確認重跑時保留而且取消靜音後接著追() {
    let h = create(|_| {});
    h.drain().await;
    mute(&h).await;
    h.cache.upsert_pending_rerun(&pending_rerun(FAILED_RUN_ID, REPO_ID, now(&h))).unwrap();

    // 重新啟動讀回的每一筆都重新追蹤（spec §6.2 第 6 點），分類也是讀 DB 時就有的：重新分類時不算「重建之後才知道」。
    h.restart().await;
    h.drain().await;
    h.advance(tuning::REPO_LIST_REFRESH).await;
    assert_eq!(pending_run_ids(&h), [FAILED_RUN_ID]);

    unmute(&h).await;
    assert_eq!(rerun_failed_block(&h), ActionBlock::RerunPending);
}

#[tokio::test]
async fn 重跑status是startup_failure的run要看到新attempt才結束() {
    let h = create(|h| {
        *h.main.runs.lock() = vec![
            fake_data::run(FAILED_RUN_ID, 42, "startup_failure", None, one_day_ago())
                .updated(one_day_ago() + ONE_MINUTE),
        ];
    });
    h.drain().await;
    assert_eq!(h.last().actions[&FAILED_RUN_ID].rerun_all, ActionBlock::None);
    assert_eq!(send(&h, WriteAction::RerunAll, FAILED_RUN_ID).await.outcome, WriteOutcome::Accepted);

    // status 本身是 startup_failure 的 run 是已完成（spec §7.1）：status 不是 completed，但不能因此當成重跑已經開始。
    assert_eq!(h.step().await, 1);
    h.advance(INTERVAL).await;
    assert_eq!(h.github.count(FAILED_DETAIL_PATH), 2);
    assert_eq!(h.last().actions[&FAILED_RUN_ID].rerun_all, ActionBlock::RerunPending);
    assert_eq!(pending_reruns(&h).len(), 1);

    start_second_attempt(&h);
    h.advance(INTERVAL).await;

    assert_eq!(h.last().actions[&FAILED_RUN_ID].run_attempt, 2);
    assert_eq!(pending_reruns(&h), []);
}

// ── 待確認的重跑與取消分開記（controller 的 ruling）────────────────────

#[tokio::test]
async fn 只有受理或結果不確定的重跑是待確認而且看到新attempt就清除() {
    for outcome in [WriteOutcome::Accepted, WriteOutcome::Uncertain, WriteOutcome::Rejected] {
        let h = create(|_| {});
        h.drain().await;
        if outcome == WriteOutcome::Uncertain {
            fail_connection(&h, RERUN_FAILED_PATH);
        } else if outcome == WriteOutcome::Rejected {
            h.github.override_error(RERUN_FAILED_PATH, CONFLICT, "Conflict");
        }

        assert_eq!(rerun(&h).await.outcome, outcome);
        assert_eq!(h.step().await, 1);

        // 被拒代表伺服器沒有執行：不是待確認的重跑，重跑照常可用（spec §6.2 第 1 點只有受理與結果不確定寫 pending_reruns）。
        let pending = outcome != WriteOutcome::Rejected;
        let expected = if pending { ActionBlock::RerunPending } else { ActionBlock::None };
        assert_eq!(rerun_failed_block(&h), expected);
        assert_eq!(h.last().actions[&FAILED_RUN_ID].rerun_all, expected);
        assert_eq!(pending_reruns(&h).len(), usize::from(pending));
        if pending {
            // 寫入的鎖內再檢查讀同一份待確認：不送 POST。
            let again = immediately(rerun(&h));
            assert_not_sent(&again, NotSentReason::Unavailable);
            assert_eq!(again.block, Some(ActionBlock::RerunPending));
        }

        // 第 2 次嘗試（這裡已經是完成的失敗）被 E4 看到：待確認的重跑結束，第 2 次嘗試可以再重跑。
        complete(&start_second_attempt(&h), "failure", now(&h));
        h.post_and_drain(EngineCommand::RefreshAll).await;

        assert_eq!(h.last().actions[&FAILED_RUN_ID].run_attempt, 2);
        assert_eq!(rerun_failed_block(&h), ActionBlock::None);
        assert_eq!(pending_reruns(&h), []);
    }
}

#[tokio::test]
async fn 重跑待確認時新attempt的取消受理後兩者各自追到結束() {
    let h = create(|_| {});
    h.drain().await;

    // 上一次執行：GitHub 已經開始第 2 次嘗試、本地也看到了，pending_reruns 的資料列卻還沒刪掉就結束（例如刪除失敗）。
    let run = start_second_attempt(&h);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    h.cache.upsert_pending_rerun(&pending_rerun(FAILED_RUN_ID, REPO_ID, now(&h))).unwrap();
    h.restart().await;

    // 重新啟動後的第一步（驗證帳號）：讀回的待確認重跑還在，本地的第 2 次嘗試未完成，可以取消。
    assert_eq!(h.step().await, 1);
    assert_eq!(h.last().actions[&FAILED_RUN_ID].cancel, ActionBlock::None);
    let result = send_to(&h, WriteAction::Cancel, REPO_ID, FAILED_RUN_ID, 2).await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);

    // 取消不蓋掉待確認的重跑：E6 看到第 2 次嘗試，重跑照自己的條件結束（刪資料列、轉成完成時通知我），取消中繼續等完成。
    h.drain().await;
    assert_eq!(pending_reruns(&h), []);
    assert!(is_watched(&h, FAILED_RUN_ID));
    assert!(h.last().cancelling.contains_key(&FAILED_RUN_ID));

    complete(&run, "cancelled", now(&h));
    h.advance(INTERVAL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert!(h.last().cancelling.is_empty());
    assert_eq!(h.last().actions[&FAILED_RUN_ID].cancel, ActionBlock::Completed);
    assert_eq!(h.toasts().len(), 1);
    assert_second_attempt_notified_as_watched(&h);
}

// ── 取消中與強制取消（第二階段 spec §6.3、§6.4）──────────────────────

#[tokio::test]
async fn 取消受理後顯示取消中直到完成() {
    let h = create(add_running);
    h.drain().await;
    let sent_at = now(&h);
    assert_eq!(cancel_running(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);

    let expected = CancellingInfo { accepted_at_utc: sent_at, force_sent: false };
    assert_eq!(h.last().cancelling[&RUNNING_RUN_ID], expected);
    let actions = h.last().actions[&RUNNING_RUN_ID];
    assert_eq!(actions.cancel, ActionBlock::CancelPending);
    assert!(!actions.show_force_cancel);
    assert_eq!(actions.force_cancel, ActionBlock::ForceNotYet);

    // 已送出取消：再按一次也不送，寫入的鎖內再檢查看得到（spec §6.4、§7.4）。
    let again = immediately(cancel_running(&h));
    assert_not_sent(&again, NotSentReason::Unavailable);
    assert_eq!(again.block, Some(ActionBlock::CancelPending));

    // 不設時間上限（spec §6.3）：run 還沒完成就一直是取消中。
    h.advance_in_steps(tuning::CANCEL_GRACE_BEFORE_FORCE * 2.0, INTERVAL).await;
    assert!(h.last().cancelling.contains_key(&RUNNING_RUN_ID));

    complete(&run_item(&h, RUNNING_RUN_ID), "cancelled", now(&h));
    h.advance(tuning::QUIET_MAX).await;

    assert!(h.last().cancelling.is_empty());
    assert_eq!(h.last().actions[&RUNNING_RUN_ID].cancel, ActionBlock::Completed);
    assert_eq!(h.github.posts(), [CANCEL_PATH]);
}

/// 「已完成」同可操作性的規則（第二階段 spec §7.1）：status 本身是 startup_failure 的沒有 conclusion，也算完成。
/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 取消中的run變成startup_failure時也清除() {
    let h = create(add_running);
    h.drain().await;
    assert_eq!(cancel_running(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
    assert!(h.last().cancelling.contains_key(&RUNNING_RUN_ID));

    run_item(&h, RUNNING_RUN_ID).set("status", "startup_failure");
    h.advance(INTERVAL).await;

    assert!(h.last().cancelling.is_empty());
    assert_eq!(h.last().actions[&RUNNING_RUN_ID].cancel, ActionBlock::Completed);
}

#[tokio::test]
async fn 取消5分鐘後才出現強制取消() {
    let h = create(add_running);
    h.drain().await;
    assert_eq!(cancel_running(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);

    h.advance_in_steps(tuning::CANCEL_GRACE_BEFORE_FORCE - INTERVAL, INTERVAL).await;
    let waiting = h.last().actions[&RUNNING_RUN_ID];
    assert!(!waiting.show_force_cancel);
    assert_eq!(waiting.force_cancel, ActionBlock::ForceNotYet);
    let early = immediately(send(&h, WriteAction::ForceCancel, RUNNING_RUN_ID));
    assert_not_sent(&early, NotSentReason::Unavailable);
    assert_eq!(early.block, Some(ActionBlock::ForceNotYet));

    // 取消受理滿 CANCEL_GRACE_BEFORE_FORCE、run 仍未完成：出現強制取消（spec §6.4），一般取消照樣停用。
    h.advance(INTERVAL).await;
    let due = h.last().actions[&RUNNING_RUN_ID];
    assert!(due.show_force_cancel);
    assert_eq!(due.force_cancel, ActionBlock::None);
    assert_eq!(due.cancel, ActionBlock::CancelPending);
    assert_eq!(h.github.posts(), [CANCEL_PATH]);
}

#[tokio::test]
async fn 強制取消受理後不再出現() {
    let h = create(add_running);
    h.drain().await;
    let cancelled_at = now(&h);
    assert_eq!(cancel_running(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);
    h.advance_in_steps(tuning::CANCEL_GRACE_BEFORE_FORCE, INTERVAL).await;
    assert!(h.last().actions[&RUNNING_RUN_ID].show_force_cancel);

    assert_eq!(send(&h, WriteAction::ForceCancel, RUNNING_RUN_ID).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);

    // 保留取消受理的時間、記下已送出強制取消：強制取消不再出現，原因是已送出取消（計畫的差異表第 4 列）。
    let expected = CancellingInfo { accepted_at_utc: cancelled_at, force_sent: true };
    assert_eq!(h.last().cancelling[&RUNNING_RUN_ID], expected);
    let actions = h.last().actions[&RUNNING_RUN_ID];
    assert!(!actions.show_force_cancel);
    assert_eq!(actions.force_cancel, ActionBlock::CancelPending);
    let again = immediately(send(&h, WriteAction::ForceCancel, RUNNING_RUN_ID));
    assert_not_sent(&again, NotSentReason::Unavailable);
    assert_eq!(again.block, Some(ActionBlock::CancelPending));
    assert_eq!(h.github.posts(), [CANCEL_PATH, FORCE_CANCEL_PATH]);
}

#[tokio::test]
async fn 取消後5分鐘改用安靜間隔() {
    let h = create(add_running);
    h.drain().await;
    assert_eq!(cancel_running(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);

    // 前 CANCEL_GRACE_BEFORE_FORCE 每 ACTIVE_REPO_INTERVAL × k 查一次：受理後的第一次加上之後每 15 秒一次，共 300 ÷ 15 + 1 = 21 次。
    h.advance_in_steps(tuning::CANCEL_GRACE_BEFORE_FORCE, INTERVAL).await;
    let in_grace = (tuning::CANCEL_GRACE_BEFORE_FORCE / INTERVAL) as usize + 1;
    assert_eq!(h.github.count(RUNNING_DETAIL_PATH), in_grace);

    // 之後改用 QUIET_MAX × k（spec §6.2）。
    h.advance_in_steps(tuning::QUIET_MAX - INTERVAL, INTERVAL).await;
    assert_eq!(h.github.count(RUNNING_DETAIL_PATH), in_grace);
    h.advance(INTERVAL).await;
    assert_eq!(h.github.count(RUNNING_DETAIL_PATH), in_grace + 1);
}

// ── 只查一次 E6、404、停止監看（第二階段 spec §6.2）───────────────────

#[tokio::test]
async fn 被拒的寫入只查一次e6() {
    for (action, run_id, path, detail_path) in [
        (WriteAction::RerunFailedJobs, FAILED_RUN_ID, RERUN_FAILED_PATH, FAILED_DETAIL_PATH),
        (WriteAction::Cancel, RUNNING_RUN_ID, CANCEL_PATH, RUNNING_DETAIL_PATH),
    ] {
        let h = create(add_running);
        h.drain().await;
        h.github.override_error(path, CONFLICT, "Conflict");

        assert_eq!(send(&h, action, run_id).await.outcome, WriteOutcome::Rejected);
        assert_eq!(h.step().await, 1);

        // 只為了把本地狀態對齊伺服器：第一次 E6 有回應就結束，不記成待確認的重跑或取消中。
        h.advance_in_steps(tuning::QUIET_MAX * 2.0, INTERVAL).await;
        assert_eq!(h.github.count(detail_path), 1);
        assert!(h.last().cancelling.is_empty());
        assert_eq!(rerun_failed_block(&h), ActionBlock::None);
        assert_eq!(h.last().actions[&RUNNING_RUN_ID].cancel, ActionBlock::None);
        assert_eq!(pending_reruns(&h), []);
    }
}

/// 每 [`INTERVAL`] 跑一次，回傳這段期間每一次查這筆 run 的時間（從現在起的秒數）。
async fn detail_request_times(h: &EngineHarness, detail_path: &str, total: TimeSpan) -> Vec<i64> {
    let started = now(h);
    let mut times = Vec::new();
    while now(h) - started < total {
        let before = h.github.count(detail_path);
        h.advance(INTERVAL).await;
        if h.github.count(detail_path) > before {
            times.push((now(h) - started).total_seconds() as i64);
        }
    }
    times
}

/// 只查一次的 E6 失敗時從 QUIET_MAX 開始退避，不是進行中 repo 的間隔；E6 回 404 就不再查。
/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 被拒之後的e6失敗時照安靜間隔重試而404就結束() {
    for (status, expected) in [(SERVER_ERROR, vec![300, 900]), (NOT_FOUND, vec![])] {
        let h = create(add_running);
        h.drain().await;
        h.github.override_error(CANCEL_PATH, CONFLICT, "Conflict");
        h.github.override_error(RUNNING_DETAIL_PATH, status, "failed");
        assert_eq!(cancel_running(&h).await.outcome, WriteOutcome::Rejected);
        assert_eq!(h.step().await, 1);
        assert_eq!(h.github.count(RUNNING_DETAIL_PATH), 1);

        let times = detail_request_times(&h, RUNNING_DETAIL_PATH, TimeSpan::from_mins(20)).await;
        assert_eq!(times, expected, "{status}");
    }
}

#[tokio::test]
async fn 取消的結果不確定只查一次e6也不顯示取消中() {
    let h = create(add_running);
    h.drain().await;
    fail_connection(&h, CANCEL_PATH);

    assert_eq!(cancel_running(&h).await.outcome, WriteOutcome::Uncertain);
    assert_eq!(h.step().await, 1);

    // 不知道取消有沒有生效：不標成取消中（spec §6.2），一般取消仍可用；run 本來就未完成，P1 的規則接手。
    assert!(h.last().cancelling.is_empty());
    assert_eq!(h.last().actions[&RUNNING_RUN_ID].cancel, ActionBlock::None);
    h.advance_in_steps(tuning::QUIET_MAX * 2.0, INTERVAL).await;
    assert_eq!(h.github.count(RUNNING_DETAIL_PATH), 1);
}

#[tokio::test]
async fn e6回404時清除待確認的操作() {
    for (action, run_id, detail_path) in [
        (WriteAction::RerunFailedJobs, FAILED_RUN_ID, FAILED_DETAIL_PATH),
        (WriteAction::Cancel, RUNNING_RUN_ID, RUNNING_DETAIL_PATH),
    ] {
        let cancel = action == WriteAction::Cancel;
        let h = create(add_running);
        h.drain().await;

        assert_eq!(send(&h, action, run_id).await.outcome, WriteOutcome::Accepted);
        assert_eq!(h.step().await, 1);
        assert_eq!(pending_reruns(&h).len(), usize::from(!cancel));
        assert_eq!(h.last().cancelling.contains_key(&run_id), cancel);

        // 過了保留期或被刪掉：照 P1 標成已不存在，待確認的操作與 pending_reruns 的資料列一起清除（spec §6.2 第 5 點）。
        h.github.override_error(detail_path, NOT_FOUND, "Not Found");
        h.advance(INTERVAL).await;

        assert_eq!(h.github.count(detail_path), 2);
        assert_eq!(pending_reruns(&h), []);
        assert!(h.last().cancelling.is_empty());
        h.advance_in_steps(tuning::QUIET_MAX, INTERVAL).await;
        assert_eq!(h.github.count(detail_path), 2);
    }
}

#[tokio::test]
async fn repo停止監看時清除待確認的操作() {
    let h = create(add_running);
    h.drain().await;
    assert_eq!(cancel_running(&h).await.outcome, WriteOutcome::Accepted);
    let second = start_rerun(&h).await;
    h.advance_clock(tuning::MUTATIVE_REQUEST_SPACING).await;
    assert_eq!(finished(second).await.outcome, WriteOutcome::Accepted);
    h.drain().await;
    assert_eq!(pending_reruns(&h).len(), 1);
    assert!(h.last().cancelling.contains_key(&RUNNING_RUN_ID));

    // 靜音：不再輪詢這個 repo 的 E6（spec §11.1），待確認的操作一起清除（spec §6.2）。
    set_override(&h, REPO_ID, MUTED).await;
    assert_eq!(pending_reruns(&h), []);
    assert!(h.last().cancelling.is_empty());
    let details = |h: &EngineHarness| h.github.count(FAILED_DETAIL_PATH) + h.github.count(RUNNING_DETAIL_PATH);
    let before = details(&h);
    h.advance_in_steps(INTERVAL * 4.0, INTERVAL).await;
    assert_eq!(details(&h), before);

    // 取消靜音之後也不是待確認：重跑與取消都恢復可用。
    set_override(&h, REPO_ID, RepoOverride::NONE).await;
    assert_eq!(rerun_failed_block(&h), ActionBlock::None);
    assert_eq!(h.last().actions[&RUNNING_RUN_ID].cancel, ActionBlock::None);
    assert!(h.last().cancelling.is_empty());
}

// ── 重跑後的通知（第二階段 spec §8.1）────────────────────────────────

#[tokio::test]
async fn 重跑非追蹤的舊失敗run再失敗時通知() {
    let h = create(use_untracked_branch);
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);
    assert_eq!(h.step().await, 1);

    let run = start_second_attempt(&h);
    h.advance(INTERVAL).await;
    assert!(is_watched(&h, FAILED_RUN_ID));

    // 不屬於任何追蹤鍵，N1 不會發；重跑時自動標記的「完成時通知我」照 N3 通知。
    complete(&run, "failure", now(&h));
    h.advance(tuning::QUIET_MAX).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), [FAILURE_TOAST_TITLE]);
    assert_second_attempt_notified_as_watched(&h);
    assert!(!is_watched(&h, FAILED_RUN_ID));
}

#[tokio::test]
async fn 重跑在一次查詢間隔內就完成時仍通知() {
    let h = create(use_untracked_branch);
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);

    // 第一次 E6 之前就跑完：新的 attempt 第一次被看到就已經完成，在完成觀察的當下直接發 N3（spec §8.1 第 3 步）。
    complete(&start_second_attempt(&h), "failure", now(&h));
    assert_eq!(h.step().await, 1);
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), [FAILURE_TOAST_TITLE]);
    assert_second_attempt_notified_as_watched(&h);
    assert_eq!(pending_reruns(&h), []);
    assert!(h.cache.get_watched().unwrap().is_empty());
}

#[tokio::test]
async fn n3關閉時重跑完成不通知() {
    let h = create(|h| {
        h.change_settings(|settings| settings.notify_watched_run_done = false);
        use_untracked_branch(h);
    });
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);

    // 這則通知照 N3 的開關（spec §8.1）；不屬於追蹤鍵，N1 也不發。
    complete(&start_second_attempt(&h), "failure", now(&h));
    assert_eq!(h.step().await, 1);
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert!(h.toasts().is_empty());
    assert_eq!(pending_reruns(&h), []);
}

#[tokio::test]
async fn 同一筆同時符合n1時只發一則() {
    let h = create(|_| {});
    h.drain().await;
    assert_eq!(rerun(&h).await.outcome, WriteOutcome::Accepted);

    complete(&start_second_attempt(&h), "failure", now(&h));
    assert_eq!(h.step().await, 1);
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    // main 的 latest 失敗（N1）同時是重跑後的 N3：只發一則，記成 N3（P1 §9.1）。
    assert_eq!(toast_titles(&h), [FAILURE_TOAST_TITLE]);
    assert_second_attempt_notified_as_watched(&h);

    // 之後的輪詢再看到同一個結果也不重發（去重鍵，P1 §9.2）。
    h.advance(tuning::QUIET_MAX).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;
    assert_eq!(h.toasts().len(), 1);
}

// ── ETA 樣本（第二階段 spec §8.2）──────────────────────────────────

/// 重跑受理，下一次 E6 就看到第 2 次嘗試花了 [`RERUN_DURATION`] 成功。
async fn rerun_succeeds(h: &EngineHarness) {
    h.drain().await;
    assert_eq!(rerun(h).await.outcome, WriteOutcome::Accepted);
    let started_at = now(h);
    complete(&start_second_attempt(h), "success", started_at + RERUN_DURATION);
    assert_eq!(h.step().await, 1);
}

#[tokio::test]
async fn 重跑過的成功不存eta樣本() {
    let h = create(|_| {});
    rerun_succeeds(&h).await;

    // 只重跑失敗的 job 時耗時通常比完整執行短：run_attempt 不是 1 的成功不存樣本（D13）。
    assert_eq!(h.last().actions[&FAILED_RUN_ID].run_attempt, 2);
    assert_eq!(h.cache.get_duration_samples(REPO_ID, fake_data::WORKFLOW_ID).unwrap(), []);
}

#[tokio::test]
async fn 重跑過的已完成run仍顯示耗時() {
    let h = create(|_| {});
    rerun_succeeds(&h).await;

    // duration_estimator 不動：清單上的耗時照樣顯示（spec §8.2）。
    assert_eq!(h.last().completed_durations[&FAILED_RUN_ID], RERUN_DURATION);
}
