//! C# 版沒有測到、移植時補的規則：401 換到新 token 的重送（spec §13.2）、失敗後的間隔與低額度拉長倍率 k 的樣本（spec §6.4）、
//! 暫停時放棄進行中的完整重抓、全量刷新的順序、狀態表寫入失敗之後的那一次。故意放進移植錯誤時沒有測試失敗，才補在這裡；期望值照 C# 的原始碼。
//! k 的公式另外和 C# 版逐筆比對過（golden 的 polling_interval）。

use iigy_core::auth::AuthStatus;
use iigy_core::engine::EngineCommand;
use iigy_core::http::TransportError;
use iigy_core::models::RefreshMode;
use iigy_core::status::status_json;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::EngineHarness;
use iigy_test_support::engine_harness::{LIST_A_PATH, PROBE_A_PATH, RUNS_PATH, other_fake_token, start};
use iigy_test_support::fake_data;
use iigy_test_support::fake_github::API_BASE;
use serde_json::json;

use super::review_early::{last_authorization, reject_from_request, third_fake_token};

const UNAUTHORIZED: u16 = 401;
const BAD_GATEWAY: u16 = 502;

/// 兩個不同的額度視窗；假 GitHub 其他回應的 reset 都是一小時後，不會和它們相同。
const FIRST_RESET_HOURS: i64 = 10;
const NEXT_RESET_HOURS: i64 = 20;

const LIMIT: i32 = 5000;

/// 剩 2%：k 是上限 8。
const VERY_LOW: i32 = 100;
/// 剩 10%：0.25 ÷ 0.1，k 是 2.5。
const LOW: i32 = 500;
const PLENTY: i32 = 4000;

const NORMAL: TimeSpan = tuning::PROBE_INTERVAL;
const STRETCHED: TimeSpan = TimeSpan::from_secs(75);
const STRETCHED_MOST: TimeSpan = TimeSpan::from_secs(240);

// ── 401 ───────────────────────────────────────────────────────────

/// E1 用新 token 重送成功，驗證的就是新 token：不必再驗證一次。
#[tokio::test]
async fn e1收到401換到新token重送成功就算驗證過() {
    let h = EngineHarness::create(|h| {
        h.tokens.returns(&other_fake_token());
        h.github.override_times("/user", 1, |github, _| Ok(github.error(UNAUTHORIZED, "Bad credentials", &[])));
    });

    assert_eq!(h.step().await, 2);

    assert_eq!(h.last().auth, AuthStatus::Ok);
    h.drain().await;
    assert_eq!(h.github.count("/user"), 2);
}

/// 視窗已滿而延後的重送成功之後，那一把就是一般的 token：再收到 401 照樣重新取得一次，不會直接進入未登入。
#[tokio::test]
async fn 延後的重送成功之後再收到401照常重新取得token() {
    let h = EngineHarness::create(|h| {
        h.tokens.returns(&other_fake_token()).returns(&third_fake_token());
    });
    h.drain().await;
    reject_from_request(&h, tuning::MAX_REQUESTS_PER_MINUTE, 1);
    h.fill_request_window().await;
    h.advance(tuning::REQUEST_WINDOW).await;
    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert_eq!(h.tokens.calls(), 2);

    h.github.override_times(PROBE_A_PATH, 1, |github, _| Ok(github.error(UNAUTHORIZED, "Bad credentials", &[])));
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.tokens.calls(), 3);
    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert_eq!(last_authorization(&h), format!("Bearer {}", third_fake_token()));
}

// ── 失敗後的間隔 ──────────────────────────────────────────────────

/// 連線失敗只算在離線判定，不是單一目標的錯誤：照正常間隔再送，不退避。
#[tokio::test]
async fn 連線失敗的目標照正常間隔再送() {
    let h = create().await;
    let runs = h.github.count(RUNS_PATH);
    h.github.override_times(RUNS_PATH, 1, |_, _| Err(TransportError::new("模擬的連線失敗")));

    h.advance_in_steps(tuning::QUIET_MAX, tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(RUNS_PATH), runs + 1);

    h.advance_in_steps(tuning::QUIET_MAX, tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(RUNS_PATH), runs + 2);
}

