//! 啟動、背景迴圈、一步的收尾與結束裡，翻譯的測試看不出差別的規則（MonitorEngine.cs；C# 版沒有對應的測試）：
//! 故意改錯程式時沒有任何測試失敗，所以補上。期望值用同樣的情境在 C# 版的引擎上跑過。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iigy_core::auth::AuthStatus;
use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::engine::{BannerKind, EngineCommand};
use iigy_core::models::{AuthMode, RefreshMode, RepoOverride};
use iigy_core::time::TimeSpan;
use iigy_core::{CoreError, hooks, tuning};
use iigy_test_support::engine_harness::{PROBE_A_PATH, PULLS_PATH, RELEASE_PATH, start};
use iigy_test_support::fake_data::{REPO_ID, run};
use iigy_test_support::{EngineHarness, settle};

use super::status::assert_loop_is_idle;

const SECOND: TimeSpan = TimeSpan::from_secs(1);

const USER_PATH: &str = "/user";

/// 初始化讀不到（不是損毀）的資料庫，與改回來。
const HIDE_REPOS: &str = "ALTER TABLE repos RENAME TO repos_hidden;";
const SHOW_REPOS: &str = "ALTER TABLE repos_hidden RENAME TO repos;";

/// 讀 DB 失敗時 error.log 的標題。
const LOAD_CONTEXT: &str = "讀取快取資料庫";

// ── 啟動 ──────────────────────────────────────────────────────────

#[tokio::test]
async fn 初始化被取消之後可以再啟動一次() {
    let h = EngineHarness::new();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(h.engine().start(&Cancel::from(cancelled)).await, Err(CoreError::Cancelled)));

    start_loop(&h).await;
    assert_eq!(h.github.count(USER_PATH), 1);

    // 迴圈已經在跑：這次才是重複啟動。
    assert!(matches!(h.engine().start(&Cancel::none()).await, Err(CoreError::InvalidOperation(_))));
    h.engine().dispose().await;
}

/// `start` 回傳之前就有第一份快照，畫面不必等迴圈跑第一步。
#[tokio::test]
async fn 讀不到資料庫時啟動回傳之前就發布帶橫幅的快照() {
    let h = EngineHarness::new();
    h.execute(HIDE_REPOS);

    h.engine().start(&Cancel::none()).await.unwrap();

    assert_eq!(h.snapshots().len(), 1);
    assert_eq!(banner_kind(&h), Some(BannerKind::UnexpectedError));
    h.engine().dispose().await;
}

/// 退避從 `ENGINE_TICK` 起倍增；還沒有初始化時沒有別的事會叫醒迴圈。
#[tokio::test]
async fn 讀不到資料庫時迴圈自己醒來重試而且間隔加倍() {
    let h = EngineHarness::new();
    h.execute(HIDE_REPOS);
    start_loop(&h).await;
    assert_eq!(logged(&h, LOAD_CONTEXT), 1);

    // 失敗的時間是第 0、1、3 秒。
    for expected in [2, 2, 3] {
        h.advance_clock(SECOND).await;
        assert_eq!(logged(&h, LOAD_CONTEXT), expected);
    }
    h.execute(SHOW_REPOS);

    // 下一次在第 7 秒。
    h.advance_clock(TimeSpan::from_secs(3)).await;
    assert_eq!(h.github.count(USER_PATH), 0);
    h.advance_clock(SECOND).await;

    assert_eq!(h.github.count(USER_PATH), 1);
    assert_eq!(logged(&h, LOAD_CONTEXT), 3);
    h.engine().dispose().await;
}

/// 取 token 本身丟出錯誤：照未登入運作，不當成初始化失敗、不會每一步都再取一次。
#[tokio::test]
async fn 啟動時取token失敗只回報一次並照未登入運作() {
    let h = EngineHarness::create_without_token(|h| {
        h.tokens.fails(CoreError::InvalidOperation("測試注入的取 token 失敗".to_owned()));
    });

    h.step().await;
    h.step().await;

    assert_eq!(h.tokens.calls(), 1);
    assert_eq!(logged(&h, "取得 token"), 1);
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(banner_kind(&h), Some(BannerKind::Unauthorized));
    assert!(h.github.requests().is_empty());
}

// ── 迴圈自己醒來 ──────────────────────────────────────────────────
//
// 每一個都先推進到前 1 秒：狀態表的心跳在那一刻一起到期、重新起算，最後 1 秒只剩要測的那件事會叫醒迴圈。

#[tokio::test]
async fn 未登入時迴圈自己醒來重新取得token() {
    let h = EngineHarness::create_without_token(|h| {
        h.tokens.returns_none().returns_none();
    });
    start_loop(&h).await;

    h.advance_clock(tuning::AUTH_RECHECK_INTERVAL - SECOND).await;
    assert_eq!(h.tokens.calls(), 1);
    h.advance_clock(SECOND).await;

    assert_eq!(h.tokens.calls(), 2);
    h.engine().dispose().await;
}

