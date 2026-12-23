//! C# 版沒有測到、移植時補的規則：送出請求、401 流程、限流與離線、間隔與錯誤退避（`monitor_engine/requests.rs`）。
//! 故意放進移植錯誤時沒有測試失敗，才補在這裡；期望值照 C# 的原始碼（MonitorEngine.Requests.cs）。
//! 比較細的情境（限流與橫幅、退避、驗證、補做的完整重抓、狀態表的讀回等）另外寫成 C# 的測試在 C# 版跑過，結果相同。
#![allow(non_snake_case)]

use iigy_core::CoreError;
use iigy_core::auth::AuthStatus;
use iigy_core::cancel::Cancel;
use iigy_core::engine::{BannerKind, EngineCommand, WriteOutcome};
use iigy_core::github::WriteAction;
use iigy_core::http::TransportError;
use iigy_core::models::{OverallState, RefreshMode};
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::engine_harness::{
    LIST_A_PATH, PROBE_A_PATH, PULLS_PATH, RUNS_PATH, SEED_PATH, other_fake_token, start, stuck_feature_run,
};
use iigy_test_support::fake_data::{self, FEATURE_SHA, Item, REPO_NAME};
use iigy_test_support::fake_github::API_BASE;
use iigy_test_support::{EngineHarness, FakeGitHub, Reply};
use serde_json::json;

use super::review_early::{reject_from_request, third_fake_token};
use super::status::banner_kind;
use super::write_support;

pub(super) const USER_PATH: &str = "/user";
pub(super) const RATE_LIMIT_PATH: &str = "/rate_limit";
pub(super) const JOBS_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9001/jobs?filter=latest&per_page=100";
/// [`stuck_feature_run`] 的 E6。
pub(super) const STUCK_DETAIL_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9100";
/// head_sha 是 `FEATURE_SHA`。
const PR_SEED_PATH: &str =
    "/repos/octo-org/sample-app/actions/runs?head_sha=1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d&per_page=30";

const MOVED_PERMANENTLY: u16 = 301;
const UNAUTHORIZED: u16 = 401;
const FORBIDDEN: u16 = 403;
const BAD_GATEWAY: u16 = 502;

/// 沒有次數上限的覆寫。
pub(super) const ALWAYS: usize = usize::MAX;

/// 權限不足的 403（不是限流）。
const NOT_ACCESSIBLE: &str = "Resource not accessible by integration";
pub(super) const SECONDARY_LIMIT: &str =
    "You have exceeded a secondary rate limit. Please wait a few minutes before you try again.";

const STEP: TimeSpan = tuning::PROBE_INTERVAL;
const TICK: TimeSpan = tuning::ENGINE_TICK;

// ── 401 與重新取得 token ──────────────────────────────────────────

/// 延後的重送連線失敗時沒有得到答案：下一次送出仍是那一次重送，再收到 401 直接進入未登入，不再重取 token。
#[tokio::test]
async fn 延後的重送連線失敗之後再收到401直接進入未登入() {
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().push(yesterday_success());
        h.tokens.returns(&other_fake_token()).returns(&third_fake_token());
    });
    h.drain().await;
    reject_from_request(&h, tuning::MAX_REQUESTS_PER_MINUTE, 1);
    h.fill_request_window().await;
    assert_eq!(h.tokens.calls(), 2);

    h.clock.advance(tuning::REQUEST_WINDOW);
    h.github.set_network_down(true);
    assert_eq!(h.step().await, 1);
    h.github.set_network_down(false);
    reject_from_request(&h, 1, ALWAYS);
    assert_eq!(h.step().await, 1);

    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(h.tokens.calls(), 2);
}

/// 重新取得 token 時失敗（例如 gh 執行不起來）：寫 error.log、進入未登入，不用被拒的 token 重送。
#[tokio::test]
async fn 收到401而重新取得token失敗時進入未登入且不重送() {
    let h = quiet().await;
    h.tokens.fails(CoreError::InvalidOperation("模擬的 gh 執行失敗".to_owned()));
    deny(&h, PROBE_A_PATH, 1, UNAUTHORIZED, "Bad credentials", &[]);
    let before = h.github.api_requests().len();

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(h.github.api_requests().len(), before + 1);
    assert!(h.error_log_text().contains("重新取得 token"));
    assert!(h.error_log_text().contains("模擬的 gh 執行失敗"));
}