/// 退避中的目標成功一次就不再算退避：之後切換固定秒數，照新的正常間隔重排。
#[tokio::test]
async fn 退避後成功一次就恢復正常間隔() {
    let h = create().await;
    h.github.override_times(RUNS_PATH, 1, |github, _| Ok(github.error(BAD_GATEWAY, "Server Error", &[])));
    h.advance_in_steps(tuning::QUIET_MAX, tuning::PROBE_INTERVAL).await;
    h.advance_in_steps(tuning::REPO_ERROR_BACKOFF_MAX, tuning::PROBE_INTERVAL).await;
    let (_, status) = h.github.responses().into_iter().rfind(|(path, _)| path == RUNS_PATH).unwrap();
    assert_ne!(status, BAD_GATEWAY);
    let runs = h.github.count(RUNS_PATH);

    // 上一次送出已經超過 1 分鐘：立刻再送一次。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Minute1)).await;

    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
}

// ── 暫停 ──────────────────────────────────────────────────────────

/// 抓到一半的完整重抓在暫停時放棄（不完整的一輪本來就不算數）：恢復後從第 1 頁重來。
#[tokio::test]
async fn 暫停時放棄進行中的完整重抓而恢復後從第1頁重來() {
    let second_page = format!("{LIST_A_PATH}&page=2");
    let next = format!("<{API_BASE}{second_page}>; rel=\"next\"");
    let h = EngineHarness::create(|h| {
        let body = json!([h.main.repo.to_value()]);
        h.github.override_times(LIST_A_PATH, 1, move |github, _| Ok(github.json(200, &body, &[("Link", &next)])));
    });
    h.step_until(|h| h.github.count(LIST_A_PATH) == 1).await;

    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    assert_eq!(h.github.count(&second_page), 0);
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;

    assert_eq!(h.github.count(LIST_A_PATH), 2);
    assert_eq!(h.github.count(&second_page), 0);
    assert!(h.last().repo_list_fetched);
}

// ── 全量刷新與狀態表 ──────────────────────────────────────────────

/// 同一刻、同一級的目標依排入順序送：全量刷新依 repo id 由小到大排，不是清單的順序。
#[tokio::test]
async fn 全量刷新依repo的id由小到大送() {
    const FIRST_ID: i64 = 1500;
    const FIRST_NAME: &str = "octo-org/listed-later";
    let yesterday = start() - TimeSpan::from_days(1);
    let success = |id| fake_data::run(id, 1, "completed", Some("success"), yesterday);
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().push(success(9001));
        let first = h.github.add_repo(fake_data::repo(FIRST_ID, FIRST_NAME, Some(yesterday)));
        first.runs.lock().push(success(9002).in_repo(FIRST_ID, FIRST_NAME));
    });
    h.drain().await;
    let before = h.github.api_requests().len();

    h.post_and_drain(EngineCommand::RefreshAll).await;

    let runs: Vec<_> =
        h.github.api_requests().split_off(before).into_iter().filter(|path| path.contains("/actions/runs?")).collect();
    assert_eq!(runs, [format!("/repos/{FIRST_NAME}/actions/runs?per_page=30"), RUNS_PATH.to_owned()]);
}

/// 寫入失敗之後的下一次一定算內容改變：就算內容和上一次成功寫入的相同，snapshot_at 也是那一次的時間。
#[tokio::test]
async fn 心跳寫入失敗後重試的那一次換上新的快照時間() {
    const BLOCK: &str =
        "CREATE TRIGGER block_status BEFORE UPDATE ON status_snapshot BEGIN SELECT RAISE(ABORT, '測試'); END;";
    let h = create().await;
    let written_at = |h: &EngineHarness| h.cache.get_status_snapshot().unwrap().unwrap().written_at;
    let last_success = written_at(&h);
    h.execute(BLOCK);
    h.advance_in_steps(tuning::STATUS_HEARTBEAT_INTERVAL, tuning::ENGINE_TICK).await;
    assert_eq!(written_at(&h), last_success);
    h.execute("DROP TRIGGER block_status;");

    h.advance_in_steps(tuning::STATUS_HEARTBEAT_INTERVAL, tuning::ENGINE_TICK).await;

    let row = h.cache.get_status_snapshot().unwrap().unwrap();
    assert!(row.written_at > last_success);
    let payload = status_json::deserialize(&row.status_json).unwrap().unwrap();
    assert_eq!(payload.snapshot_at, row.written_at);
}

// ── 低額度 ────────────────────────────────────────────────────────

#[tokio::test]
async fn 低額度時間隔拉長成k倍() {
    let h = create().await;

    probe_now(&h, LOW, LIMIT, FIRST_RESET_HOURS).await;

    assert_eq!(next_probe_after(&h).await, STRETCHED);
}

#[tokio::test]
async fn 同一個額度視窗內取最少的那個樣本() {
    let h = create().await;

    probe_now(&h, VERY_LOW, LIMIT, FIRST_RESET_HOURS).await;
    probe_now(&h, PLENTY, LIMIT, FIRST_RESET_HOURS).await;

    assert_eq!(next_probe_after(&h).await, STRETCHED_MOST);
}