#[tokio::test]
async fn 迴圈自己醒來清理舊資料() {
    let h = create_signed_out();
    start_loop(&h).await;

    // 不屬於任何 run 的通知紀錄，清理時會刪掉。
    h.execute("INSERT INTO notified VALUES (1, 1, 'failure', NULL, '2026-10-24T00:00:00.0000000Z', 1);");
    h.advance_clock(tuning::CLEANUP_INTERVAL - SECOND).await;
    assert!(h.cache.contains(1, 1, "failure").unwrap());
    h.advance_clock(SECOND).await;

    assert!(!h.cache.contains(1, 1, "failure").unwrap());
    h.engine().dispose().await;
}

#[tokio::test]
async fn 迴圈自己醒來判斷要不要檢查新版本() {
    let h = EngineHarness::create(|h| {
        h.set_app_version("0.2.0");
        h.change_settings(|settings| {
            // 沒有輪詢會叫醒迴圈；啟動後 1 小時才滿 3 天。
            settings.refresh_mode = RefreshMode::Paused;
            settings.check_for_updates = true;
            let due_in = tuning::UPDATE_CHECK_LOCAL_INTERVAL;
            settings.last_update_check_utc = Some(start() - TimeSpan::from_days(3) + due_in);
        });
    });
    start_loop(&h).await;

    h.advance_clock(tuning::UPDATE_CHECK_LOCAL_INTERVAL - SECOND).await;
    assert_eq!(h.github.count(RELEASE_PATH), 0);
    h.advance_clock(SECOND).await;

    assert_eq!(h.github.count(RELEASE_PATH), 1);
    h.engine().dispose().await;
}

/// 未登入時沒有請求在等暫停結束，角標與橫幅仍要在暫停結束的那一刻換掉。
#[tokio::test]
async fn 未登入時全域暫停結束的那一刻迴圈自己醒來() {
    let retry_after = TimeSpan::from_secs(120);
    let h = EngineHarness::create(|h| h.change_settings(|settings| settings.auth_mode = AuthMode::Pat));
    h.drain().await;
    h.github.override_times(PROBE_A_PATH, 1, |github, _| {
        Ok(github.error(403, "You have exceeded a secondary rate limit.", &[("retry-after", "120")]))
    });
    h.post_and_drain(EngineCommand::RefreshAll).await;
    h.tokens.returns_none();
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    start_loop(&h).await;

    h.advance_clock(retry_after - SECOND).await;
    assert!(!h.api_log_text().contains("resumed"));
    h.advance_clock(SECOND).await;

    assert!(h.api_log_text().contains("resumed"));
    h.engine().dispose().await;
}

/// 有到期的請求、節流器還不放行：等到放行，不是一直空轉。
#[tokio::test]
async fn 每分鐘上限用完時背景迴圈不空轉() {
    let h = EngineHarness::new();
    h.fill_request_window().await;
    h.engine().post(EngineCommand::RefreshAll);

    start_loop(&h).await;
    assert_loop_is_idle(&h).await;
    assert_eq!(h.github.requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);

    h.advance_clock(tuning::REQUEST_WINDOW).await;
    assert!(h.github.requests().len() > tuning::MAX_REQUESTS_PER_MINUTE);
    h.engine().dispose().await;
}

/// tick 的間隔要**超過** `SLEEP_GAP_THRESHOLD` 才算剛從睡眠醒來。
#[tokio::test]
async fn tick的間隔剛好等於門檻時不算喚醒() {
    let h = EngineHarness::new();
    h.drain().await;
    let pulls = h.github.count(PULLS_PATH);

    h.engine().tick();
    h.clock.advance(tuning::SLEEP_GAP_THRESHOLD);
    h.engine().tick();
    h.drain().await;

    assert_eq!(h.github.count(PULLS_PATH), pulls);
}

// ── 一步失敗之後 ──────────────────────────────────────────────────

/// 清理的時間先記下再清理：清理失敗時不會每一步都先失敗在這裡、永遠輪不到送請求。
#[tokio::test]
async fn 清理失敗時下一步照常輪詢() {
    const BLOCKED: &str = "測試擋住清理";
    let h = EngineHarness::create(|h| {
        h.execute(&format!(
            "INSERT INTO notified VALUES (1, 1, 'failure', NULL, '2026-10-24T00:00:00.0000000Z', 1);
             CREATE TRIGGER block_cleanup BEFORE DELETE ON notified BEGIN SELECT RAISE(ABORT, '{BLOCKED}'); END;"
        ));
    });

    assert_eq!(h.step().await, 0);
    assert_eq!(logged(&h, BLOCKED), 1);

    assert!(h.drain().await > 0);
    assert_eq!(logged(&h, BLOCKED), 1);
}