/// 用新 token 重送的回應照樣做全域處理：收到限流就暫停。
#[tokio::test]
async fn 換到新token的重送收到限流時照樣全域暫停() {
    let h = quiet().await;
    h.tokens.returns(&other_fake_token());
    deny(&h, PROBE_A_PATH, 1, UNAUTHORIZED, "Bad credentials", &[]);
    deny(&h, PROBE_A_PATH, 1, FORBIDDEN, SECONDARY_LIMIT, &[("retry-after", "600")]);

    h.engine().post(EngineCommand::RefreshAll);

    assert_eq!(h.step().await, 2);
    assert_eq!(banner_kind(&h), Some(BannerKind::SecondaryLimit));
    assert_eq!(h.drain().await, 0);
}

/// 401 之後的重送也算進每分鐘上限；重送時又跟隨 301，實際送出的兩個都算。
#[tokio::test]
async fn 換到新token的重送與它跟隨的301都計入每分鐘上限() {
    for renamed in [false, true] {
        let h = EngineHarness::create(|h| {
            // 有 run 在跑的 repo 先送：改名之後第一個送的是舊網址的 E4。
            h.main.runs.lock().push(running_run());
            h.tokens.returns(&other_fake_token());
        });
        h.drain().await;
        if renamed {
            h.github.rename(REPO_NAME, "octo-org/sample-app-renamed");
        }
        deny(&h, RUNS_PATH, 1, UNAUTHORIZED, "Bad credentials", &[]);

        h.fill_request_window().await;

        assert_eq!(h.tokens.calls(), 2, "{renamed}");
        let moved = h.github.responses().iter().any(|(_, status)| *status == MOVED_PERMANENTLY);
        assert_eq!(moved, renamed);
        assert_eq!(h.github.api_requests().len(), tuning::MAX_REQUESTS_PER_MINUTE, "{renamed}");
    }
}

/// 轉址到別的主機時，跟隨的那一個不是 api.github.com 的請求，不佔每分鐘的名額。
#[tokio::test]
async fn 轉址到別的主機的請求不計入每分鐘上限() {
    let h = quiet().await;
    h.github.override_times(RUNS_PATH, 1, |github, _| {
        Ok(github.json(MOVED_PERMANENTLY, &json!({}), &[("Location", "https://example.com/elsewhere")]))
    });

    h.fill_request_window().await;

    assert!(h.github.responses().contains(&(RUNS_PATH.to_owned(), MOVED_PERMANENTLY)));
    assert_eq!(h.github.api_requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);
}

// ── 全域的回應處理 ────────────────────────────────────────────────

/// 失敗的回應不算更新：最後更新時間停在上一次成功。
#[tokio::test]
async fn 失敗的回應不更新最後更新時間() {
    let h = quiet().await;
    let updated = h.last().last_updated_utc;
    deny(&h, PROBE_A_PATH, 1, BAD_GATEWAY, "Server Error", &[]);
    h.clock.advance(TICK);

    h.engine().post(EngineCommand::RefreshAll);
    assert_eq!(h.step().await, 1);

    assert_eq!(h.last().last_updated_utc, updated);
}

/// 網址不合法的請求根本沒有送出：不算連線恢復，前後的連線失敗仍是連續的。
#[tokio::test]
async fn 沒有送出的請求不打斷連續的連線失敗() {
    // 清單第 1 頁沒有任何 repo，第 2 頁的網址不是 https：不送出。
    let h = EngineHarness::create(|h| {
        h.github.override_path(LIST_A_PATH, |github, _| {
            Ok(github.json(200, &json!([]), &[("Link", "<http://api.github.com/user/repos?page=2>; rel=\"next\"")]))
        });
    });
    h.step_until(|h| h.github.count(LIST_A_PATH) == 1).await;
    let requests = h.github.requests().len();
    h.github.set_network_down(true);
    for _ in 1..tuning::OFFLINE_THRESHOLD {
        h.engine().post(EngineCommand::RefreshAll);
        h.step().await;
    }
    let failures = tuning::OFFLINE_THRESHOLD as usize - 1;
    assert_eq!(h.github.requests().len(), requests + failures);

    // 這一步處理清單的第 2 頁。
    h.step().await;
    assert_eq!(h.github.requests().len(), requests + failures);
    assert!(!h.last().offline);

    h.engine().post(EngineCommand::RefreshAll);
    h.step().await;

    assert_eq!(h.github.requests().len(), requests + failures + 1);
    assert!(h.last().offline);
}

