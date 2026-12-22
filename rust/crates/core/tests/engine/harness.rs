//! 引擎的公開介面與測試環境本身。

use std::sync::Arc;

use iigy_core::cancel::Cancel;
use iigy_core::engine::MonitorEngine;
use iigy_core::github::WriteAction;
use iigy_test_support::{EngineHarness, fake_data};

fn assert_send<T: Send>(value: T) -> T {
    value
}

/// App 從 UI 執行緒把使用者操作交給引擎的執行環境（`Handle::spawn`），所以每個 future 都要能跨執行緒搬移。
/// 某個步驟拿著鎖跨 `await`，或請求函式借用了 token，會在這裡編譯失敗。
#[test]
fn 引擎與它的每個操作都可以跨執行緒搬移() {
    fn assert_shared<T: Send + Sync>() {}
    assert_shared::<MonitorEngine>();

    let harness = EngineHarness::new();
    let engine: Arc<MonitorEngine> = harness.engine();
    let cancel = Cancel::none();
    drop(assert_send(engine.start(&cancel)));
    drop(assert_send(engine.run_once(&cancel)));
    drop(assert_send(engine.copy_failed_log(fake_data::REPO_ID, 9001, &cancel)));
    drop(assert_send(engine.check_connection(&cancel)));
    drop(assert_send(engine.send_write(WriteAction::Cancel, fake_data::REPO_ID, 9001, 1, &cancel)));
    drop(assert_send(engine.dispose()));
}

#[test]
fn 測試環境建好引擎但還沒發布任何東西() {
    let harness = EngineHarness::create(|harness| harness.change_settings(|settings| settings.log_tail_lines = 50));

    assert!(harness.engine().latest_snapshot().is_none());
    assert!(harness.snapshots().is_empty());
    assert!(harness.toasts().is_empty());
    assert_eq!(harness.settings().log_tail_lines, 50);
    assert_eq!(harness.tokens.calls(), 0);
    assert_eq!(harness.error_log_text(), "");
    assert_eq!(harness.api_log_text(), "");
    assert_eq!(harness.cache.get_repos().unwrap(), []);
}

#[test]
fn 弄壞的資料表讀寫時回報損毀而其他資料表照常() {
    let harness = EngineHarness::new();
    harness
        .execute("INSERT INTO watched_runs (run_id, created_at) VALUES (9001, '2026-10-24T02:00:00.0000000+00:00');");
    assert!(harness.cache.get_watched().unwrap().contains(&9001));

    harness.corrupt_table("repos");

    assert!(harness.cache.get_repos().unwrap_err().is_database_corruption());
    assert!(harness.cache.get_watched().unwrap().contains(&9001));
}
