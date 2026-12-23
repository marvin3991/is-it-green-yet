//! C# 版沒有測到、移植時補的規則：狀態表的讀回與寫入、命令列的刷新（`monitor_engine/status.rs`）。
//! 故意放進移植錯誤時沒有測試失敗，才補在這裡；期望值照 C# 的原始碼（MonitorEngine.Status.cs）。
//! 比較細的情境（限流與橫幅、退避、驗證、補做的完整重抓、狀態表的讀回等）另外寫成 C# 的測試在 C# 版跑過，結果相同。

use std::fs::File;
use std::sync::Arc;

use iigy_core::cancel::Cancel;
use iigy_core::data::StatusSnapshotRow;
use iigy_core::engine::EngineCommand;
use iigy_core::hooks::called_from;
use iigy_core::models::AuthMode;
use iigy_core::status::status_json;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::engine_harness::{PROBE_A_PATH, PULLS_PATH, start};
use iigy_test_support::fake_data::{self, REPO_ID};
use iigy_test_support::{EngineHarness, settle};
use parking_lot::Mutex;

use super::gaps_requests::{SECONDARY_LIMIT, USER_PATH, deny, go_offline, quiet};
use super::status::MUTED;

const FORBIDDEN: u16 = 403;
const GONE: u16 = 410;
const INTERNAL_SERVER_ERROR: u16 = 500;
const HEARTBEAT: TimeSpan = tuning::STATUS_HEARTBEAT_INTERVAL;
const TICK: TimeSpan = tuning::ENGINE_TICK;

// ── 讀回與寫入 ────────────────────────────────────────────────────

/// 重新啟動時三個欄位各自讀回：上一次刷新到一半就結束、或標了 partial 的，等著的命令列看到的不變。
#[tokio::test]
async fn 重新啟動時沿用上一次的序號與partial() {
    let h = quiet().await;
    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;
    assert_eq!(sequences(&row(&h)), (1, 0, false));
    h.restart().await;
    h.step().await;
    assert_eq!(sequences(&row(&h)), (1, 0, false));

    h.drain().await;
    go_offline(&h).await;
    h.post_and_drain(EngineCommand::CliRefresh).await;
    assert_eq!(sequences(&row(&h)), (2, 2, true));
    h.restart().await;
    h.step().await;
    assert_eq!(sequences(&row(&h)), (2, 2, true));
}

/// SQLite 的錯誤不當成「那一列讀不懂」：初始化退避後重試，序號不會被當成 0。
#[tokio::test]
async fn 讀不到狀態表時初始化退避後重試而序號沿用() {
    let h = quiet().await;
    h.post_and_drain(EngineCommand::CliRefresh).await;
    h.restart().await;
    h.execute("ALTER TABLE status_snapshot RENAME TO status_hidden;");

    assert_eq!(h.step().await, 0);
    assert!(h.error_log_text().contains("讀取快取資料庫"));
    assert!(!h.error_log_text().contains("讀取狀態表的刷新序號"));

    h.execute("ALTER TABLE status_hidden RENAME TO status_snapshot;");
    h.advance(TICK).await;
    assert_eq!(sequences(&row(&h)), (1, 1, false));
}

/// 還沒讀回序號之前不寫狀態表：否則會用 0 蓋掉上一次執行的序號。
#[tokio::test]
async fn 初始化完成之前不寫狀態表() {
    let h = quiet().await;
    h.post_and_drain(EngineCommand::CliRefresh).await;
    h.restart().await;
    let stopped = row(&h);
    assert!(stopped.stopped_at.is_some());
    h.execute("ALTER TABLE repo_overrides RENAME TO overrides_hidden;");

    let published = h.snapshots().len();
    assert_eq!(h.step().await, 0);

    assert!(h.snapshots().len() > published);
    assert_eq!(row(&h), stopped);
}

/// 結束時一定寫 stopped_at，不等寫入失敗之後的重試時間。
#[tokio::test]
async fn 寫入失敗後等重試時結束照樣寫stopped_at() {
    let h = quiet().await;
    h.execute("CREATE TRIGGER block_status BEFORE UPDATE ON status_snapshot BEGIN SELECT RAISE(ABORT, '測試'); END;");
    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;
    h.execute("DROP TRIGGER block_status;");
    h.step().await;
    assert_eq!(sequences(&row(&h)), (0, 0, false));

    h.engine().dispose().await;

    let row = row(&h);
    assert_eq!(row.stopped_at, Some(start()));
    assert_eq!(sequences(&row), (1, 0, false));
}