/// 寫明是權限不足的 403 不是次級限流：3 個 repo 都這樣也不全域暫停（spec §6.4 第 5 列只看無法分類的）。
#[tokio::test]
async fn 權限不足的403不觸發全域暫停() {
    let names = [REPO_NAME, "octo-org/sample-api", "octo-org/sample-web"];
    let h = EngineHarness::create(|h| {
        let pushed_at = Some(start() - TimeSpan::from_days(2));
        h.github.add_repo(fake_data::repo(2003, names[1], pushed_at));
        h.github.add_repo(fake_data::repo(2004, names[2], pushed_at));
    });
    h.drain().await;
    for name in names {
        h.github.override_error(&format!("/repos/{name}/actions/runs?per_page=30"), FORBIDDEN, NOT_ACCESSIBLE);
    }

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.responses().iter().filter(|(_, status)| *status == FORBIDDEN).count(), names.len());
    assert_eq!(banner_kind(&h), None);
}

/// 沒有 retry-after 的次級限流：從 60 秒起倍增，橫幅寫出是第幾次。
#[tokio::test]
async fn 次級限流沒有retry_after時逐次倍增並標出次數() {
    let h = quiet().await;
    for (level, wait, until) in
        [(1, tuning::MIN_RATE_LIMIT_WAIT, "10:01"), (2, tuning::MIN_RATE_LIMIT_WAIT * 2.0, "10:03")]
    {
        deny(&h, PROBE_A_PATH, 1, FORBIDDEN, SECONDARY_LIMIT, &[]);
        h.post_and_drain(EngineCommand::RefreshAll).await;

        let banner = h.last().banner.clone().expect("a banner");
        assert_eq!(banner.kind, BannerKind::SecondaryLimit);
        let text = format!("被 GitHub 限流（第 {level} 次），程式預定 {until} 再試；GitHub 沒有提供恢復時間。");
        assert_eq!(banner.text, text);

        h.clock.advance(wait - TICK);
        assert_eq!(h.step().await, 0);
        h.clock.advance(TICK);
    }
}

/// 暫停期間又收到限流（還在路上的使用者操作）：較短的不縮短原本的暫停，橫幅也留著原本的；一樣長的換成新的橫幅。
/// 牆鐘往前調過時，原本的橫幅寫的恢復時間已經太早，也換成新的。api.log 的時間是實際恢復的本地時間。
#[tokio::test]
async fn 暫停期間又收到限流時橫幅依剩餘時間決定換不換() {
    /// reset 是 10 分鐘後，加上 `RATE_LIMIT_RESET_MARGIN`。
    const FIRST_WAIT: TimeSpan = TimeSpan::from_secs(605);
    let hour = TimeSpan::from_hours(1);
    let kept = (BannerKind::PrimaryLimit, start() + FIRST_WAIT);
    let replaced = (BannerKind::SecondaryLimit, start() + FIRST_WAIT);
    let moved = (BannerKind::SecondaryLimit, start() + hour + FIRST_WAIT);
    for (retry_after, clock_change, expected, logged) in [
        ("60", TimeSpan::ZERO, kept, "2026-10-24T10:10:05+08:00"),
        ("605", TimeSpan::ZERO, replaced, "2026-10-24T10:10:05+08:00"),
        ("60", hour, moved, "2026-10-24T11:10:05+08:00"),
    ] {
        let h = EngineHarness::create(|h| h.main.runs.lock().push(recent_failure()));
        h.drain().await;
        deny(&h, JOBS_PATH, 1, FORBIDDEN, SECONDARY_LIMIT, &[("retry-after", retry_after)]);
        let hold = h.github.hold_path(JOBS_PATH);
        let engine = h.engine();
        let copy = tokio::spawn(async move { engine.copy_failed_log(fake_data::REPO_ID, 9001, &Cancel::none()).await });
        hold.seen().await;

        let reset = h.github.reset_epoch(TimeSpan::from_mins(10)).to_string();
        let exhausted = [("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", reset.as_str())];
        deny(&h, PROBE_A_PATH, 1, FORBIDDEN, "API rate limit exceeded", &exhausted);
        h.post_and_drain(EngineCommand::RefreshAll).await;
        assert_eq!(banner(&h), kept);
        assert!(h.api_log_text().contains("paused until 2026-10-24T10:10:05+08:00 (primary rate limit)"));

        h.clock.set_utc_now(h.clock.utc_now() + clock_change);
        hold.release();
        assert!(!copy.await.unwrap().unwrap().success);
        h.step().await;

        assert_eq!(banner(&h), expected, "{retry_after} {clock_change:?}");
        let note = format!("paused until {logged} (secondary rate limit)");
        assert!(h.api_log_text().contains(&note), "{}", h.api_log_text());
    }
}

