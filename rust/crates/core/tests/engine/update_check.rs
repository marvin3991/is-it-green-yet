//! 引擎裡的檢查新版本（MonitorEngineUpdateCheckTests.cs）：什麼時候送、結果怎麼處理、對其他狀態完全沒有影響。
//! 測試名稱沿用 C# 版的中文方法名。
//!
//! C# 測試只改設定物件、不送指令的地方，這裡一律用 `save_settings`：開關由 `post` 當場更新，不等指令處理，效果相同。
#![allow(non_snake_case)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iigy_core::auth::AuthStatus;
use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::engine::{BannerKind, EngineCommand};
use iigy_core::github::HttpCacheEntry;
use iigy_core::http::{Method, TransportError};
use iigy_core::models::{AuthMode, ConnectionIssue, RefreshMode};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::uri::Uri;
use iigy_core::{CoreError, hooks, tuning};
use iigy_test_support::engine_harness::{LIST_A_PATH, PROBE_A_PATH, RELEASE_PATH, other_fake_token, start};
use iigy_test_support::fake_github::API_BASE;
use iigy_test_support::{EngineHarness, FAKE_TOKEN, FakeGitHub, RecordedRequest, Reply};
use parking_lot::Mutex;
use serde_json::json;

const RELEASE_PAGE: &str = "https://github.com/marvin3991/is-it-green-yet/releases/tag/v0.3.0";
const RELEASE_ETAG: &str = "W/\"release-etag\"";

/// error.log 每一筆的開頭是 `[時間] 標題`。
const LOG_ENTRY_TITLE: &str = "] 檢查新版本";

const CURRENT_VERSION: &str = "0.2.0";
const OLD_TAG: &str = "v0.2.0";
const NEW_TAG: &str = "v0.3.0";
const NEW_VERSION: &str = "0.3.0";
const NOTICE_TITLE: &str = "有新版本：0.3.0";

const NEWER_TAG: &str = "v0.4.0";
const NEWER_VERSION: &str = "0.4.0";
const NEWER_PAGE: &str = "https://github.com/marvin3991/is-it-green-yet/releases/tag/v0.4.0";
const NEWER_NOTICE_TITLE: &str = "有新版本：0.4.0";

const INJECTED_MESSAGE: &str = "模擬的例外";

/// E1、E10 之後就輪到檢查；只是防止測試寫錯時無限迴圈。
const MAX_STEPS_UNTIL_CHECK: usize = 10;

/// 清單失敗後的重試時間由引擎決定；只是防止測試寫錯時無限迴圈。
const MAX_MINUTES_UNTIL_LIST_RETRIED: usize = 30;

// 刻意寫字面值，不用 tuning：這兩個數字是需求。
const THREE_DAYS: TimeSpan = TimeSpan::from_days(3);
const ONE_HOUR: TimeSpan = TimeSpan::from_hours(1);
const ONE_SECOND: TimeSpan = TimeSpan::from_secs(1);

const SIX_HOURS: TimeSpan = TimeSpan::from_hours(6);
const WINDOW: TimeSpan = tuning::NOTIFICATION_MERGE_WINDOW;

/// 比每小時的判斷長：暫停期間一定會有一次判斷。
const LONG_PAUSE: TimeSpan = TimeSpan::from_mins(90);

fn sleep_gap() -> TimeSpan {
    tuning::SLEEP_GAP_THRESHOLD + ONE_SECOND
}

fn minutes(count: i64) -> TimeSpan {
    TimeSpan::from_mins(count)
}

fn days(count: i64) -> TimeSpan {
    TimeSpan::from_days(count)
}

// ── 選項關閉 ──────────────────────────────────────────────────────

#[tokio::test]
async fn 選項關閉時啟動喚醒解鎖與過3天都不送請求() {
    let h = create(|h| h.change_settings(|settings| settings.check_for_updates = false));

    h.drain().await;
    suspend_and_resume(&h).await;
    lock_and_unlock(&h).await;
    tick_across_sleep_gap(&h).await;
    h.advance_in_steps(THREE_DAYS + ONE_HOUR, SIX_HOURS).await;

    assert_eq!(checks(&h), 0);
    assert_eq!(h.settings().last_update_check_utc, None);
}

#[tokio::test]
async fn 檢查進行中關閉選項_結果丟棄() {
    let h = Arc::new(create(|_| {}));
    respond_after_turning_off(&h, usize::MAX, |_| Ok(release()));

    h.drain().await;
    h.advance(WINDOW).await;

    assert_eq!(checks(&h), 1);
    assert!(h.toasts().is_empty());
    assert_eq!(h.settings().last_update_check_utc, None);
    assert_eq!(h.settings().last_notified_version, None);
    assert_eq!(cached_release(&h), None);
}

#[tokio::test]
async fn 檢查進行中關閉選項_失敗也不算嘗試() {
    let h = Arc::new(create(|_| {}));
    respond_after_turning_off(&h, usize::MAX, |github| Failure::Status500.respond(github));

    h.drain().await;
    assert_eq!(checks(&h), 1);
    assert_eq!(log_entries(&h), 0);

    h.github.remove_overrides(RELEASE_PATH);
    h.save_settings(|settings| settings.check_for_updates = true);
    suspend_and_resume(&h).await;

    // 沒有留下失敗時間，不必等 1 小時。
    assert_eq!(checks(&h), 2);
}

#[tokio::test]
async fn 檢查進行中關閉選項_例外也不算嘗試() {
    let h = Arc::new(create(|_| {}));
    respond_after_turning_off(&h, 1, |_| panic!("{INJECTED_MESSAGE}"));

    h.drain().await;
    assert_eq!(checks(&h), 1);

    h.save_settings(|settings| settings.check_for_updates = true);
    suspend_and_resume(&h).await;

    // 沒有留下失敗時間，不必等 1 小時。
    assert_eq!(checks(&h), 2);
}

#[tokio::test]
async fn 通知排隊中關閉選項_不顯示也不記已通知() {
    let h = create(serve_new_release);

    h.drain().await;
    assert_eq!(checks(&h), 1);

    h.save_settings(|settings| settings.check_for_updates = false);
    h.advance(WINDOW).await;

    assert!(h.toasts().is_empty());
    assert_eq!(h.settings().last_notified_version, None);
    assert_eq!(cached_release(&h), None);

    // 那次檢查在關閉之前就完成了。
    assert_eq!(h.settings().last_update_check_utc, Some(start()));
}

#[tokio::test]
async fn 輪詢請求進行中關閉選項_排隊中的提示不送出也不記已通知() {
    let h = Arc::new(create(serve_new_release));

    // E1、E10、檢查都送完，提示在合併視窗裡。下一步是輪詢，它已經過了指令處理。
    h.step().await;
    h.step().await;
    h.step().await;
    assert_eq!(checks(&h), 1);
    let harness = Arc::downgrade(&h);
    h.github.on_request(move |request| {
        if request.url.path_and_query() == LIST_A_PATH {
            let h = harness.upgrade().expect("the test is still running");
            h.github.clear_on_request();
            h.clock.set_utc_now(h.clock.utc_now() + WINDOW);
            h.clock.advance_monotonic(WINDOW);
            h.save_settings(|settings| settings.check_for_updates = false);
        }
    });

    h.step().await;

    assert!(!h.settings().check_for_updates);
    assert!(h.toasts().is_empty());
    assert_eq!(h.settings().last_notified_version, None);
    assert_eq!(cached_release(&h), None);

    h.drain().await;
    assert!(h.toasts().is_empty());
}