/// 失敗後的重試成功就回到平常的規則：內容改變立即寫，沒有改變時等心跳。
#[tokio::test]
async fn 重試成功之後恢復內容改變才寫() {
    let h = quiet().await;
    h.execute("CREATE TRIGGER block_status BEFORE UPDATE ON status_snapshot BEGIN SELECT RAISE(ABORT, '測試'); END;");
    h.post_and_drain(EngineCommand::CliRefresh).await;
    h.execute("DROP TRIGGER block_status;");
    h.advance(HEARTBEAT).await;
    assert_eq!(sequences(&row(&h)), (1, 1, false));
    let written_at = row(&h).written_at;

    h.advance_in_steps(TimeSpan::from_secs(30), TICK).await;
    assert_eq!(row(&h).written_at, written_at);

    h.post_and_drain(EngineCommand::SetOverride { repo_id: REPO_ID, value: MUTED }).await;
    assert_eq!(row(&h).written_at, written_at + TimeSpan::from_secs(30));
}

/// 暫停剛好結束的那一步，收到指令時就寫的那一次也已經沒有恢復時間。
#[tokio::test]
async fn 暫停結束的那一步寫入的狀態沒有恢復時間() {
    let h = quiet().await;
    deny(&h, PROBE_A_PATH, 1, FORBIDDEN, SECONDARY_LIMIT, &[("retry-after", "60")]);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(paused_until(&row(&h)).is_some());
    let at_request = record_row_at_first_request(&h);

    h.clock.advance(tuning::MIN_RATE_LIMIT_WAIT);
    h.engine().post(EngineCommand::CliRefresh);
    h.step().await;

    let at_request = at_request.lock().clone().expect("a request was sent");
    assert_eq!(sequences(&at_request), (1, 0, false));
    assert_eq!(paused_until(&at_request), None);
}

// ── 命令列刷新 ────────────────────────────────────────────────────

/// 開始刷新失敗時，已經收尾的序號在收到指令的當下就寫，不等這一步的請求。
#[tokio::test]
async fn 開始刷新失敗時送請求之前就寫入序號() {
    let h = quiet().await;
    // 開始之前先讓 E4 到期：指令失敗的那一步仍然有請求要送。
    h.clock.advance(tuning::QUIET_MAX);
    let clock = h.clock.clone();
    h.clock.before_utc_now(move || {
        if called_from("FullRefresh") {
            clock.clear_before_utc_now();
            panic!("模擬的例外");
        }
    });
    let at_request = record_row_at_first_request(&h);

    h.engine().post(EngineCommand::CliRefresh);
    assert_eq!(h.step().await, 1);

    assert!(h.error_log_text().contains("處理指令 CliRefresh"));
    let at_request = at_request.lock().clone().expect("a request was sent");
    assert_eq!(sequences(&at_request), (1, 1, true));
}

/// 最後一個目標的回應是版本錯誤：這一批雖然空了，但是被全域狀態擋住，標 partial。
#[tokio::test]
async fn 這一批的最後一個回應是版本錯誤時標partial() {
    let h = quiet().await;
    deny(&h, PULLS_PATH, 1, GONE, "This API version is no longer supported.", &[]);

    h.post_and_drain(EngineCommand::CliRefresh).await;

    assert_eq!(h.github.api_requests().last().map(String::as_str), Some(PULLS_PATH));
    assert_eq!(sequences(&row(&h)), (1, 1, true));
}

/// 睡眠中收到命令列刷新：立即完成並標 partial，不留到喚醒之後。
#[tokio::test]
async fn 睡眠中收到命令列刷新立即完成並標partial() {
    let h = quiet().await;
    h.engine().post(EngineCommand::Suspend);

    assert_eq!(h.post_and_drain(EngineCommand::CliRefresh).await, 0);

    assert_eq!(sequences(&row(&h)), (1, 1, true));
}

// ── 背景迴圈 ──────────────────────────────────────────────────────

/// 狀態表還不能寫的期間（初始化還沒成功、等改名重建的重試），心跳不叫醒迴圈：只在下一次重試時醒來。
#[tokio::test]
async fn 狀態表不能寫的期間心跳不叫醒迴圈() {
    // 初始化：1 秒、2 秒、4 秒後各重試一次。
    let h = quiet().await;
    h.restart().await;
    h.execute("ALTER TABLE repos RENAME TO repos_hidden;");
    h.engine().start(&Cancel::none()).await.unwrap();
    settle().await;
    assert_eq!(wakes_per_tick(&h, 7).await, [true, false, true, false, false, false, true]);
    h.engine().dispose().await;
}