/// X-GitHub-SSO 沒有對應的橫幅，只寫 error.log 一次（spec §4.4）。
#[tokio::test]
async fn SSO標頭只記一次error_log() {
    const SSO: &str = "required; url=https://github.com/orgs/octo-org/sso";
    let h = quiet().await;
    h.github.add_header(PROBE_A_PATH, "X-GitHub-SSO", SSO);

    h.post_and_drain(EngineCommand::RefreshAll).await;
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.error_log_text().matches("SAML SSO").count(), 1);
    assert!(h.error_log_text().contains(SSO));
    assert_eq!(banner_kind(&h), None);
}

// ── 離線 ──────────────────────────────────────────────────────────

/// 離線探測的間隔每次離線都從 30 秒重新倍增。
#[tokio::test]
async fn 再次離線時探測間隔從頭起算() {
    let h = quiet().await;
    go_offline(&h).await;
    h.advance(tuning::OFFLINE_PROBE_INITIAL).await;
    h.advance(tuning::OFFLINE_PROBE_INITIAL * 2.0).await;
    h.github.set_network_down(false);
    h.advance(tuning::OFFLINE_PROBE_INITIAL * 4.0).await;
    assert!(!h.last().offline);

    go_offline(&h).await;
    let probes = h.github.count(RATE_LIMIT_PATH);
    h.advance(tuning::OFFLINE_PROBE_INITIAL).await;

    assert_eq!(h.github.count(RATE_LIMIT_PATH), probes + 1);
}

/// 網路恢復時還在等的 E1 立即再送，不等它自己的退避。
#[tokio::test]
async fn 恢復連線後立即驗證帳號() {
    let h = EngineHarness::create(|h| h.github.set_network_down(true));
    h.drain().await;
    // E1 在第 0、30、90 秒失敗，轉成離線；它自己的下一次是第 210 秒，離線探測是第 120 秒。
    h.advance_in_steps(TimeSpan::from_secs(90), STEP).await;
    assert!(h.last().offline);
    let failures = tuning::OFFLINE_THRESHOLD as usize;
    assert_eq!(h.github.count(USER_PATH), failures);

    h.github.set_network_down(false);
    h.advance(tuning::OFFLINE_PROBE_INITIAL).await;

    assert_eq!(h.github.count(USER_PATH), failures + 1);
    assert_eq!(h.last().auth, AuthStatus::Ok);
}

/// 離線探測處理到一半丟出例外：照離線探測的間隔再送，不會停在離線。
#[tokio::test]
async fn 離線探測丟出例外後照探測間隔再送() {
    let h = quiet().await;
    go_offline(&h).await;
    h.github.set_network_down(false);
    h.github.override_times(RATE_LIMIT_PATH, 1, |_, _| panic!("模擬的例外"));

    h.advance(tuning::OFFLINE_PROBE_INITIAL).await;
    assert!(h.error_log_text().contains("處理輪詢目標 OfflineProbe"));
    assert!(h.last().offline);

    h.advance(tuning::OFFLINE_PROBE_INITIAL).await;
    assert!(!h.last().offline);
}

// ── 間隔與優先序 ──────────────────────────────────────────────────