/// 命令列刷新接著開始的那一次在 `step` 的保護之外：整步失敗，迴圈自己攔下，`ENGINE_TICK` 之後繼續。
#[tokio::test]
async fn 整步失敗時迴圈過一個tick再繼續() {
    let h = EngineHarness::new();
    h.drain().await;
    h.engine().post(EngineCommand::CliRefresh);
    h.engine().post(EngineCommand::CliRefresh);

    // 第一次刷新的請求送出之後才失敗：輪到的是接著開始的那一次。
    let sent = Arc::new(AtomicBool::new(false));
    let armed = Arc::clone(&sent);
    h.github.on_request(move |_| armed.store(true, Ordering::Relaxed));
    h.clock.before_utc_now(move || {
        if hooks::called_from("FullRefresh") && sent.swap(false, Ordering::Relaxed) {
            panic!("測試注入的全量刷新例外");
        }
    });
    start_loop(&h).await;
    assert!(h.error_log_text().contains("監看迴圈"));
    let published = h.snapshots().len();
    settle().await;
    assert_eq!(h.snapshots().len(), published);

    h.advance_clock(tuning::ENGINE_TICK).await;

    assert!(h.snapshots().len() > published);
    h.engine().dispose().await;
}

/// 序號只給真的發布出去的快照：App 用它判斷收到的快照是不是寫入回傳之後的（第二階段 spec §5.3）。
#[tokio::test]
async fn 建立失敗的快照不佔序號() {
    let h = EngineHarness::create(|h| h.main.runs.lock().push(run(9001, 42, "in_progress", None, start())));
    h.drain().await;
    h.restart().await;
    let published = h.snapshots().len();

    // 初始化不讀耗時樣本，組快照才讀。
    h.execute("ALTER TABLE duration_samples RENAME TO duration_samples_hidden;");
    h.step().await;
    assert!(h.error_log_text().contains("建立快照"));
    assert_eq!(h.snapshots().len(), published);

    h.execute("ALTER TABLE duration_samples_hidden RENAME TO duration_samples;");
    h.step().await;
    h.step().await;

    let sequences: Vec<i64> = h.snapshots()[published..].iter().map(|snapshot| snapshot.sequence).collect();
    assert_eq!(sequences, [1, 2]);
}

// ── 結束 ──────────────────────────────────────────────────────────

/// 停止中的取消不是錯誤。
#[tokio::test]
async fn 請求還在路上時結束不寫error_log() {
    let h = EngineHarness::new();
    let hold = h.github.hold_path(USER_PATH);
    start_loop(&h).await;
    assert!(hold.is_seen());

    h.engine().dispose().await;

    assert_eq!(h.error_log_text(), "");
}

/// `dispose` 等到迴圈真的結束才回傳：之後 App 可以放心關掉資料庫與記錄。
#[tokio::test]
async fn 結束回傳時迴圈已經放掉引擎() {
    let h = EngineHarness::new();
    start_loop(&h).await;

    let engine = h.engine();
    engine.dispose().await;

    // 只剩測試環境與這裡各一份。
    assert_eq!(Arc::strong_count(&engine), 2);
}

/// 一個選擇寫不進去，排在後面的照樣寫。
#[tokio::test]
async fn 結束前寫入的選擇其中一個失敗時其他照樣寫入() {
    let h = EngineHarness::create(|h| h.main.runs.lock().push(run(9001, 42, "in_progress", None, start())));
    h.drain().await;
    h.execute("DROP TABLE repo_overrides;");

    let muted = RepoOverride { muted: true, force_included: false };
    h.engine().post(EngineCommand::SetOverride { repo_id: REPO_ID, value: muted });
    h.engine().post(EngineCommand::SetWatched { run_id: 9001, watched: true });
    h.engine().dispose().await;

    assert_eq!(logged(&h, "結束前寫入指令 SetOverride"), 1);
    assert!(h.cache.get_watched().unwrap().contains(&9001));
}

// ── 輔助 ──────────────────────────────────────────────────────────

/// 啟動背景迴圈，讓它跑到停下來等。
async fn start_loop(h: &EngineHarness) {
    h.engine().start(&Cancel::none()).await.unwrap();
    settle().await;
}

/// 未登入、也不會自己重新取得 token：只有狀態表的心跳與清理會叫醒迴圈。
fn create_signed_out() -> EngineHarness {
    EngineHarness::create_without_token(|h| {
        h.change_settings(|settings| settings.auth_mode = AuthMode::Pat);
        h.tokens.returns_none();
    })
}

fn banner_kind(h: &EngineHarness) -> Option<BannerKind> {
    h.last().banner.as_ref().map(|banner| banner.kind)
}

/// error.log 裡出現過幾次。
fn logged(h: &EngineHarness, text: &str) -> usize {
    h.error_log_text().matches(text).count()
}