#[tokio::test]
async fn 已判斷到期還沒送時關閉選項_不送() {
    let h = create(|_| {});

    // 第一步驗證，第二步判斷到期但先送 E10。
    h.step().await;
    h.step().await;
    h.save_settings(|settings| settings.check_for_updates = false);
    h.drain().await;

    assert_eq!(checks(&h), 0);
}

#[tokio::test]
async fn 已判斷到期還沒送時關閉又打開_要等下一次每小時判斷() {
    let h = create(|_| {});

    // 第一步驗證，第二步判斷到期但先送 E10。
    h.step().await;
    h.step().await;
    h.save_settings(|settings| settings.check_for_updates = false);
    h.step().await;

    h.save_settings(|settings| settings.check_for_updates = true);
    h.drain().await;
    assert_eq!(checks(&h), 0);

    h.advance(ONE_HOUR).await;
    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 關閉時已到期的判斷也不送() {
    let h = create(|h| last_checked(h, TimeSpan::ZERO));
    h.drain().await;

    // 到期了，但同一步裡判斷之前就關掉：指令先處理，判斷看到的已經是關閉。
    jump_wall_clock(&h, THREE_DAYS);
    h.save_settings(|settings| settings.check_for_updates = false);
    suspend_and_resume(&h).await;

    assert_eq!(checks(&h), 0);
}

#[tokio::test]
async fn 重新開啟選項後由每小時判斷接手() {
    let h = create(|h| h.change_settings(|settings| settings.check_for_updates = false));
    h.drain().await;

    h.save_settings(|settings| settings.check_for_updates = true);
    h.drain().await;
    assert_eq!(checks(&h), 0);

    h.advance(ONE_HOUR).await;

    assert_eq!(checks(&h), 1);
}

// ── 時機 ──────────────────────────────────────────────────────────

#[tokio::test]
async fn 沒有token時不送_登入後才送() {
    let h = create_without_token(|h| {
        h.tokens.returns_none().returns(FAKE_TOKEN);
    });

    h.drain().await;
    assert!(h.github.requests().is_empty());

    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn E1驗證成功後才送() {
    let h = create(|_| {});

    h.drain().await;

    assert_eq!(h.github.api_requests()[..3], ["/user", "/rate_limit", RELEASE_PATH]);
}

#[tokio::test]
async fn 驗證中不送也不算嘗試() {
    let h = create(|h| h.github.override_error("/user", 500, "boom"));

    h.advance_in_steps(ONE_HOUR * 2.0, minutes(10)).await;
    assert!(h.github.count("/user") > 1);
    assert_eq!(checks(&h), 0);
    assert_eq!(log_entries(&h), 0);

    h.github.remove_overrides("/user");
    h.advance_in_steps(ONE_HOUR, minutes(5)).await;

    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 未到期時啟動不送() {
    let h = create(|h| last_checked(h, days(2)));

    h.drain().await;

    assert_eq!(checks(&h), 0);
    assert_eq!(h.settings().last_update_check_utc, Some(start() - days(2)));
}

#[tokio::test]
async fn 滿3天的啟動會送() {
    let h = create(|h| last_checked(h, THREE_DAYS));

    h.drain().await;

    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 每小時判斷不連網_滿3天才再送() {
    let h = create(|h| last_checked(h, TimeSpan::ZERO));
    h.drain().await;

    h.advance_in_steps(THREE_DAYS - ONE_HOUR, ONE_HOUR).await;
    assert_eq!(checks(&h), 0);

    h.advance(ONE_HOUR).await;
    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 喚醒時判斷一次() {
    let h = create(|h| last_checked(h, TimeSpan::ZERO));
    h.drain().await;

    // 只推進牆鐘：每小時的判斷還沒到，只有喚醒會判斷。
    h.post_and_drain(EngineCommand::Suspend).await;
    jump_wall_clock(&h, THREE_DAYS);
    assert_eq!(checks(&h), 0);

    h.post_and_drain(EngineCommand::Resume).await;

    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 睡眠中不送_每小時判斷到期也一樣() {
    let h = create(|h| last_checked(h, TimeSpan::ZERO));
    h.drain().await;
    h.engine().post(EngineCommand::Suspend);
    h.step().await;

    let before = h.github.requests().len();
    h.advance_in_steps(THREE_DAYS + ONE_HOUR * 2.0, ONE_HOUR).await;
    assert_eq!(h.github.requests().len(), before);
    assert_eq!(log_entries(&h), 0);

    h.post_and_drain(EngineCommand::Resume).await;

    // 睡眠中的跳過不算嘗試：喚醒就送，不必等 1 小時。
    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 判斷之後才進入睡眠_不會在睡眠中送出() {
    let h = create(|h| last_checked(h, THREE_DAYS));

    // 第一步驗證、第二步 E10、都還沒輪到檢查時就進入睡眠。
    h.step().await;
    h.step().await;
    h.post_and_drain(EngineCommand::Suspend).await;

    assert_eq!(checks(&h), 0);
}

#[tokio::test]
async fn 無人值守喚醒靠Tick間隔判斷() {
    let h = create(|h| last_checked(h, TimeSpan::ZERO));
    h.drain().await;

    jump_wall_clock(&h, THREE_DAYS);
    assert_eq!(h.drain().await, 0);
    assert_eq!(checks(&h), 0);

    tick_across_sleep_gap(&h).await;

    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 解鎖時判斷一次() {
    let h = create(|h| last_checked(h, TimeSpan::ZERO));
    h.drain().await;

    h.post_and_drain(EngineCommand::SetLocked(true)).await;
    jump_wall_clock(&h, THREE_DAYS);
    assert_eq!(checks(&h), 0);

    h.post_and_drain(EngineCommand::SetLocked(false)).await;

    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 牆鐘沒到期時單調時鐘前進也不送() {
    let h = create(|h| last_checked(h, TimeSpan::ZERO));
    h.drain().await;

    h.clock.advance_monotonic(days(4));
    h.drain().await;

    assert_eq!(checks(&h), 0);
}

#[tokio::test]
async fn 時鐘調回時上次檢查在未來就送() {
    let h = create(|h| last_checked(h, -days(1)));

    h.drain().await;
    assert_eq!(checks(&h), 1);
    assert_eq!(h.settings().last_update_check_utc, Some(start()));

    // 執行中也一樣：剛完成一次之後時鐘被調回。
    h.clock.set_utc_now(start() - days(1));
    suspend_and_resume(&h).await;

    assert_eq!(checks(&h), 2);
}

#[tokio::test]
async fn 節流視窗滿時到期的檢查等放行才送() {
    let h = create(|h| last_checked(h, TimeSpan::ZERO));
    h.drain().await;
    h.fill_request_window().await;

    jump_wall_clock(&h, THREE_DAYS);
    h.post_and_drain(EngineCommand::Resume).await;

    assert_eq!(checks(&h), 0);
    assert_eq!(h.github.api_requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);

    // 節流視窗暫滿不算跳過：不等下一次每小時判斷，放行就送。
    h.advance(tuning::REQUEST_WINDOW).await;
    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 跟隨301轉址的檢查也計入每分鐘上限() {
    let h = create(|h| {
        let location = format!("{API_BASE}/repos/marvin3991/renamed/releases/latest");
        h.github.override_path(RELEASE_PATH, move |_, _| Ok(Reply::status(301).header("Location", &location)));
    });
    h.drain().await;

    // GitHubClient 照 Location 再送一次，實際是兩個請求。
    h.fill_request_window().await;

    assert!(h.github.responses().iter().any(|(_, status)| *status == 301));
    assert_eq!(h.github.api_requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);
}

#[tokio::test]
async fn 請求進行中程式結束_不算嘗試也不寫log() {
    let stop = CancellationToken::new();
    let h = create(|h| {
        // 送出之後才取消，而且一直沒有回應：和真實的傳輸層一樣，取消就是丟掉還在等的請求。
        let stop = stop.clone();
        h.github.on_request_async(move |request| {
            if request.url.path_and_query() != RELEASE_PATH {
                return Box::pin(std::future::ready(()));
            }
            stop.cancel();
            Box::pin(std::future::pending())
        });
    });

    let cancel = Cancel::from(stop);
    let mut result = Ok(0);
    for _ in 0..MAX_STEPS_UNTIL_CHECK {
        result = h.engine().run_once(&cancel).await;
        if result.is_err() {
            break;
        }
    }

    assert!(matches!(result, Err(CoreError::Cancelled)), "{result:?}");
    assert_eq!(checks(&h), 1);
    assert_eq!(log_entries(&h), 0);
    assert_eq!(h.settings().last_update_check_utc, None);
}

// ── 失敗 ──────────────────────────────────────────────────────────

#[tokio::test]
async fn 失敗後1小時內不重試_滿1小時重試() {
    for failure in Failure::ALL {
        let h = create(|h| fail_checks(h, failure));

        h.drain().await;
        assert_eq!(checks(&h), 1, "{failure:?}");

        h.advance_in_steps(ONE_HOUR - ONE_SECOND, minutes(10)).await;
        suspend_and_resume(&h).await;
        assert_eq!(checks(&h), 1, "{failure:?}");

        h.advance(ONE_SECOND).await;
        assert_eq!(checks(&h), 2, "{failure:?}");
    }
}

#[tokio::test]
async fn 失敗不更新上次檢查時間() {
    for failure in Failure::ALL {
        let h = create(|h| {
            last_checked(h, THREE_DAYS);
            fail_checks(h, failure);
        });

        h.drain().await;

        assert_eq!(checks(&h), 1, "{failure:?}");
        assert_eq!(h.settings().last_update_check_utc, Some(start() - THREE_DAYS), "{failure:?}");
    }
}

#[tokio::test]
async fn 解鎖與喚醒不會提早重試() {
    let h = create(|h| fail_checks(h, Failure::Status500));
    h.drain().await;

    h.advance(minutes(10)).await;
    lock_and_unlock(&h).await;
    suspend_and_resume(&h).await;
    tick_across_sleep_gap(&h).await;
    assert_eq!(checks(&h), 1);

    // 解鎖與喚醒不推遲每小時的判斷：從失敗起算滿 1 小時就重試。
    h.advance(ONE_HOUR - minutes(10) - sleep_gap()).await;
    assert_eq!(checks(&h), 2);
}

#[tokio::test]
async fn 解鎖觸發的失敗_下一次判斷正好在滿1小時() {
    let thirty_minutes = minutes(30);
    let h = create(|h| {
        last_checked(h, THREE_DAYS - thirty_minutes);
        fail_checks(h, Failure::Status500);
    });
    h.drain().await;
    assert_eq!(checks(&h), 0);

    h.advance(thirty_minutes).await;
    lock_and_unlock(&h).await;
    assert_eq!(checks(&h), 1);

    // 每小時的節奏從失敗起重算。沒有重算的話，失敗後 30 分鐘會有一次判斷（還不到下限），下一次要再等 1 小時。
    h.advance_in_steps(ONE_HOUR, thirty_minutes).await;
    assert_eq!(checks(&h), 2);
}

#[tokio::test]
async fn 時鐘調回也不會提早重試() {
    let h = create(|h| fail_checks(h, Failure::Status500));
    h.drain().await;

    // 失敗時間變成在未來：夾到現在，從現在起再等 1 小時。
    h.clock.set_utc_now(start() - TimeSpan::from_hours(5));
    suspend_and_resume(&h).await;
    assert_eq!(checks(&h), 1);

    h.advance(ONE_HOUR - ONE_SECOND).await;
    suspend_and_resume(&h).await;
    assert_eq!(checks(&h), 1);

    h.advance(ONE_SECOND).await;
    assert_eq!(checks(&h), 2);
}

#[tokio::test]
async fn 離線時跳過_恢復後解鎖也要等滿1小時() {
    let h = create(|h| last_checked(h, days(2)));
    h.drain().await;

    h.github.set_network_down(true);
    let until_offline = tuning::PROBE_INTERVAL * f64::from(tuning::OFFLINE_THRESHOLD + 1);
    h.advance_in_steps(until_offline, tuning::PROBE_INTERVAL).await;
    assert!(h.last().offline);

    // 到期了，但引擎知道自己離線：不送，算一次嘗試。
    jump_wall_clock(&h, days(1));
    h.post_and_drain(EngineCommand::Resume).await;
    assert_eq!(checks(&h), 0);

    h.github.set_network_down(false);
    h.post_and_drain(EngineCommand::NetworkAvailable).await;
    assert!(!h.last().offline);

    lock_and_unlock(&h).await;
    assert_eq!(checks(&h), 0);

    h.advance(ONE_HOUR).await;
    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 全域暫停時跳過_1小時後才再判斷() {
    let pause = TimeSpan::from_secs(600);
    let h = create(|h| last_checked(h, days(2)));
    h.drain().await;

    h.github.override_times(PROBE_A_PATH, 1, move |github, _| Ok(primary_limit(github, pause)));
    h.advance(tuning::PROBE_INTERVAL).await;
    assert!(is_rate_limited(&h));

    // 到期了，但全域暫停中：不送，算一次嘗試。
    jump_wall_clock(&h, days(1));
    h.post_and_drain(EngineCommand::Resume).await;
    assert_eq!(checks(&h), 0);

    let waited = pause + tuning::RATE_LIMIT_RESET_MARGIN + tuning::PROBE_INTERVAL;
    h.advance_in_steps(waited, tuning::PROBE_INTERVAL).await;
    assert!(!is_rate_limited(&h));

    lock_and_unlock(&h).await;
    assert_eq!(checks(&h), 0);

    h.advance(ONE_HOUR - waited).await;
    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 未登入跳過不算嘗試_重新登入立刻判斷() {
    let h = create_without_token(|h| {
        // PAT 模式沒有定期重新檢查，token 只在按「重新檢查」時才取。
        h.change_settings(|settings| settings.auth_mode = AuthMode::Pat);
        h.tokens.returns_none().returns(FAKE_TOKEN);
    });

    h.advance_in_steps(ONE_HOUR * 2.0, minutes(30)).await;
    assert!(h.github.requests().is_empty());
    assert_eq!(log_entries(&h), 0);

    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 暫停中換token_驗證中的跳過不算嘗試() {
    let h = create(|h| {
        h.change_settings(|settings| settings.auth_mode = AuthMode::Pat);
        last_checked(h, days(2));
    });
    h.drain().await;
    enter_global_pause(&h).await;

    // 狀態仍是 Ok，但 E1 要等暫停結束才送。
    h.tokens.returns(&other_fake_token());
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    assert_eq!(h.last().auth, AuthStatus::Ok);

    pass_hourly_evaluation_during_pause(&h).await;

    // 驗證成功就送，不必從那次跳過起再等 1 小時。
    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 暫停中被登出_未登入的跳過不算嘗試() {
    let h = create(|h| {
        h.change_settings(|settings| settings.auth_mode = AuthMode::Pat);
        last_checked(h, days(2));
    });
    h.drain().await;
    enter_global_pause(&h).await;

    h.tokens.returns_none();
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    assert_ne!(h.last().auth, AuthStatus::Ok);

    pass_hourly_evaluation_during_pause(&h).await;
    assert_eq!(checks(&h), 0);

    h.tokens.returns(FAKE_TOKEN);
    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 暫停中進入睡眠_睡眠中的跳過不算嘗試() {
    let h = create(|h| last_checked(h, days(2)));
    h.drain().await;
    enter_global_pause(&h).await;

    h.engine().post(EngineCommand::Suspend);
    h.step().await;
    pass_hourly_evaluation_during_pause(&h).await;
    assert_eq!(checks(&h), 0);

    h.post_and_drain(EngineCommand::Resume).await;

    assert!(!is_rate_limited(&h));
    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 處理結果丟例外後解鎖也要等滿1小時() {
    let h = create(|h| {
        serve_new_release(h);
        panic_once_from(h, "ApplyUpdateCheckResult");
    });
    h.drain().await;

    lock_and_unlock(&h).await;

    assert_eq!(checks(&h), 1);

    // 確認例外真的丟了：沒丟的話檢查算完成，上面的次數也是 1。
    assert!(h.error_log_text().contains(INJECTED_MESSAGE));
    assert_eq!(h.settings().last_update_check_utc, None);
}

#[tokio::test]
async fn 完成時清掉失敗時間_之後時鐘調回照樣到期() {
    let h = create(|h| fail_next_check(h, Failure::Status500));
    h.drain().await;

    // 第二次沒有覆寫，FakeGitHub 回 404，算完成。
    h.advance(ONE_HOUR).await;
    assert_eq!(h.settings().last_update_check_utc, Some(start() + ONE_HOUR));

    // 調回到失敗之前：上次檢查在未來就到期；舊的失敗時間還留著的話，它也在未來，會先走冷卻。
    h.clock.set_utc_now(start() - minutes(1));
    suspend_and_resume(&h).await;

    assert_eq!(checks(&h), 3);
}

#[tokio::test]
async fn 失敗時間只在記憶體_重開後不必等1小時() {
    let h = create(|h| fail_checks(h, Failure::Status500));
    h.drain().await;
    assert_eq!(checks(&h), 1);

    h.restart().await;
    h.drain().await;

    assert_eq!(checks(&h), 2);
}

// ── 只通知一次 ────────────────────────────────────────────────────

#[tokio::test]
async fn 新版只通知一次_點擊網址是html_url() {
    let h = create(serve_new_release);

    h.drain().await;
    h.advance(WINDOW).await;

    let toasts = h.toasts();
    assert_eq!(toasts.len(), 1);
    let page = Uri::parse(RELEASE_PAGE);
    assert!(page.is_some());
    assert_eq!(toasts[0].title, NOTICE_TITLE);
    assert_eq!(toasts[0].open_url, page);
    assert_eq!(toasts[0].lines.iter().map(|line| line.url.clone()).collect::<Vec<_>>(), [page]);
    assert_eq!(h.settings().last_notified_version.as_deref(), Some(NEW_VERSION));

    h.advance_in_steps(THREE_DAYS, SIX_HOURS).await;
    assert_eq!(checks(&h), 2);
    h.advance(WINDOW).await;

    assert_eq!(h.toasts().len(), 1);
}

#[tokio::test]
async fn 同一版本重啟後不再通知() {
    let h = create(serve_new_release);
    h.drain().await;
    h.advance(WINDOW).await;
    assert_eq!(h.toasts().len(), 1);

    h.restart().await;
    h.drain().await;
    h.advance(THREE_DAYS).await;
    assert_eq!(checks(&h), 2);
    h.advance(WINDOW).await;

    assert_eq!(h.toasts().len(), 1);
}

#[tokio::test]
async fn 已通知過但有更新的版本照樣通知() {
    let h = create(|h| {
        already_notified(h, NEW_VERSION);
        serve_release(h, NEWER_TAG, Some(NEWER_PAGE));
    });

    h.drain().await;
    h.advance(WINDOW).await;

    assert_eq!(toast_titles(&h), [NEWER_NOTICE_TITLE]);
    assert_eq!(h.settings().last_notified_version.as_deref(), Some(NEWER_VERSION));
}

#[tokio::test]
async fn 最新release回退時已通知過的版本不再通知() {
    let h = create(serve_new_release);
    h.drain().await;
    h.advance(WINDOW).await;

    serve_release(&h, NEWER_TAG, Some(NEWER_PAGE));
    h.advance(THREE_DAYS).await;
    h.advance(WINDOW).await;
    assert_eq!(toast_titles(&h), [NOTICE_TITLE, NEWER_NOTICE_TITLE]);

    // v0.4.0 被刪掉，/releases/latest 回到通知過的 v0.3.0。
    serve_new_release(&h);
    h.advance(THREE_DAYS).await;
    h.advance(WINDOW).await;

    assert_eq!(checks(&h), 3);
    assert_eq!(h.toasts().len(), 2);
    assert_eq!(h.settings().last_notified_version.as_deref(), Some(NEWER_VERSION));
}

#[tokio::test]
async fn 提示交出後App來不及存已通知版本_重開到期後照樣通知() {
    // App 結束的瞬間：提示與存檔都排進 UI 執行緒就被丟棄，引擎看不出來。這時 ETag 如果存了，下次回 304，這個版本就再也不會通知。
    let h = create(serve_release_honoring_etag);
    h.drain().await;
    h.advance(WINDOW).await;
    assert_eq!(h.toasts().len(), 1);

    h.change_settings(|settings| settings.last_notified_version = None);
    h.restart().await;
    h.drain().await;
    h.advance(THREE_DAYS).await;
    h.advance(WINDOW).await;

    assert_eq!(checks(&h), 2);
    assert_eq!(h.toasts().len(), 2);
    assert_eq!(h.settings().last_notified_version.as_deref(), Some(NEW_VERSION));
}

#[tokio::test]
async fn 相同或較舊版本不通知() {
    for tag in ["v0.2.0", "v0.1.9", "v0.2.0-rc.1"] {
        let h = create(|h| serve_release(h, tag, Some(RELEASE_PAGE)));

        h.drain().await;
        h.advance(WINDOW).await;

        assert!(h.toasts().is_empty(), "{tag}");
        assert_eq!(h.settings().last_update_check_utc, Some(start()), "{tag}");
        assert_eq!(h.settings().last_notified_version, None, "{tag}");
    }
}

#[tokio::test]
async fn _200當下就更新上次檢查時間() {
    let h = create(serve_new_release);

    h.drain().await;

    assert!(h.toasts().is_empty());
    assert_eq!(h.settings().last_update_check_utc, Some(start()));
}

#[tokio::test]
async fn 通知送出之後才記已通知_ETag等下一次200才存() {
    let h = create(serve_new_release);

    h.drain().await;
    assert!(h.toasts().is_empty());
    assert_eq!(h.settings().last_notified_version, None);
    assert_eq!(cached_release(&h), None);

    h.advance(WINDOW).await;

    assert_eq!(h.toasts().len(), 1);
    assert_eq!(h.settings().last_notified_version.as_deref(), Some(NEW_VERSION));
    assert_eq!(cached_release(&h), None);

    // 下一次回 200 時已經通知過，這時才存；再下一次就帶著它送。
    h.advance(THREE_DAYS).await;
    assert_eq!(release_etag(&h).as_deref(), Some(RELEASE_ETAG));
    assert_eq!(h.toasts().len(), 1);

    h.advance(THREE_DAYS).await;
    assert_eq!(last_sent_etag(&h).as_deref(), Some(RELEASE_ETAG));
}

/// C# 版沒有對應的測試（故意對調時沒有測試失敗）：先交出提示再交已通知的版本，App 在兩者之間結束時寧可下次再通知一次。
#[tokio::test]
async fn 先交出提示再交已通知的版本() {
    let h = create(serve_new_release);
    h.drain().await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let toasts = Arc::clone(&events);
    h.engine().on_toast(move |toast| toasts.lock().push(toast.title.clone()));
    let records = Arc::clone(&events);
    h.engine().on_update_check_recorded(move |record| {
        records.lock().push(record.last_notified_version.clone().unwrap_or_default());
    });

    h.advance(WINDOW).await;

    assert_eq!(*events.lock(), [NOTICE_TITLE, NEW_VERSION]);
}

#[tokio::test]
async fn 鎖定時收到200_解鎖才通知() {
    let h = create(serve_new_release);
    h.engine().post(EngineCommand::SetLocked(true));

    h.drain().await;
    h.advance(WINDOW).await;

    assert_eq!(checks(&h), 1);
    assert!(h.toasts().is_empty());
    assert_eq!(h.settings().last_update_check_utc, Some(start()));
    assert_eq!(h.settings().last_notified_version, None);

    h.post_and_drain(EngineCommand::SetLocked(false)).await;

    assert_eq!(toast_titles(&h), [NOTICE_TITLE]);
    assert_eq!(h.settings().last_notified_version.as_deref(), Some(NEW_VERSION));
}

#[tokio::test]
async fn 鎖定中程式結束_到期後再通知() {
    let h = create(serve_new_release);
    h.post_and_drain(EngineCommand::SetLocked(true)).await;
    assert_eq!(checks(&h), 1);

    h.restart().await;
    h.drain().await;
    h.advance(WINDOW).await;
    assert!(h.toasts().is_empty());
    assert_eq!(checks(&h), 1);

    h.advance(THREE_DAYS).await;
    h.advance(WINDOW).await;

    assert_eq!(checks(&h), 2);
    assert_eq!(last_sent_etag(&h), None);
    assert_eq!(toast_titles(&h), [NOTICE_TITLE]);
}

#[tokio::test]
async fn tag解析不了算完成_寫errorlog() {
    let h = create(|h| serve_release(h, "latest", Some(RELEASE_PAGE)));

    h.drain().await;
    h.advance(WINDOW).await;

    assert_eq!(h.settings().last_update_check_utc, Some(start()));
    assert!(h.toasts().is_empty());
    assert_eq!(log_entries(&h), 1);
    assert!(h.error_log_text().contains("latest"));
    assert_eq!(release_etag(&h).as_deref(), Some(RELEASE_ETAG));
}

#[tokio::test]
async fn 缺tag_name算完成_寫errorlog() {
    let h = create(|h| serve_body(h, json!({ "html_url": RELEASE_PAGE }).to_string()));

    h.drain().await;
    h.advance(WINDOW).await;

    assert_eq!(h.settings().last_update_check_utc, Some(start()));
    assert!(h.toasts().is_empty());
    assert_eq!(log_entries(&h), 1);
    assert_eq!(release_etag(&h).as_deref(), Some(RELEASE_ETAG));

    // 算完成：不會每小時重試。
    h.advance(ONE_HOUR).await;
    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn html_url不允許_寫errorlog不通知() {
    let urls = [
        Some("https://github.com.evil.example/x"),
        Some("http://github.com/marvin3991/is-it-green-yet/releases/tag/v0.3.0"),
        Some("not a url"),
        None,
    ];
    for url in urls {
        let h = create(|h| serve_release(h, NEW_TAG, url));

        h.drain().await;
        h.advance(WINDOW).await;

        assert_eq!(h.settings().last_update_check_utc, Some(start()), "{url:?}");
        assert!(h.toasts().is_empty(), "{url:?}");
        assert_eq!(h.settings().last_notified_version, None, "{url:?}");
        assert_eq!(log_entries(&h), 1, "{url:?}");
        assert_eq!(release_etag(&h).as_deref(), Some(RELEASE_ETAG), "{url:?}");
    }
}

#[tokio::test]
async fn 目前版本解析不了不送請求_只寫一次log() {
    let h = create(|h| h.set_app_version("0.2.0.0"));

    h.drain().await;
    h.advance_in_steps(THREE_DAYS, SIX_HOURS).await;
    suspend_and_resume(&h).await;

    assert_eq!(checks(&h), 0);
    assert_eq!(log_entries(&h), 1);
    assert_eq!(h.settings().last_update_check_utc, None);
}

#[tokio::test]
async fn 目前版本去掉build之後才比較() {
    let h = create(|h| {
        h.set_app_version("0.3.0+abc1234");
        serve_new_release(h);
    });

    h.drain().await;
    h.advance(WINDOW).await;

    assert!(h.toasts().is_empty());
    assert_eq!(h.settings().last_update_check_utc, Some(start()));
}

// ── ETag ──────────────────────────────────────────────────────────

#[tokio::test]
async fn 沒有上次檢查時間時不帶ETag() {
    let h = create(cache_release_etag);

    h.drain().await;

    assert_eq!(checks(&h), 1);
    assert_eq!(last_sent_etag(&h), None);
}

#[tokio::test]
async fn 有上次檢查時間時帶ETag() {
    let h = create(|h| {
        last_checked(h, THREE_DAYS);
        cache_release_etag(h);
    });

    h.drain().await;

    assert_eq!(checks(&h), 1);
    assert_eq!(last_sent_etag(&h).as_deref(), Some(RELEASE_ETAG));
}

#[tokio::test]
async fn _304更新上次檢查時間且不通知() {
    let h = create(|h| {
        last_checked(h, THREE_DAYS);
        cache_release_etag(h);
        h.github.override_path(RELEASE_PATH, |_, _| Ok(Reply::status(304)));
    });

    h.drain().await;
    h.advance(WINDOW).await;

    assert_eq!(checks(&h), 1);
    assert_eq!(h.settings().last_update_check_utc, Some(start()));
    assert!(h.toasts().is_empty());
    assert_eq!(log_entries(&h), 0);
}

#[tokio::test]
async fn 沒有新版的200立刻存ETag() {
    let h = create(serve_old_release);

    h.drain().await;

    assert_eq!(release_etag(&h).as_deref(), Some(RELEASE_ETAG));

    // 下一次帶這個 ETag 送出。
    h.advance(THREE_DAYS).await;
    assert_eq!(last_sent_etag(&h).as_deref(), Some(RELEASE_ETAG));
}

#[tokio::test]
async fn 已通知過的200立刻存ETag() {
    let h = create(|h| {
        already_notified(h, NEW_VERSION);
        serve_new_release(h);
    });

    h.drain().await;

    assert_eq!(release_etag(&h).as_deref(), Some(RELEASE_ETAG));
    h.advance(WINDOW).await;
    assert!(h.toasts().is_empty());
}

#[tokio::test]
async fn 失敗與404不動ETag() {
    let h = create(|h| {
        last_checked(h, THREE_DAYS);
        cache_release_etag(h);
        fail_next_check(h, Failure::Status500);
    });

    h.drain().await;
    assert_eq!(release_etag(&h).as_deref(), Some(RELEASE_ETAG));

    // 第二次沒有覆寫，FakeGitHub 回 404。
    h.advance(ONE_HOUR).await;
    assert_eq!(checks(&h), 2);
    assert_eq!(release_etag(&h).as_deref(), Some(RELEASE_ETAG));
}

// ── 靜默 ──────────────────────────────────────────────────────────

#[tokio::test]
async fn _404算完成_不影響角標橫幅與提示() {
    let h = create(|_| {});

    h.drain().await;
    h.advance(WINDOW).await;

    assert_eq!(checks(&h), 1);
    assert!(h.github.responses().contains(&(RELEASE_PATH.to_owned(), 404)));
    assert_eq!(h.settings().last_update_check_utc, Some(start()));
    assert_no_issue(&h);
    assert!(!h.last().offline);
    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert!(h.toasts().is_empty());

    // 算完成：不會每小時重試。
    h.advance(ONE_HOUR).await;
    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 限流回應不觸發全域暫停() {
    for failure in [Failure::PrimaryLimit, Failure::Status429] {
        let h = create_quiet(|h| fail_checks(h, failure));

        h.drain().await;

        assert_eq!(checks(&h), 1, "{failure:?}");
        assert_no_issue(&h);
        assert_eq!(log_entries(&h), 0, "{failure:?}");

        // 節流器沒有被暫停：下一個請求照常送出。
        let before = h.github.api_requests().len();
        h.post_and_drain(EngineCommand::RefreshAll).await;
        assert!(h.github.api_requests().len() > before, "{failure:?}");
    }
}

#[tokio::test]
async fn 連續網路錯誤不進入離線() {
    let h = create_quiet(|h| fail_checks(h, Failure::Network));

    h.drain().await;
    for _ in 1..tuning::OFFLINE_THRESHOLD {
        h.advance(ONE_HOUR).await;
    }

    assert_eq!(checks(&h), tuning::OFFLINE_THRESHOLD as usize);
    assert!(!h.last().offline);
    assert_no_issue(&h);
    assert_eq!(log_entries(&h), 0);
}

#[tokio::test]
async fn 連續5xx不加角標() {
    let h = create_quiet(|h| fail_checks(h, Failure::Status500));

    h.drain().await;
    for _ in 1..tuning::SERVER_ERROR_BADGE_THRESHOLD {
        h.advance(ONE_HOUR).await;
    }

    assert_eq!(checks(&h), tuning::SERVER_ERROR_BADGE_THRESHOLD as usize);
    assert_no_issue(&h);
}

#[tokio::test]
async fn 檢查的成功回應不會把輪詢的連續5xx歸零() {
    // 請求順序：E10 500、檢查 200、清單 500、清單重試 500。
    let h = create_quiet(|h| {
        h.github.override_times("/rate_limit", 1, |github, _| Failure::Status500.respond(github));
        serve_old_release(h);
        h.github.override_times(LIST_A_PATH, 2, |github, _| Failure::Status500.respond(github));
    });
    h.drain().await;
    assert_eq!(checks(&h), 1);

    for _ in 0..MAX_MINUTES_UNTIL_LIST_RETRIED {
        if h.github.count(LIST_A_PATH) >= 2 {
            break;
        }
        h.engine().post(EngineCommand::RefreshAll);
        h.advance(minutes(1)).await;
    }

    let badges = h.snapshots().iter().any(|it| it.summary.issues.contains(ConnectionIssue::SERVER_ERRORS));
    assert!(badges);
}

#[tokio::test]
async fn 檢查的回應不會把輪詢的連續網路錯誤歸零() {
    // 請求順序：E10 失敗、檢查 200、清單失敗、探測失敗。
    let h = create(|h| {
        h.github.override_times("/rate_limit", 1, |github, _| Failure::Network.respond(github));
        serve_old_release(h);
        h.github.override_times(LIST_A_PATH, 1, |github, _| Failure::Network.respond(github));
        h.github.override_times(PROBE_A_PATH, 1, |github, _| Failure::Network.respond(github));
    });
    h.drain().await;

    h.advance(tuning::PROBE_INTERVAL).await;

    assert_eq!(checks(&h), 1);
    assert!(h.snapshots().iter().any(|snapshot| snapshot.offline));
}

#[tokio::test]
async fn 檢查的回應帶Deprecation_不跳橫幅也不寫errorlog() {
    let h = create_quiet(|h| {
        serve_old_release(h);
        h.github.add_header(RELEASE_PATH, "Deprecation", "true");
    });

    h.drain().await;

    assert_eq!(checks(&h), 1);
    assert_eq!(h.last().banner, None);
    assert_eq!(h.error_log_text(), "");
}

#[tokio::test]
async fn 檢查的回應帶X_GitHub_SSO_不寫errorlog() {
    let h = create_quiet(|h| {
        serve_old_release(h);
        let sso = "required; url=https://github.com/orgs/x/sso?authorization_request=y";
        h.github.add_header(RELEASE_PATH, "X-GitHub-SSO", sso);
    });

    h.drain().await;

    assert_eq!(checks(&h), 1);
    assert_eq!(h.error_log_text(), "");
}

#[tokio::test]
async fn _401不進入未登入() {
    let h = create_quiet(|h| fail_checks(h, Failure::Status401));

    h.drain().await;

    assert_eq!(checks(&h), 1);
    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert_no_issue(&h);

    // 也沒有重新取得 token、重送：FakeTokenProvider 只排了一個結果。
    assert_eq!(h.tokens.calls(), 1);
}

#[tokio::test]
async fn _400不進入版本錯誤() {
    let h = create_quiet(|h| fail_checks(h, Failure::Status400));

    h.drain().await;

    assert_eq!(checks(&h), 1);
    assert_no_issue(&h);

    // 版本錯誤會停止所有輪詢：下一個請求照常送出。
    let before = h.github.api_requests().len();
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(h.github.api_requests().len() > before);
}

#[tokio::test]
async fn 不更新額度與最後更新時間() {
    let h = create_quiet(|h| {
        last_checked(h, THREE_DAYS - ONE_HOUR);
        h.github.override_path(RELEASE_PATH, |github, _| {
            let body = json!({ "tag_name": OLD_TAG, "html_url": RELEASE_PAGE }).to_string();
            Ok(Reply::json(200, body)
                .header("x-ratelimit-limit", "5000")
                .header("x-ratelimit-remaining", "1")
                .header("x-ratelimit-used", "4999")
                .header("x-ratelimit-reset", &github.reset_epoch(ONE_HOUR).to_string())
                .header("x-ratelimit-resource", "core"))
        });
    });
    h.drain().await;
    assert_eq!(checks(&h), 0);
    let last_updated = h.last().last_updated_utc;
    let remaining = || h.last().rate_limit.as_ref().and_then(|limit| limit.remaining);
    let remaining_before = remaining();

    h.advance(ONE_HOUR).await;

    assert_eq!(checks(&h), 1);
    assert_eq!(h.last().last_updated_utc, last_updated);
    assert_eq!(remaining(), remaining_before);
}

#[tokio::test]
async fn 未登入與離線不送也不跳提示() {
    let signed_out = create_without_token(|h| {
        h.tokens.returns_none();
    });
    signed_out.drain().await;
    assert!(signed_out.github.requests().is_empty());
    assert!(signed_out.toasts().is_empty());

    let offline = create(|h| h.github.set_network_down(true));
    offline.advance_in_steps(minutes(5), tuning::PROBE_INTERVAL).await;
    assert_eq!(checks(&offline), 0);
    assert!(offline.toasts().is_empty());
}

#[tokio::test]
async fn 請求都寫進apilog_404與網路錯誤不寫errorlog() {
    let h = create(|_| {});

    h.drain().await;
    assert_eq!(api_log_lines(&h), 1);
    assert_eq!(log_entries(&h), 0);

    fail_checks(&h, Failure::Network);
    h.advance(THREE_DAYS).await;

    assert_eq!(checks(&h), 2);
    assert_eq!(api_log_lines(&h), 2);
    assert_eq!(log_entries(&h), 0);
}

#[tokio::test]
async fn 其他失敗寫errorlog_同一種連續失敗只寫一次() {
    for failure in [Failure::Status401, Failure::Status403, Failure::Status500, Failure::BrokenJson] {
        let h = create_quiet(|h| fail_checks(h, failure));

        h.drain().await;
        assert_eq!(log_entries(&h), 1, "{failure:?}");

        h.advance(ONE_HOUR).await;
        assert_eq!(checks(&h), 2, "{failure:?}");
        assert_eq!(log_entries(&h), 1, "{failure:?}");
    }
}

#[tokio::test]
async fn 不同種的失敗各寫一次errorlog() {
    let h = create_quiet(|h| fail_next_check(h, Failure::Status500));

    h.drain().await;
    assert_eq!(log_entries(&h), 1);

    fail_next_check(&h, Failure::Status401);
    h.advance(ONE_HOUR).await;

    assert_eq!(checks(&h), 2);
    assert_eq!(log_entries(&h), 2);
}

#[tokio::test]
async fn 完成之後同一種失敗再寫一次errorlog() {
    let h = create_quiet(|h| fail_next_check(h, Failure::Status500));

    h.drain().await;
    assert_eq!(log_entries(&h), 1);

    // 第二次沒有覆寫，FakeGitHub 回 404，算完成。
    h.advance(ONE_HOUR).await;
    assert_eq!(h.settings().last_update_check_utc, Some(start() + ONE_HOUR));

    fail_next_check(&h, Failure::Status500);
    h.advance(THREE_DAYS).await;

    assert_eq!(checks(&h), 3);
    assert_eq!(log_entries(&h), 2);
}

#[tokio::test]
async fn 送到正確路徑並帶token() {
    let h = create(|_| {});

    h.drain().await;

    let requests = release_requests(&h);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, Method::Get);
    let url = "https://api.github.com/repos/marvin3991/is-it-green-yet/releases/latest";
    assert_eq!(requests[0].url.to_string(), url);
    assert_eq!(requests[0].header("Authorization"), Some(format!("Bearer {FAKE_TOKEN}").as_str()));
}

#[tokio::test]
async fn 處理結果丟例外只寫errorlog不跳橫幅() {
    let h = create(|h| {
        serve_new_release(h);
        panic_once_from(h, "ApplyUpdateCheckResult");
    });

    h.drain().await;

    assert_eq!(checks(&h), 1);
    assert_no_issue(&h);
    assert!(h.toasts().is_empty());
    assert_eq!(h.settings().last_update_check_utc, None);
    assert_eq!(log_entries(&h), 1);
    assert!(h.error_log_text().contains(INJECTED_MESSAGE));

    // 其餘輪詢照常，1 小時後重試。
    assert_eq!(h.github.count(LIST_A_PATH), 1);
    h.advance(ONE_HOUR).await;
    assert_eq!(checks(&h), 2);
    assert_eq!(h.settings().last_update_check_utc, Some(start() + ONE_HOUR));
}

#[tokio::test]
async fn 檢查時讀到資料庫損毀_走改名重建() {
    // 自動更新暫停：沒有輪詢會再碰到損毀，只有檢查這條路看得到。
    let h = Arc::new(create_quiet(|_| {}));
    let harness = Arc::downgrade(&h);
    h.github.override_times(RELEASE_PATH, 1, move |_, _| {
        harness.upgrade().expect("the test is still running").corrupt_table("http_cache");
        Ok(release_reply(&release_body(OLD_TAG, Some(RELEASE_PAGE))))
    });

    h.drain().await;

    assert_eq!(h.engine().database_rebuild_count(), 1);
    assert_eq!(h.last().banner.as_ref().map(|banner| banner.kind), Some(BannerKind::DatabaseRecovered));
}

#[tokio::test]
async fn 檢查先撞到資料庫錯誤_輪詢第一次失敗照樣跳橫幅() {
    let h = create(|h| last_checked(h, THREE_DAYS));

    // E1、E10 之後 http_cache 不見；下一步的檢查要帶 ETag，先撞到。
    h.step().await;
    h.step().await;
    h.execute("DROP TABLE http_cache;");
    h.step().await;
    assert_eq!(h.last().banner, None);
    assert_eq!(log_entries(&h), 1);

    // 種類和訊息都相同的錯誤。檢查這條路只寫 log，不能佔掉橫幅的去重名額。
    h.step().await;

    assert_eq!(h.last().banner.as_ref().map(|banner| banner.kind), Some(BannerKind::UnexpectedError));
}

#[tokio::test]
async fn 判斷時丟例外只寫errorlog不跳橫幅() {
    let h = create(|h| panic_once_from(h, "EvaluateUpdateCheck"));

    h.drain().await;

    assert_eq!(checks(&h), 0);
    assert_eq!(h.last().banner, None);
    assert_eq!(log_entries(&h), 1);

    // 同一步接下來的輪詢沒有受影響。
    assert_eq!(h.github.count(LIST_A_PATH), 1);

    h.advance(ONE_HOUR).await;
    assert_eq!(checks(&h), 1);
}

#[tokio::test]
async fn 立刻存ETag丟例外仍算完成_不跳橫幅() {
    let h = create(|h| {
        serve_old_release(h);
        panic_once_from(h, "SaveUpdateEtag");
    });

    h.drain().await;

    assert_eq!(h.settings().last_update_check_utc, Some(start()));
    assert_eq!(h.last().banner, None);
    assert_eq!(log_entries(&h), 1);

    // 算完成：不會 1 小時後重試。
    h.advance(ONE_HOUR).await;
    assert_eq!(checks(&h), 1);
}

// ── 輔助 ──────────────────────────────────────────────────────────

/// 打開檢查新版本的環境；目前版本固定成 [`CURRENT_VERSION`]。
fn create(arrange: impl FnOnce(&EngineHarness)) -> EngineHarness {
    EngineHarness::create(|h| {
        turn_on(h);
        arrange(h);
    })
}

fn create_without_token(arrange: impl FnOnce(&EngineHarness)) -> EngineHarness {
    EngineHarness::create_without_token(|h| {
        turn_on(h);
        arrange(h);
    })
}

/// 自動更新暫停：沒有輪詢請求夾在檢查之間。
/// 輪詢的成功回應會把連續失敗的計數歸零，所以「檢查不影響其他狀態」要在這個環境才驗得出來。
fn create_quiet(arrange: impl FnOnce(&EngineHarness)) -> EngineHarness {
    create(|h| {
        h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused);
        arrange(h);
    })
}

fn turn_on(h: &EngineHarness) {
    h.change_settings(|settings| settings.check_for_updates = true);
    h.set_app_version(CURRENT_VERSION);
}

/// 上次檢查在啟動之前 `ago`（負的是在未來）。
fn last_checked(h: &EngineHarness, ago: TimeSpan) {
    h.change_settings(|settings| settings.last_update_check_utc = Some(start() - ago));
}

fn already_notified(h: &EngineHarness, version: &str) {
    h.change_settings(|settings| settings.last_notified_version = Some(version.to_owned()));
}

fn cache_release_etag(h: &EngineHarness) {
    let entry = HttpCacheEntry {
        url: format!("{API_BASE}{RELEASE_PATH}"),
        etag: Some(RELEASE_ETAG.to_owned()),
        next_url: None,
        item_ids: None,
    };
    h.cache.put_cache(&entry).unwrap();
}

fn serve_new_release(h: &EngineHarness) {
    serve_release(h, NEW_TAG, Some(RELEASE_PAGE));
}

/// 和目前版本相同：沒有新版。
fn serve_old_release(h: &EngineHarness) {
    serve_release(h, OLD_TAG, Some(RELEASE_PAGE));
}

fn serve_release(h: &EngineHarness, tag: &str, url: Option<&str>) {
    serve_body(h, release_body(tag, url));
}

fn serve_body(h: &EngineHarness, body: String) {
    h.github.remove_overrides(RELEASE_PATH);
    h.github.override_path(RELEASE_PATH, move |_, _| Ok(release_reply(&body)));
}

/// 同 GitHub：請求帶了相符的 ETag 就回 304，沒有內容可以比較。
fn serve_release_honoring_etag(h: &EngineHarness) {
    h.github.override_path(RELEASE_PATH, |_, request| {
        let unchanged = request.headers.get_all("If-None-Match").any(|etag| etag == RELEASE_ETAG);
        Ok(if unchanged { Reply::status(304) } else { release() })
    });
}

/// 檢查的請求送出之後、回應之前，在設定頁關掉選項；最多 `times` 次。
fn respond_after_turning_off(
    h: &Arc<EngineHarness>,
    times: usize,
    respond: impl Fn(&FakeGitHub) -> Result<Reply, TransportError> + Send + Sync + 'static,
) {
    let harness = Arc::downgrade(h);
    h.github.override_times(RELEASE_PATH, times, move |github, _| {
        let h = harness.upgrade().expect("the test is still running");
        h.save_settings(|settings| settings.check_for_updates = false);
        respond(github)
    });
}

/// 新版本的 release。
fn release() -> Reply {
    release_reply(&release_body(NEW_TAG, Some(RELEASE_PAGE)))
}

fn release_reply(body: &str) -> Reply {
    Reply::json(200, body).header("ETag", RELEASE_ETAG)
}

fn release_body(tag: &str, url: Option<&str>) -> String {
    json!({ "tag_name": tag, "html_url": url }).to_string()
}

/// 檢查的請求可能遇到的失敗。
#[derive(Clone, Copy, Debug)]
enum Failure {
    Network,
    Status429,
    /// 403 的主額度限流。
    PrimaryLimit,
    Status401,
    Status403,
    Status500,
    BrokenJson,
    Status400,
}

impl Failure {
    const ALL: [Self; 8] = [
        Self::Network,
        Self::Status429,
        Self::PrimaryLimit,
        Self::Status401,
        Self::Status403,
        Self::Status500,
        Self::BrokenJson,
        Self::Status400,
    ];

    fn respond(self, github: &FakeGitHub) -> Result<Reply, TransportError> {
        Ok(match self {
            Self::Network => return Err(TransportError::new("模擬的連線失敗")),
            Self::Status429 => github.error(429, "Too many requests", &[("retry-after", "60")]),
            Self::PrimaryLimit => primary_limit(github, TimeSpan::from_secs(600)),
            Self::Status401 => github.error(401, "Bad credentials", &[]),
            Self::Status403 => github.error(403, "Resource not accessible by personal access token", &[]),
            Self::Status500 => github.error(500, "boom", &[]),
            Self::BrokenJson => Reply::json(200, "{not json"),
            Self::Status400 => github.error(400, "Bad request", &[]),
        })
    }
}

fn fail_checks(h: &EngineHarness, failure: Failure) {
    h.github.override_path(RELEASE_PATH, move |github, _| failure.respond(github));
}

/// 只有下一次檢查失敗。
fn fail_next_check(h: &EngineHarness, failure: Failure) {
    h.github.override_times(RELEASE_PATH, 1, move |github, _| failure.respond(github));
}

fn primary_limit(github: &FakeGitHub, reset_in: TimeSpan) -> Reply {
    let reset = github.reset_epoch(reset_in).to_string();
    let headers = [("x-ratelimit-remaining", "0"), ("x-ratelimit-used", "5000"), ("x-ratelimit-reset", reset.as_str())];
    github.error(403, "API rate limit exceeded for user ID 1001.", &headers)
}

/// 引擎執行到 `method`（`hook_scope!` 標的名稱）裡第一次讀牆鐘時 panic 一次。
fn panic_once_from(h: &EngineHarness, method: &'static str) {
    let armed = AtomicBool::new(true);
    h.clock.before_utc_now(move || {
        if hooks::called_from(method) && armed.swap(false, Ordering::Relaxed) {
            panic!("{INJECTED_MESSAGE}");
        }
    });
}

fn jump_wall_clock(h: &EngineHarness, delta: TimeSpan) {
    h.clock.set_utc_now(h.clock.utc_now() + delta);
}

async fn enter_global_pause(h: &EngineHarness) {
    h.github.override_times(PROBE_A_PATH, 1, |github, _| Ok(primary_limit(github, LONG_PAUSE)));
    h.advance(tuning::PROBE_INTERVAL).await;
    assert!(is_rate_limited(h));
}

/// 檢查已經到期（2 天前加這裡的 1 天）；暫停中先經過一次每小時判斷，再等到暫停結束。
async fn pass_hourly_evaluation_during_pause(h: &EngineHarness) {
    jump_wall_clock(h, days(1));
    h.advance(ONE_HOUR).await;
    h.advance(LONG_PAUSE - ONE_HOUR + tuning::RATE_LIMIT_RESET_MARGIN + tuning::PROBE_INTERVAL).await;
}

async fn suspend_and_resume(h: &EngineHarness) {
    h.post_and_drain(EngineCommand::Suspend).await;
    h.post_and_drain(EngineCommand::Resume).await;
}

async fn lock_and_unlock(h: &EngineHarness) {
    h.post_and_drain(EngineCommand::SetLocked(true)).await;
    h.post_and_drain(EngineCommand::SetLocked(false)).await;
}

/// 兩次 tick 之間單調時鐘跳過 `SLEEP_GAP_THRESHOLD`：無人值守喚醒沒有 Resume 事件，靠這個偵測（spec §6.5）。
async fn tick_across_sleep_gap(h: &EngineHarness) {
    h.engine().tick();
    h.clock.advance(sleep_gap());
    h.engine().tick();
    h.drain().await;
}

/// 沒有角標，也沒有橫幅。
#[track_caller]
fn assert_no_issue(h: &EngineHarness) {
    assert_eq!(h.last().summary.issues, ConnectionIssue::NONE);
    assert_eq!(h.last().banner, None);
}

fn is_rate_limited(h: &EngineHarness) -> bool {
    h.last().summary.issues.contains(ConnectionIssue::RATE_LIMITED)
}

/// 送出過幾次檢查。
fn checks(h: &EngineHarness) -> usize {
    h.github.count(RELEASE_PATH)
}

fn release_requests(h: &EngineHarness) -> Vec<RecordedRequest> {
    let mut requests = h.github.requests();
    requests.retain(|request| request.url.path_and_query() == RELEASE_PATH);
    requests
}

/// 最近一次檢查帶的 ETag。
fn last_sent_etag(h: &EngineHarness) -> Option<String> {
    let requests = release_requests(h);
    requests.last().expect("a check was sent").header("If-None-Match").map(str::to_owned)
}

fn cached_release(h: &EngineHarness) -> Option<HttpCacheEntry> {
    h.cache.get(&format!("{API_BASE}{RELEASE_PATH}")).unwrap()
}

/// 存下來、下一次要帶的 ETag。
fn release_etag(h: &EngineHarness) -> Option<String> {
    cached_release(h).and_then(|entry| entry.etag)
}

fn toast_titles(h: &EngineHarness) -> Vec<String> {
    h.toasts().into_iter().map(|toast| toast.title).collect()
}

fn log_entries(h: &EngineHarness) -> usize {
    h.error_log_text().matches(LOG_ENTRY_TITLE).count()
}

fn api_log_lines(h: &EngineHarness) -> usize {
    h.api_log_text().matches(RELEASE_PATH).count()
}