/// 「上一次送出」是送出的時間，不是收到回應的時間：回應花掉的時間也算在重排後的間隔裡。
#[tokio::test]
async fn 切換固定秒數時從送出的時間起算而不是收到回應() {
    const RESPONSE_TIME: TimeSpan = TimeSpan::from_secs(10);
    let h = quiet().await;
    let hold = h.github.hold_path(RUNS_PATH);
    h.engine().post(EngineCommand::RefreshAll);
    tokio::join!(h.drain(), async {
        hold.seen().await;
        h.advance_clock(RESPONSE_TIME).await;
        hold.release();
    });
    let runs = h.github.count(RUNS_PATH);

    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Minute1)).await;
    h.advance(TimeSpan::from_secs(60) - RESPONSE_TIME - TICK).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);
    h.advance(TICK).await;

    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
}

/// 切換固定秒數只重排探測與 E4：低額度時拉長過的 PR 清單照原本排定的時間。
#[tokio::test]
async fn 切換固定秒數不重排PR清單() {
    let h = quiet().await;
    h.github.set_rate_remaining(VERY_LOW);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    h.github.set_rate_remaining(PLENTY);
    let pulls = h.github.count(PULLS_PATH);
    // 額度低的樣本離開視窗。
    h.advance_in_steps(tuning::QUOTA_SAMPLE_WINDOW * 2.0, STEP).await;

    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Minute1)).await;
    h.advance_in_steps(tuning::PULL_LIST_TTL, TimeSpan::from_mins(1)).await;

    assert_eq!(h.github.count(PULLS_PATH), pulls);
}

/// 5xx 退避中切換固定秒數：從上一次送出起算，不短於新的正常間隔。
#[tokio::test]
async fn 退避中切換到較長的固定秒數時從上次送出起算新的間隔() {
    let h = quiet().await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Seconds30)).await;
    deny(&h, RUNS_PATH, ALWAYS, BAD_GATEWAY, "Server Error", &[]);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    let runs = h.github.count(RUNS_PATH);

    // 正常間隔 30 秒，退避後是 60 秒；改成 5 分鐘之後取較長的那一個。
    h.advance(TimeSpan::from_secs(20)).await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Minutes5)).await;
    h.advance(TimeSpan::from_secs(279)).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);
    h.advance(TICK).await;
    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
}

/// 低額度時的重試間隔也乘上 k；額度恢復之後，還排在排程裡的目標照原本排定的時間，全量刷新不提前。
#[tokio::test]
async fn 低額度時的權限重試拉長成k倍而且全量刷新不提前() {
    let h = quiet().await;
    h.github.set_rate_remaining(VERY_LOW);
    deny(&h, RUNS_PATH, ALWAYS, FORBIDDEN, NOT_ACCESSIBLE, &[]);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    let runs = h.github.count(RUNS_PATH);
    h.github.set_rate_remaining(PLENTY);

    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL + STEP, TimeSpan::from_mins(5)).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);

    let rest = tuning::PERMISSION_RETRY_INTERVAL * tuning::STRETCH_MAX - tuning::PERMISSION_RETRY_INTERVAL;
    h.advance_in_steps(rest, TimeSpan::from_mins(5)).await;
    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
}

/// 暫停模式下等重試的目標只靠全量刷新送：到期與否也照目前的 k。
#[tokio::test]
async fn 暫停模式下低額度時重試的到期時間也拉長() {
    for (remaining, sent) in [(PLENTY, 1), (VERY_LOW, 0)] {
        let h = quiet().await;
        h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
        deny(&h, RUNS_PATH, ALWAYS, FORBIDDEN, NOT_ACCESSIBLE, &[]);
        h.post_and_drain(EngineCommand::RefreshAll).await;
        let runs = h.github.count(RUNS_PATH);

        // 還差 30 秒時刷新一次，其他請求帶回目前的額度。
        h.advance(tuning::PERMISSION_RETRY_INTERVAL - STEP).await;
        h.github.set_rate_remaining(remaining);
        h.post_and_drain(EngineCommand::RefreshAll).await;
        assert_eq!(h.github.count(RUNS_PATH), runs);
        h.advance(STEP).await;
        h.post_and_drain(EngineCommand::RefreshAll).await;

        assert_eq!(h.github.count(RUNS_PATH), runs + sent, "{remaining}");
    }
}

/// x-poll-interval 只會拉長間隔，比自己的間隔短時不算。
#[tokio::test]
async fn x_poll_interval較短時照自己的間隔() {
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().push(yesterday_success());
        h.github.add_header(RUNS_PATH, "x-poll-interval", "60");
    });
    h.drain().await;
    let runs = h.github.count(RUNS_PATH);

    h.advance_in_steps(tuning::QUIET_MAX - TICK, STEP).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);
    h.advance(TICK).await;
    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
}