#[tokio::test]
async fn 等改名重建的期間到了心跳的時間也不叫醒迴圈() {
    let h = EngineHarness::create_without_token(|h| {
        // PAT 模式沒有定期重新檢查：未登入時沒有別的事要醒來做。
        h.change_settings(|settings| settings.auth_mode = AuthMode::Pat);
        h.tokens.returns_none();
    });
    h.engine().start(&Cancel::none()).await.unwrap();
    settle().await;

    // 別的程式開著 cache.db：改名一直失敗，重試的間隔倍增到 64 秒以上。
    h.corrupt_table("status_snapshot");
    let other_program = File::open(h.database_path()).unwrap();
    for _ in 0..(HEARTBEAT.ticks() * 2 / TICK.ticks()) {
        h.advance_clock(TICK).await;
    }
    // 第 60 秒的心跳讀到損毀，之後的 1、3、7、15、31、63 秒各重試一次；第 120 秒又到了心跳的時間，只有第 123 秒那一次醒來。
    assert_eq!(wakes_per_tick(&h, 5).await, [false, false, true, false, false]);

    drop(other_program);
    h.engine().dispose().await;
}

/// 刷新的目標一直送不出去時，迴圈在滿 90 秒的那一刻自己醒來收尾，不等下一次心跳或 E1 的重試。
#[tokio::test]
async fn 刷新滿90秒時迴圈自己醒來收尾() {
    let h = quiet().await;
    h.github.override_error(USER_PATH, INTERNAL_SERVER_ERROR, "Server Error");
    h.restart().await;
    h.engine().start(&Cancel::none()).await.unwrap();
    settle().await;
    // E1 在第 0、30、90、210 秒送；晚 5 秒才刷新，滿 90 秒的那一刻沒有別的事會叫醒迴圈。
    h.advance_clock(TimeSpan::from_secs(5)).await;
    h.engine().post(EngineCommand::CliRefresh);
    h.advance_clock(TimeSpan::ZERO).await;
    assert_eq!(sequences(&row(&h)), (1, 0, false));

    for _ in 1..tuning::REFRESH_COMPLETION_MAX.ticks() / TICK.ticks() {
        h.advance_clock(TICK).await;
    }
    assert_eq!(sequences(&row(&h)), (1, 0, false));
    h.advance_clock(TICK).await;

    assert_eq!(sequences(&row(&h)), (1, 1, true));
    h.engine().dispose().await;
}

/// 建立快照一直失敗、心跳早就到了：每一秒最多再試一次，迴圈不空轉。
#[tokio::test]
async fn 建立快照一直失敗時迴圈不空轉() {
    const FAILURE: &str = "建立快照";
    let h = quiet().await;
    h.execute("ALTER TABLE workflows RENAME TO workflows_hidden;");
    h.main.runs.lock().insert(0, fake_data::run(9002, 43, "completed", Some("success"), start()));
    h.post_and_drain(EngineCommand::RefreshAll).await;
    h.engine().start(&Cancel::none()).await.unwrap();
    h.advance_clock(HEARTBEAT).await;
    let failures = h.error_log_text().matches(FAILURE).count();
    assert!(failures > 0);

    settle().await;
    settle().await;

    assert_eq!(h.error_log_text().matches(FAILURE).count(), failures);
    h.engine().dispose().await;
}

// ── 輔助 ───────────────────────────────────────────────────────────

fn row(h: &EngineHarness) -> StatusSnapshotRow {
    h.cache.get_status_snapshot().unwrap().expect("a status row")
}

/// 命令列刷新的 started、done 與 partial。
fn sequences(row: &StatusSnapshotRow) -> (i64, i64, bool) {
    (row.refresh_started_seq, row.refresh_done_seq, row.refresh_partial)
}

fn paused_until(row: &StatusSnapshotRow) -> Option<DateTimeOffset> {
    status_json::deserialize(&row.status_json).unwrap().expect("a status payload").connection.paused_until
}

/// 下一個請求送出時，狀態表的那一列。
fn record_row_at_first_request(h: &EngineHarness) -> Arc<Mutex<Option<StatusSnapshotRow>>> {
    let recorded = Arc::new(Mutex::new(None));
    let (slot, cache) = (recorded.clone(), h.cache.clone());
    h.github.on_request(move |_| {
        slot.lock().get_or_insert_with(|| cache.get_status_snapshot().unwrap().unwrap());
    });
    recorded
}

/// 一秒一秒推進 `count` 次，背景迴圈每一秒有沒有醒來（醒來一次就發布一份快照）。
async fn wakes_per_tick(h: &EngineHarness, count: usize) -> Vec<bool> {
    let mut wakes = Vec::new();
    for _ in 0..count {
        let published = h.snapshots().len();
        h.advance_clock(TICK).await;
        wakes.push(h.snapshots().len() > published);
    }
    wakes
}
