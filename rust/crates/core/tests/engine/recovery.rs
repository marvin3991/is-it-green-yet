//! 重建資料庫與喚醒裡，翻譯的測試看不出差別的規則（C# 版沒有對應的測試）：故意改錯程式時沒有任何測試失敗，所以補上。

use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iigy_core::cancel::Cancel;
use iigy_core::engine::{ActionBlock, EngineCommand};
use iigy_core::models::{AuthMode, OverallState, RepoCategory};
use iigy_core::time::TimeSpan;
use iigy_core::{hooks, tuning};
use iigy_test_support::engine_harness::start;
use iigy_test_support::fake_data::{MY_ID, REPO_ID, REPO_NAME, run, workflow_of};
use iigy_test_support::{EngineHarness, settle};
use serde_json::Value;

/// 引擎重建資料庫之後、寫回與重讀之前，對新的資料庫執行一次 `sql`。
fn once_after_rebuild(h: &Arc<EngineHarness>, sql: &'static str) {
    let harness = Arc::downgrade(h);
    let armed = AtomicBool::new(true);
    h.clock.before_utc_now(move || {
        if hooks::called_from("ResetAfterDatabaseRecovery") && armed.swap(false, Ordering::Relaxed) {
            harness.upgrade().expect("the test is still running").execute(sql);
        }
    });
}

/// 帳號與「完成時通知我」寫不回新的資料庫、也讀不回來時，記憶體裡的值照樣沿用。
#[tokio::test]
async fn 重建後寫不回去的帳號與標記仍沿用記憶體裡的值() {
    let h = Arc::new(EngineHarness::create(|h| {
        let _ = h.main.repo.clone().owner(MY_ID, "User");
        h.main.runs.lock().push(run(9001, 42, "in_progress", None, start()));
    }));
    h.drain().await;
    h.engine().post(EngineCommand::SetWatched { run_id: 9001, watched: true });
    h.drain().await;
    assert_eq!(h.repo_row(REPO_ID).repo.category, RepoCategory::Own);

    once_after_rebuild(&h, "DROP TABLE account; DROP TABLE watched_runs;");
    h.corrupt_table("repos");
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;

    assert_eq!(h.engine().database_rebuild_count(), 1);
    let log = h.error_log_text();
    assert!(log.contains("寫回帳號") && log.contains("寫回完成時通知我的標記"), "{log}");
    assert!(h.last().watched_run_ids.contains(&9001));
    // 不知道帳號時，自己的 repo 會變成組織的。
    assert_eq!(h.repo_row(REPO_ID).repo.category, RepoCategory::Own);
}

/// 重讀到一半失敗時，push 權限是不確定，不留著重建之前的值。
#[tokio::test]
async fn 重建後重讀失敗時不沿用舊的push權限() {
    let h = Arc::new(EngineHarness::create(|h| {
        h.change_settings(|settings| settings.allow_write_actions = true);
        let _ = h.main.repo.clone().push(false);
        h.main.runs.lock().push(run(9001, 42, "completed", Some("failure"), start()));
    }));
    h.drain().await;
    assert_eq!(h.last().actions[&9001].rerun_all, ActionBlock::MissingPermission);

    // 之後的回應不再帶權限：只剩記憶體裡的值會讓寫入停用。
    h.main.repo.set("permissions", Value::Null);
    once_after_rebuild(&h, "DROP TABLE account;");
    h.corrupt_table("repos");
    h.advance(tuning::QUIET_MAX).await;

    assert_eq!(h.engine().database_rebuild_count(), 1);
    assert_eq!(h.last().actions[&9001].rerun_all, ActionBlock::None);
}

/// 空白的資料庫沒有上次成功的時間：重建之後還沒有任何回應時，「最後更新」仍是記憶體裡的。
#[tokio::test]
async fn 重建後還沒有新的回應時最後更新時間不變() {
    let h = EngineHarness::new();
    h.drain().await;
    assert_eq!(h.last().last_updated_utc, Some(start()));

    h.github.set_network_down(true);
    h.corrupt_table("status_snapshot");
    h.advance(tuning::STATUS_HEARTBEAT_INTERVAL).await;
    h.step().await;

    assert_eq!(h.engine().database_rebuild_count(), 1);
    assert_eq!(h.last().last_updated_utc, Some(start()));
}

/// 重建之前送過的補抓不算這一次的：重新查完之前，看得到的全部成功不代表全部成功。
#[tokio::test]
async fn 重建後補抓重新送出之前不報綠燈() {
    const DEPLOY: i64 = 161_336;
    let h = EngineHarness::create(|h| {
        h.main.workflows.lock().push(workflow_of(DEPLOY, "Deploy", ".github/workflows/deploy.yml", REPO_NAME));
        h.main.runs.lock().push(run(9001, 42, "completed", Some("success"), start() - TimeSpan::from_days(1)));
        // 早就被擠出第 1 頁，只有補抓看得到。
        let created = start() - TimeSpan::from_days(2);
        h.main.older_runs.lock().push(run(9050, 7, "completed", Some("failure"), created).workflow_id(DEPLOY));
    });
    h.drain().await;
    assert_eq!(h.last().summary.state, OverallState::Failure);

    let before = h.snapshots().len();
    h.corrupt_table("repos");
    h.advance(tuning::QUIET_MAX).await;

    assert_eq!(h.engine().database_rebuild_count(), 1);
    let states: Vec<OverallState> = h.snapshots()[before..].iter().map(|snapshot| snapshot.summary.state).collect();
    assert!(states.contains(&OverallState::NoData), "{states:?}");
    assert!(!states.contains(&OverallState::Success), "{states:?}");
    assert_eq!(states.last(), Some(&OverallState::Failure));
}

/// 沒有請求可以送、狀態表也不寫的期間，只有「重建的重試」會叫醒迴圈。
#[tokio::test]
async fn 改名重建失敗後迴圈到了重試的時間自己醒來() {
    let h = EngineHarness::create_without_token(|h| {
        // PAT 模式沒有定期重新檢查：未登入時沒有別的事要醒來做。
        h.change_settings(|settings| settings.auth_mode = AuthMode::Pat);
        h.tokens.returns_none();
    });
    h.engine().start(&Cancel::none()).await.unwrap();
    settle().await;

    // 別的程式開著 cache.db：改名失敗，退避。
    h.corrupt_table("status_snapshot");
    let other_program = File::open(h.database_path()).unwrap();
    h.advance_clock(tuning::STATUS_HEARTBEAT_INTERVAL).await;
    assert!(h.error_log_text().contains("重建快取資料庫"));
    assert_eq!(h.engine().database_rebuild_count(), 0);

    drop(other_program);
    h.advance_clock(tuning::ENGINE_TICK).await;

    assert_eq!(h.engine().database_rebuild_count(), 1);
    h.engine().dispose().await;
}

/// 睡眠前收到 Suspend、醒來卻沒有 Resume：靠 tick 的間隔恢復輪詢（spec §6.5 喚醒的備援）。
#[tokio::test]
async fn 沒有收到喚醒事件時靠tick的間隔恢復輪詢() {
    let h = EngineHarness::new();
    h.drain().await;
    h.engine().tick();
    h.post_and_drain(EngineCommand::Suspend).await;
    let before = h.github.requests().len();

    h.clock.advance(tuning::SLEEP_GAP_THRESHOLD);
    assert_eq!(h.drain().await, 0);
    h.clock.advance(tuning::ENGINE_TICK);
    h.engine().tick();
    h.drain().await;

    assert!(h.github.requests().len() > before);
}