/// 有 run 在跑的 repo 用 15 秒的間隔。不在第 1 頁的 run 也算，只要它是某個追蹤鍵最新的一筆。
#[tokio::test]
async fn 追蹤鍵最新的run被擠出第1頁後仍以15秒輪詢() {
    let running = running_run();
    let h = EngineHarness::create(|h| h.main.runs.lock().push(running.clone()));
    h.drain().await;
    push_off_first_page(&h, &running);

    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    let runs = h.github.count(RUNS_PATH);
    h.advance_in_steps(tuning::ACTIVE_REPO_INTERVAL * 4.0, tuning::ACTIVE_REPO_INTERVAL).await;

    assert_eq!(h.github.count(RUNS_PATH), runs + 4);
}

/// 被標記完成時通知我的 run 也算在跑：不屬於任何追蹤鍵、又不在第 1 頁時，repo 與它的 E6 都改用 15 秒。
#[tokio::test]
async fn 被標記的run被擠出第1頁後仍以15秒輪詢() {
    let h = with_stuck_run_off_first_page().await;
    let detail = h.github.count(STUCK_DETAIL_PATH);
    h.advance_in_steps(TimeSpan::from_mins(1), tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(STUCK_DETAIL_PATH), detail);

    h.post_and_drain(EngineCommand::SetWatched { run_id: 9100, watched: true }).await;
    h.advance_in_steps(TimeSpan::from_mins(5), tuning::ACTIVE_REPO_INTERVAL).await;
    let (runs, detail) = (h.github.count(RUNS_PATH), h.github.count(STUCK_DETAIL_PATH));
    h.advance_in_steps(tuning::ACTIVE_REPO_INTERVAL * 4.0, tuning::ACTIVE_REPO_INTERVAL).await;

    assert_eq!(h.github.count(RUNS_PATH), runs + 4);
    assert_eq!(h.github.count(STUCK_DETAIL_PATH), detail + 4);
}

/// 最後結論那一組裡的 run 正在重跑、又不是鍵的最新一筆：E6 用 repo 的間隔，不是安靜間隔的上限。
#[tokio::test]
async fn 最後結論那一組的run重跑時以repo的間隔查詢() {
    const DETAIL_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9001";
    let failed = recent_failure();
    let h = EngineHarness::create(|h| h.main.runs.lock().push(failed.clone()));
    h.drain().await;
    assert_eq!(h.last().summary.state, OverallState::Failure);

    // 9001 開始重跑；之後又有一筆比較新、被取消的 run，它才是這個鍵最新的一筆。
    let cancelled = fake_data::run(9002, 43, "completed", Some("cancelled"), start() - TimeSpan::from_mins(5));
    failed.set("status", "in_progress");
    failed.set("conclusion", serde_json::Value::Null);
    failed.set("run_attempt", 2);
    failed.set("updated_at", fake_data::time(h.clock.utc_now()));
    h.main.runs.lock().insert(0, cancelled);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    h.main.runs.lock().retain(|run| run.id() != 9001);
    h.main.older_runs.lock().push(failed);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    let detail = h.github.count(DETAIL_PATH);

    // 最近有活動的 repo 用最短的安靜間隔。
    h.advance_in_steps(tuning::QUIET_MIN * 4.0, tuning::QUIET_MIN).await;

    assert_eq!(h.github.count(DETAIL_PATH), detail + 4);
}

/// 取消中的 run 被擠出第 1 頁：E6 用操作後追蹤的 15 秒，不是安靜間隔的上限。
#[tokio::test]
async fn 取消中的run被擠出第1頁後照操作後的間隔查詢() {
    let stuck = stuck_feature_run();
    let h = write_support::create(|h| h.main.runs.lock().push(stuck.clone()));
    h.drain().await;
    let result = write_support::send(&h, WriteAction::Cancel, 9100).await;
    assert_eq!(result.outcome, WriteOutcome::Accepted);
    h.main.runs.lock().retain(|run| run.id() != 9100);
    h.main.older_runs.lock().push(stuck);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    h.advance_in_steps(TimeSpan::from_mins(1), tuning::ACTIVE_REPO_INTERVAL).await;
    let detail = h.github.count(STUCK_DETAIL_PATH);

    h.advance_in_steps(tuning::ACTIVE_REPO_INTERVAL * 4.0, tuning::ACTIVE_REPO_INTERVAL).await;

    assert_eq!(h.github.count(STUCK_DETAIL_PATH), detail + 4);
}