#[tokio::test]
async fn 額度重置之後不再看上一個視窗的樣本() {
    let h = create().await;

    probe_now(&h, VERY_LOW, LIMIT, FIRST_RESET_HOURS).await;
    probe_now(&h, PLENTY, LIMIT, NEXT_RESET_HOURS).await;

    assert_eq!(next_probe_after(&h).await, NORMAL);
}

#[tokio::test]
async fn 樣本剛好滿60秒還算超過就不算() {
    for (age, expected) in
        [(tuning::QUOTA_SAMPLE_WINDOW, STRETCHED_MOST), (tuning::QUOTA_SAMPLE_WINDOW + TimeSpan::from_ticks(1), NORMAL)]
    {
        let h = create().await;

        probe_now(&h, VERY_LOW, LIMIT, FIRST_RESET_HOURS).await;
        // 先送完這次刷新的其他目標：排隊滿 60 秒的優先序會升一級，搶在下一個探測前面。
        h.drain().await;
        h.clock.advance(age);
        probe_now(&h, PLENTY, LIMIT, FIRST_RESET_HOURS).await;

        assert_eq!(next_probe_after(&h).await, expected, "{age:?}");
    }
}

/// 分母是那個樣本自己的上限：剩餘數一樣少時取較早的樣本（C# 的 `MinBy` 取第一筆）。
#[tokio::test]
async fn 剩餘數相同時用較早樣本的上限() {
    let h = create().await;

    probe_now(&h, LOW, LIMIT, FIRST_RESET_HOURS).await;
    probe_now(&h, LOW, LOW, FIRST_RESET_HOURS).await;

    assert_eq!(next_probe_after(&h).await, STRETCHED);
}

/// 只看 core 額度，而且上限不大於 0 的樣本算不出比例。
#[tokio::test]
async fn 其他資源與上限是0的額度不影響間隔() {
    for (limit, resource) in [(LIMIT, "search"), (0, "core")] {
        let h = create().await;

        probe(&h, VERY_LOW, limit, FIRST_RESET_HOURS, resource).await;

        assert_eq!(next_probe_after(&h).await, NORMAL, "{resource} {limit}");
    }
}

// ── 輔助 ───────────────────────────────────────────────────────────

/// 已經冷啟動完的安靜 repo：E4 每 `QUIET_MAX` 一次，中間只有探測會到期。
async fn create() -> EngineHarness {
    let h = EngineHarness::create(|h| {
        let yesterday = start() - TimeSpan::from_days(1);
        h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), yesterday));
    });
    h.drain().await;
    // 冷啟動的樣本（額度充足）離開視窗。
    h.advance(tuning::QUOTA_SAMPLE_WINDOW * 2.0).await;
    h
}

async fn probe_now(h: &EngineHarness, remaining: i32, limit: i32, reset_hours: i64) {
    probe(h, remaining, limit, reset_hours, "core").await;
}

/// 全量刷新並只送第一個請求，也就是探測；它的回應帶這組額度，下一次探測依當時的 k 排。
async fn probe(h: &EngineHarness, remaining: i32, limit: i32, reset_hours: i64, resource: &'static str) {
    let count = h.github.count(PROBE_A_PATH);
    let body = json!([h.main.repo.to_value()]);
    let reset: DateTimeOffset = start() + TimeSpan::from_hours(reset_hours);
    h.github.override_times(PROBE_A_PATH, 1, move |github, _| {
        let (remaining, limit) = (remaining.to_string(), limit.to_string());
        let headers = [
            ("x-ratelimit-remaining", remaining.as_str()),
            ("x-ratelimit-limit", limit.as_str()),
            ("x-ratelimit-reset", &reset.to_unix_seconds().to_string()),
            ("x-ratelimit-resource", resource),
        ];
        Ok(github.json(200, &body, &headers))
    });
    h.engine().post(EngineCommand::RefreshAll);
    assert_eq!(h.step().await, 1);
    assert_eq!(h.github.count(PROBE_A_PATH), count + 1);
}

/// 下一次探測在多久之後送出。
async fn next_probe_after(h: &EngineHarness) -> TimeSpan {
    const STEP: TimeSpan = TimeSpan::from_secs(15);
    let count = h.github.count(PROBE_A_PATH);
    h.drain().await;
    let mut elapsed = TimeSpan::ZERO;
    while h.github.count(PROBE_A_PATH) == count {
        h.advance(STEP).await;
        elapsed += STEP;
    }
    elapsed
}