/// PR 的 run 還沒有結論時，PR 清單每 5 分鐘抓一次，不是 30 分鐘；預設分支在失敗則不影響（Q25）。
#[tokio::test]
async fn PR的run進行中時PR清單每5分鐘抓一次() {
    for (status, conclusion, main_run, expected) in [
        ("in_progress", None, yesterday_success(), 1),
        ("completed", Some("success"), yesterday_success(), 0),
        ("completed", Some("success"), recent_failure(), 0),
    ] {
        let h = EngineHarness::create(|h| {
            h.main.runs.lock().push(main_run);
            h.main.runs.lock().insert(0, pull_request_run(status, conclusion));
            open_pull_request(h);
        });
        h.drain().await;
        // PR 清單在第一次 E4 之後才回來；再刷新一次，間隔就照兩者都到齊之後的狀態。
        h.post_and_drain(EngineCommand::RefreshAll).await;
        let pulls = h.github.count(PULLS_PATH);

        h.advance_in_steps(tuning::PULL_LIST_TTL_ACTIVE, STEP).await;

        assert_eq!(h.github.count(PULLS_PATH), pulls + expected, "{status}");
    }
}

/// 限流後重排的優先序照 spec §6.3：PR 分支補抓在預設分支補抓之前。
#[tokio::test]
async fn 限流後PR分支補抓仍排在預設分支補抓之前() {
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().push(running_run());
        open_pull_request(h);
        deny(h, PR_SEED_PATH, 1, FORBIDDEN, SECONDARY_LIMIT, &[("retry-after", "60")]);
    });
    h.drain().await;
    assert_eq!((h.github.count(PR_SEED_PATH), h.github.count(SEED_PATH)), (1, 0));
    let before = h.github.api_requests().len();

    h.advance(tuning::MIN_RATE_LIMIT_WAIT).await;

    let sent = h.github.api_requests().split_off(before);
    let position = |path: &str| sent.iter().position(|sent| sent == path).unwrap_or_else(|| panic!("{path}"));
    assert!(position(PR_SEED_PATH) < position(SEED_PATH), "{sent:?}");
}

/// 同一刻到期時，E6 和 E4 同一級，在 PR 清單之前。
#[tokio::test]
async fn 同時到期時E6在PR清單之前送() {
    let stuck = stuck_feature_run();
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().extend([stuck.clone(), pull_request_run("completed", Some("failure")), yesterday_success()]);
        open_pull_request(h);
    });
    h.drain().await;
    h.main.runs.lock().retain(|run| run.id() != 9100);
    h.main.older_runs.lock().push(stuck);
    // 這次刷新同時決定兩者的時間：PR 在失敗，清單 5 分鐘後再抓；9100 不在第 1 頁了，5 分鐘後用 E6 查。
    h.post_and_drain(EngineCommand::RefreshAll).await;
    h.advance_in_steps(tuning::QUIET_MAX - TICK, STEP).await;
    let before = h.github.api_requests().len();

    h.advance(TICK).await;

    let sent = h.github.api_requests().split_off(before);
    let position = |path: &str| sent.iter().position(|sent| sent == path).unwrap_or_else(|| panic!("{path}: {sent:?}"));
    assert!(position(STUCK_DETAIL_PATH) < position(PULLS_PATH), "{sent:?}");
}

// ── 處理到一半失敗 ────────────────────────────────────────────────

/// 完整重抓的第 2 頁丟出例外：放棄這一輪，退避後從第 1 頁重來。
#[tokio::test]
async fn 完整重抓的第2頁丟出例外時從第1頁重來() {
    let second_page = format!("{LIST_A_PATH}&page=2");
    let next = format!("<{API_BASE}{second_page}>; rel=\"next\"");
    let h = EngineHarness::create(|h| {
        let body = json!([h.main.repo.to_value()]);
        h.github.override_times(LIST_A_PATH, 1, move |github, _| Ok(github.json(200, &body, &[("Link", &next)])));
        h.github.override_times(&second_page, 1, |_, _| panic!("模擬的例外"));
    });
    h.drain().await;
    assert!(h.error_log_text().contains("處理輪詢目標 RepoList"));
    assert_eq!((h.github.count(LIST_A_PATH), h.github.count(&second_page)), (1, 1));

    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX, STEP).await;

    assert_eq!((h.github.count(LIST_A_PATH), h.github.count(&second_page)), (2, 1));
    assert!(h.last().repo_list_fetched);
}

/// 處理失敗之後連重排都失敗（同一張表讀不到）：兩個都寫 error.log，其他目標照常。
#[tokio::test]
async fn 重排時又失敗也寫進error_log而其他目標照常() {
    let h = quiet().await;
    h.execute("ALTER TABLE workflows RENAME TO workflows_hidden;");
    h.main.runs.lock().insert(0, fake_data::run(9002, 43, "completed", Some("success"), start()));

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert!(h.error_log_text().contains("處理輪詢目標 Runs"));
    assert!(h.error_log_text().contains("重排輪詢目標 Runs"));
    let probes = h.github.count(PROBE_A_PATH);
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(PROBE_A_PATH), probes + 1);
}

// ── 輔助 ───────────────────────────────────────────────────────────

/// 剩 2%：k 是上限 8。
const VERY_LOW: i32 = 100;
const PLENTY: i32 = 4000;

/// 已經冷啟動完的安靜 repo：E4 每 `QUIET_MAX` 一次，中間只有探測會到期。
pub(super) async fn quiet() -> EngineHarness {
    let h = EngineHarness::create(|h| h.main.runs.lock().push(yesterday_success()));
    h.drain().await;
    h
}

/// 這個路徑最多 `times` 次回這個錯誤。
pub(super) fn deny(
    h: &EngineHarness,
    path: &str,
    times: usize,
    status: u16,
    message: &'static str,
    headers: &[(&'static str, &str)],
) {
    let headers: Vec<_> = headers.iter().map(|(name, value)| (*name, (*value).to_owned())).collect();
    h.github.override_times(path, times, move |github: &FakeGitHub, _| -> Result<Reply, TransportError> {
        let headers: Vec<_> = headers.iter().map(|(name, value)| (*name, value.as_str())).collect();
        Ok(github.error(status, message, &headers))
    });
}

/// 網路中斷後全量刷新，直到連續的連線失敗轉成離線。
pub(super) async fn go_offline(h: &EngineHarness) {
    h.github.set_network_down(true);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(h.last().offline);
}

fn banner(h: &EngineHarness) -> (BannerKind, DateTimeOffset) {
    let banner = h.last().banner.clone().expect("a banner");
    (banner.kind, banner.until.expect("a time"))
}

pub(super) fn yesterday_success() -> Item {
    fake_data::run(9001, 42, "completed", Some("success"), start() - TimeSpan::from_days(1))
}

/// 半小時前開始、20 分鐘前失敗。
pub(super) fn recent_failure() -> Item {
    fake_data::run(9001, 42, "completed", Some("failure"), start() - TimeSpan::from_mins(30))
        .updated(start() - TimeSpan::from_mins(20))
}

/// 一分鐘前開始、還在跑。
pub(super) fn running_run() -> Item {
    fake_data::run(9001, 42, "in_progress", None, start() - TimeSpan::from_mins(1)).updated(start())
}

/// PR 17 的 pull_request 事件 run。
fn pull_request_run(status: &str, conclusion: Option<&str>) -> Item {
    fake_data::run(9010, 43, status, conclusion, start() - TimeSpan::from_hours(1))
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

/// 不在追蹤範圍的 [`stuck_feature_run`] 被擠出第 1 頁，改由 E6 以安靜間隔追蹤；已經過了 5 分鐘。
pub(super) async fn with_stuck_run_off_first_page() -> EngineHarness {
    let stuck = stuck_feature_run();
    let h = EngineHarness::create(|h| h.main.runs.lock().extend([stuck.clone(), yesterday_success()]));
    h.drain().await;
    h.main.runs.lock().retain(|run| run.id() != 9100);
    h.main.older_runs.lock().push(stuck);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    h.advance_in_steps(tuning::QUIET_MAX, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(STUCK_DETAIL_PATH), 1);
    h
}
