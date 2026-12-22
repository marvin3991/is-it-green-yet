//! 引擎的主要流程（MonitorEngineTests.cs）：冷啟動、ETag、通知、認證、限流、離線、單一目標的錯誤、鎖定、使用者操作與迴圈的健壯性。
//! 測試名稱沿用 C# 版的中文方法名。
#![allow(non_snake_case)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use iigy_core::CoreError;
use iigy_core::auth::AuthStatus;
use iigy_core::cancel::Cancel;
use iigy_core::discovery::SkipReason;
use iigy_core::engine::{BannerKind, CopyLogResult, EngineCommand, LoadingProgress};
use iigy_core::models::{AccountInfo, ConnectionIssue, OverallState, RepoCategory, RepoOverride};
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::engine_harness::{
    LIST_A_PATH, PROBE_A_PATH, PULLS_PATH, RUNS_PATH, SEED_PATH, WORKFLOWS_PATH, other_fake_token, start,
    stuck_feature_run,
};
use iigy_test_support::fake_data::{self, FEATURE_SHA, REPO_ID, REPO_NAME, complete, job, log_lines, pull, repo, run};
use iigy_test_support::fake_github::{API_BASE, LOG_HOST, LOG_SIGNATURE, http_date};
use iigy_test_support::{EngineHarness, FAKE_TOKEN, FakeGitHub, Reply, settle};
use tokio::task::JoinHandle;

const SECOND: TimeSpan = TimeSpan::from_secs(1);

fn minutes(count: i64) -> TimeSpan {
    TimeSpan::from_mins(count)
}

fn days(count: i64) -> TimeSpan {
    TimeSpan::from_days(count)
}

// ── 冷啟動與 ETag ─────────────────────────────────────────────────

#[tokio::test]
async fn 冷啟動依序送出user與repo清單與workflows與runs() {
    let h = EngineHarness::create(|h| {
        let created = start() - minutes(60);
        h.main.runs.lock().push(run(9001, 42, "completed", Some("success"), created).updated(start() - minutes(55)));
    });

    let mut sent = Vec::new();
    for _ in 0..6 {
        sent.push(h.step().await);
    }

    // 每一步最多送一個請求；全部到期的都送完之後就停。
    assert_eq!(sent, [1, 1, 1, 1, 1, 1]);
    assert_eq!(h.step().await, 0);
    assert_eq!(h.github.api_requests(), ["/user", "/rate_limit", LIST_A_PATH, WORKFLOWS_PATH, RUNS_PATH, PULLS_PATH]);

    let snapshot = h.last();
    assert_eq!(snapshot.auth, AuthStatus::Ok);
    assert_eq!(snapshot.loading, LoadingProgress { completed: 1, total: 1 });
    assert_eq!(snapshot.repos.len(), 1);
    assert!(snapshot.repos[0].monitored);
    assert_eq!(snapshot.repos[0].repo.category, RepoCategory::Organization);
    assert_eq!(shown_runs(&h), [9001]);
    assert_eq!(snapshot.summary.state, OverallState::Success);
    assert_eq!(snapshot.last_updated_utc, Some(start()));
    let me = AccountInfo { user_id: fake_data::MY_ID, login: fake_data::MY_LOGIN.to_owned() };
    assert_eq!(h.cache.get_account().unwrap(), Some(me));
}

#[tokio::test]
async fn 第二輪帶ETag且304不改資料() {
    let h = EngineHarness::create(|h| {
        let created = start() - minutes(60);
        h.main.runs.lock().push(run(9001, 42, "completed", Some("success"), created).updated(start() - minutes(55)));
    });
    h.drain().await;

    let etag = cached_etag(&h, RUNS_PATH);
    assert!(etag.is_some());
    let runs_before = h.cache.get_runs(REPO_ID).unwrap();
    let rows_before = h.last().rows.clone();

    h.post_and_drain(EngineCommand::RefreshAll).await;

    let requests = h.github.requests();
    let second = requests.iter().rfind(|request| request.url.path_and_query() == RUNS_PATH).unwrap();
    assert_eq!(second.header("If-None-Match"), etag.as_deref());
    assert_eq!(last_status(&h, RUNS_PATH), 304);
    assert_eq!(h.cache.get_runs(REPO_ID).unwrap(), runs_before);
    assert_eq!(h.last().rows, rows_before);
    assert_eq!(cached_etag(&h, RUNS_PATH), etag);
}

#[tokio::test]
async fn push探測發現pushed_at變動時立即輪詢該repo() {
    // run 與 push 都在一天前：安靜間隔是上限 300 秒，正常要到 t=300 才會再輪詢 runs。
    let h = EngineHarness::create(arrange_success_a_day_ago);
    h.drain().await;
    let before = h.github.api_requests().len();

    h.main.set_pushed_at(start() + TimeSpan::from_secs(20));
    h.advance(tuning::PROBE_INTERVAL).await;

    let after = requests_after(&h, before);
    assert_eq!(after[..2], [PROBE_A_PATH, RUNS_PATH]);
    assert!(after.iter().any(|path| path == WORKFLOWS_PATH));
    assert!(after.iter().any(|path| path == PULLS_PATH));
}

#[tokio::test]
async fn run進行中時15秒輪詢完成後回到安靜間隔() {
    let running = run(9001, 42, "in_progress", None, start() - minutes(1)).updated(start());
    let h = EngineHarness::create(|h| h.main.runs.lock().push(running.clone()));
    h.drain().await;
    let runs = || h.github.count(RUNS_PATH);
    let first = runs();

    h.advance(TimeSpan::from_secs(14)).await;
    assert_eq!(runs(), first);
    h.advance(SECOND).await;
    assert_eq!(runs(), first + 1);
    assert!(h.last().eta.contains_key(&9001));

    complete(&running, "success", h.clock.utc_now());
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(runs(), first + 2);

    // 完成後回到安靜公式：剛有活動，下限 30 秒，不再是 15 秒。
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(runs(), first + 2);
    h.advance(tuning::QUIET_MIN - tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(runs(), first + 3);
}

// ── 通知 ──────────────────────────────────────────────────────────

#[tokio::test]
async fn 啟動前完成的失敗不通知() {
    let h = EngineHarness::create(arrange_failure_before_start);
    h.drain().await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;
    h.step().await;

    assert!(h.toasts().is_empty());
    // 時間界線之前的完成只記下來（suppressed），系統匣照樣變紅。
    assert!(h.cache.contains(9001, 1, "failure").unwrap());
    assert_eq!(h.last().summary.failing_count, 1);
    assert_eq!(h.last().summary.state, OverallState::Failure);
}

#[tokio::test]
async fn 啟動後完成的追蹤失敗通知一次() {
    let running = run(9001, 42, "in_progress", None, start() - minutes(1)).updated(start());
    let h = EngineHarness::create(|h| h.main.runs.lock().push(running.clone()));
    h.drain().await;

    h.advance(TimeSpan::from_secs(10)).await;
    complete(&running, "failure", h.clock.utc_now());
    h.advance(TimeSpan::from_secs(5)).await;
    assert!(h.toasts().is_empty());

    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;
    assert_eq!(toast_titles(&h), ["失敗：octo-org/sample-app · CI #42"]);

    // 再刷新、再輪詢都不會重發。
    h.post_and_drain(EngineCommand::RefreshAll).await;
    h.advance(minutes(5)).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;
    assert_eq!(h.toasts().len(), 1);
}

#[tokio::test]
async fn E5補抓回的舊失敗不通知() {
    let h = EngineHarness::new();
    h.drain().await;
    assert_eq!(h.github.count(SEED_PATH), 1);

    // 這筆失敗早已被擠出 E4 第 1 頁，只有 E5 查得到；它在啟動之前就完成，是補抓回來的舊結果（spec §9.3）。
    // 啟動之後才完成、第一次由補抓看到的失敗照常通知（review 的測試）。
    let created = start() - minutes(40);
    let old = run(9050, 50, "completed", Some("failure"), created).updated(start() - minutes(30));
    h.main.older_runs.lock().push(old);
    h.advance(tuning::SEED_RECHECK).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(h.github.count(SEED_PATH), 2);
    assert!(h.toasts().is_empty());
    assert!(h.cache.contains(9050, 1, "failure").unwrap());
    assert_eq!(h.last().summary.failing_count, 1);
}

// ── 認證 ──────────────────────────────────────────────────────────

#[tokio::test]
async fn _401只重試一次後進入未登入並停止輪詢() {
    let h = EngineHarness::create(|h| {
        h.tokens.returns(&other_fake_token());
        h.github.override_error("/user", 401, "Bad credentials");
    });

    assert_eq!(h.step().await, 2);

    let requests = h.github.requests();
    let authorization: Vec<_> = requests.iter().map(|request| request.header("Authorization").unwrap()).collect();
    assert_eq!(authorization, [format!("Bearer {FAKE_TOKEN}"), format!("Bearer {}", other_fake_token())]);
    // 啟動時一次、第一個 401 後一次；重送仍 401 就直接進入未登入，不再重取（spec §13.2 第 2 點）。
    assert_eq!(h.tokens.calls(), 2);
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(banner_kind(&h), Some(BannerKind::Unauthorized));
    assert!(has_issue(&h, ConnectionIssue::UNAUTHORIZED));
    assert_eq!(h.last().tray_issue_line.as_deref(), Some("需要重新登入"));

    h.engine().post(EngineCommand::RefreshAll);
    assert_eq!(h.step().await, 0);
    h.advance(minutes(1)).await;
    assert_eq!(h.github.requests().len(), 2);
}

#[tokio::test]
async fn 未登入狀態不送任何API() {
    let h = EngineHarness::create_without_token(|h| {
        h.tokens.returns_none().returns_none();
    });

    assert_eq!(h.step().await, 0);
    h.engine().post(EngineCommand::RefreshAll);
    h.engine().tick();
    assert_eq!(h.step().await, 0);

    let copy = h.engine().copy_failed_log(REPO_ID, 9001, &Cancel::none()).await.unwrap();
    assert!(!copy.success);
    let check = h.engine().check_connection(&Cancel::none()).await.unwrap();
    assert!(!check.ok);

    // 未登入期間每 AUTH_RECHECK_INTERVAL 只在本機重新取得 token，不打 API（spec §13.2）。
    h.advance(tuning::AUTH_RECHECK_INTERVAL).await;
    assert_eq!(h.tokens.calls(), 2);

    assert!(h.github.requests().is_empty());
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(banner_kind(&h), Some(BannerKind::Unauthorized));
    let text = "尚未登入 GitHub。請在終端機執行 gh auth login，或到設定貼上 PAT。";
    assert_eq!(banner_text(&h).as_deref(), Some(text));
}

// ── 限流 ──────────────────────────────────────────────────────────

#[tokio::test]
async fn 主額度用完時全域暫停到reset() {
    let h = EngineHarness::new();
    h.drain().await;
    h.github.override_times(PROBE_A_PATH, 1, |github, _| {
        let reset = github.reset_epoch(TimeSpan::from_secs(600)).to_string();
        let headers =
            [("x-ratelimit-remaining", "0"), ("x-ratelimit-used", "5000"), ("x-ratelimit-reset", reset.as_str())];
        Ok(github.error(403, "API rate limit exceeded for user ID 1001.", &headers))
    });

    h.advance(tuning::PROBE_INTERVAL).await;
    let count = h.github.requests().len();

    // 等待 = reset − Date + RATE_LIMIT_RESET_MARGIN = 605 秒（spec §6.4 第 1 列）。
    let pause = TimeSpan::from_secs(600) + tuning::RATE_LIMIT_RESET_MARGIN;
    assert_eq!(banner_kind(&h), Some(BannerKind::PrimaryLimit));
    assert_eq!(banner_until(&h), Some(start() + tuning::PROBE_INTERVAL + pause));
    assert_eq!(banner_text(&h).as_deref(), Some("主額度用完，預計 10:10 恢復。"));
    assert!(has_issue(&h, ConnectionIssue::RATE_LIMITED));
    assert_eq!(h.last().tray_issue_line.as_deref(), Some("被限流，預定 10:10 再試"));

    h.advance_in_steps(pause - SECOND, TimeSpan::from_secs(30)).await;
    assert_eq!(h.github.requests().len(), count);

    h.advance(TimeSpan::from_secs(30)).await;
    assert!(h.github.requests().len() > count);
    assert_eq!(h.last().banner, None);
}

#[tokio::test]
async fn 次級限流依retry_after暫停() {
    let h = EngineHarness::new();
    h.drain().await;
    h.github.override_times(PROBE_A_PATH, 1, |github, _| Ok(secondary_limit(github, "120")));

    h.advance(tuning::PROBE_INTERVAL).await;
    let count = h.github.requests().len();
    assert_eq!(banner_kind(&h), Some(BannerKind::SecondaryLimit));
    assert_eq!(banner_text(&h).as_deref(), Some("被 GitHub 限流，10:02 恢復。"));

    h.advance(TimeSpan::from_secs(119)).await;
    assert_eq!(h.github.requests().len(), count);

    h.advance(SECOND).await;
    assert!(h.github.requests().len() > count);
    assert_eq!(h.github.api_requests()[count], PROBE_A_PATH);
}

// ── 全域暫停的上限（防禦性：沒有實際發生過，docs/spec-deviations.md）──

/// error.log 裡那一行的固定文字（`engine_text::rate_limit_wait_capped_log`）。
const PAUSE_CAPPED_LOG_MARKER: &str = "超過上限";

/// epoch 能表示的最後一秒（9999-12-31T23:59:59Z）：解析得出來，加上現在的時間會超出 `DateTimeOffset` 的範圍。
const LAST_REPRESENTABLE_EPOCH: i64 = 253_402_300_799;

/// retry-after 能解析的最大值（`i32::MAX` 秒，約 68 年）。
const LARGEST_RETRY_AFTER: &str = "2147483647";

/// 時間溢位在 C# 是 `ArgumentOutOfRangeException`，這裡是 panic；error.log 記成這個種類。
const PANIC_TYPE: &str = "Panic";

#[tokio::test]
async fn 主額度的reset異常大時暫停限制在上限_到期後再送() {
    let h = EngineHarness::new();
    h.drain().await;
    h.github.override_times(PROBE_A_PATH, 1, |github, _| Ok(primary_limit(github, github.reset_epoch(days(30)))));

    h.advance(tuning::PROBE_INTERVAL).await;
    let count = h.github.requests().len();

    assert_eq!(banner_kind(&h), Some(BannerKind::PrimaryLimit));
    assert_eq!(banner_until(&h), Some(longest_pause_end()));
    assert_eq!(banner_text(&h).as_deref(), Some("主額度用完，預計 11:10 恢復。"));
    assert_eq!(pause_capped_logs(&h), 1);

    h.advance_in_steps(tuning::MAX_RATE_LIMIT_WAIT - SECOND, minutes(5)).await;
    assert_eq!(h.github.requests().len(), count);

    h.advance(SECOND).await;
    assert!(h.github.requests().len() > count);
    assert_eq!(h.last().banner, None);
}

#[tokio::test]
async fn reset是epoch上限時不丟例外_快照照常發布() {
    let h = EngineHarness::new();
    h.drain().await;
    h.github.override_times(PROBE_A_PATH, 1, |github, _| Ok(primary_limit(github, LAST_REPRESENTABLE_EPOCH)));
    let snapshots = h.snapshots().len();

    h.advance(tuning::PROBE_INTERVAL).await;

    assert!(h.snapshots().len() > snapshots);
    assert_eq!(banner_kind(&h), Some(BannerKind::PrimaryLimit));
    assert_eq!(banner_until(&h), Some(longest_pause_end()));
    assert_eq!(pause_capped_logs(&h), 1);
    assert!(!h.error_log_text().contains(PANIC_TYPE));
}

#[tokio::test]
async fn 次級限流的retry_after異常大時暫停限制在上限() {
    let h = EngineHarness::new();
    h.drain().await;
    h.github.override_times(PROBE_A_PATH, 1, |github, _| Ok(secondary_limit(github, LARGEST_RETRY_AFTER)));

    h.advance(tuning::PROBE_INTERVAL).await;

    assert_eq!(banner_kind(&h), Some(BannerKind::SecondaryLimit));
    assert_eq!(banner_until(&h), Some(longest_pause_end()));
    assert_eq!(banner_text(&h).as_deref(), Some("被 GitHub 限流，11:10 恢復。"));
    assert_eq!(pause_capped_logs(&h), 1);
}

/// 會改寫 Date 的中間設備：reset 正常、Date 舊，算出來一樣異常大。
#[tokio::test]
async fn 回應的Date過舊讓暫停異常大時也限制在上限() {
    let h = EngineHarness::new();
    h.drain().await;
    let clock = h.clock.clone();
    h.github.override_times(PROBE_A_PATH, 1, move |github, _| {
        let reset = github.reset_epoch(TimeSpan::from_hours(1)).to_string();
        let date = http_date(clock.utc_now() - days(3));
        let headers = [("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", reset.as_str()), ("date", date.as_str())];
        Ok(github.error(403, "API rate limit exceeded", &headers))
    });

    h.advance(tuning::PROBE_INTERVAL).await;

    assert_eq!(banner_until(&h), Some(longest_pause_end()));
    assert_eq!(pause_capped_logs(&h), 1);
}

/// 60 天超過 .NET 的 `Task.Delay` 能接受的約 49.7 天，C# 沒有上限時複製 log 會以未預期錯誤結束。
#[tokio::test]
async fn 複製log進行中遇到異常大的暫停時等到上限再繼續() {
    let h = EngineHarness::create(|h| {
        arrange_failure_before_start(h);
        h.main.jobs.lock().insert(9001, vec![job(7001, "build", Some("failure"))]);
        h.main.logs.lock().insert(7001, log_lines("build", 5));
    });
    h.drain().await;
    let hold = h.github.hold(|request| request.url.path().ends_with("/jobs"));
    h.github.override_times(PROBE_A_PATH, 1, |github, _| Ok(primary_limit(github, github.reset_epoch(days(60)))));

    // 複製 log 的 E8 卡在回應裡，這時輪詢收到異常大的 reset；E8 回來之後，E9 要等暫停結束才送。
    // 探測快到期才開始複製：探測間隔和請求的逾時一樣長，E8 卡滿一個間隔就會逾時（C# 的假 GitHub 不理會逾時）。
    h.advance(tuning::PROBE_INTERVAL - SECOND).await;
    let copy = copy_in_background(&h);
    settle().await;
    assert!(hold.is_seen());
    h.advance(SECOND).await;
    assert_eq!(banner_kind(&h), Some(BannerKind::PrimaryLimit));
    hold.release();

    settle().await;
    assert!(!copy.is_finished());
    assert!(!h.github.api_requests().iter().any(|path| path.ends_with("/logs")));

    h.advance_clock(tuning::MAX_RATE_LIMIT_WAIT).await;
    assert!(copy.is_finished());
    let result = copy.await.unwrap().unwrap();

    assert!(result.success, "{}", result.message);
    assert!(!h.error_log_text().contains(PANIC_TYPE));
}

#[tokio::test]
async fn 正常的reset不受上限影響也不寫error_log() {
    let h = EngineHarness::new();
    h.drain().await;
    let hour = TimeSpan::from_hours(1);
    h.github.override_times(PROBE_A_PATH, 1, move |github, _| Ok(primary_limit(github, github.reset_epoch(hour))));

    h.advance(tuning::PROBE_INTERVAL).await;

    // 等待 = reset − Date + RATE_LIMIT_RESET_MARGIN = 3605 秒（spec §6.4 第 1 列）。
    assert_eq!(banner_until(&h), Some(start() + tuning::PROBE_INTERVAL + TimeSpan::from_secs(3605)));
    assert_eq!(pause_capped_logs(&h), 0);
}

#[tokio::test]
async fn 剛好等於上限時不算超過_多一秒才限制並寫error_log() {
    for (seconds_over_limit, logged) in [(0, false), (1, true)] {
        let h = EngineHarness::new();
        h.drain().await;
        let reset_from_now =
            tuning::MAX_RATE_LIMIT_WAIT - tuning::RATE_LIMIT_RESET_MARGIN + TimeSpan::from_secs(seconds_over_limit);
        h.github.override_times(PROBE_A_PATH, 1, move |github, _| {
            Ok(primary_limit(github, github.reset_epoch(reset_from_now)))
        });

        h.advance(tuning::PROBE_INTERVAL).await;

        assert_eq!(banner_until(&h), Some(longest_pause_end()), "{seconds_over_limit}");
        assert_eq!(pause_capped_logs(&h) > 0, logged, "{seconds_over_limit}");
    }
}

#[tokio::test]
async fn _60秒內3個repo無法分類的403觸發全域暫停() {
    let names = ["octo-org/sample-app", "octo-org/sample-api", "octo-org/sample-web"];
    let h = EngineHarness::create(|h| {
        h.github.add_repo(repo(2003, names[1], Some(start() - days(2))));
        h.github.add_repo(repo(2004, names[2], Some(start() - days(2))));
    });
    h.drain().await;

    let message = "Although you appear to have the correct authorization credentials, the organization has enabled OAuth App \
                   access restrictions.";
    for name in names {
        h.github.override_error(&format!("/repos/{name}/actions/runs?per_page=30"), 403, message);
    }

    h.post_and_drain(EngineCommand::RefreshAll).await;
    let count = h.github.requests().len();

    assert_eq!(h.github.responses().iter().filter(|(_, status)| *status == 403).count(), 3);
    assert_eq!(banner_kind(&h), Some(BannerKind::SecondaryLimit));
    assert!(has_issue(&h, ConnectionIssue::RATE_LIMITED));
    assert!(h.error_log_text().contains("403"));
    assert!(problem_note(&h).contains("存取被拒"));

    h.advance(tuning::MIN_RATE_LIMIT_WAIT - SECOND).await;
    assert_eq!(h.github.requests().len(), count);
    h.advance(SECOND).await;
    assert!(h.github.requests().len() > count);
}

// ── 離線 ──────────────────────────────────────────────────────────

#[tokio::test]
async fn 連續3次網路錯誤轉離線並改用rate_limit探測() {
    let h = EngineHarness::new();
    go_offline(&h).await;

    assert!(h.last().offline);
    assert_eq!(banner_kind(&h), Some(BannerKind::Offline));
    assert_eq!(banner_text(&h).as_deref(), Some("離線 · 最後更新 10:00:00"));
    assert!(has_issue(&h, ConnectionIssue::OFFLINE));
    let count = h.github.requests().len();

    // 離線後只用 E10 探測，從 30 秒起倍增（spec §6.4）。
    h.advance(tuning::OFFLINE_PROBE_INITIAL - SECOND).await;
    assert_eq!(h.github.requests().len(), count);
    h.advance(SECOND).await;
    assert_eq!(h.github.requests().len(), count + 1);

    h.advance(tuning::OFFLINE_PROBE_INITIAL * 2.0 - SECOND).await;
    assert_eq!(h.github.requests().len(), count + 1);
    h.advance(SECOND).await;
    assert_eq!(h.github.requests().len(), count + 2);

    assert_eq!(requests_after(&h, count), ["/rate_limit"; 2]);
    assert!(h.last().offline);
}

#[tokio::test]
async fn 恢復後全量刷新() {
    let h = EngineHarness::new();
    go_offline(&h).await;
    let count = h.github.requests().len();

    h.github.set_network_down(false);
    h.advance(tuning::OFFLINE_PROBE_INITIAL).await;

    let after = requests_after(&h, count);
    assert_eq!(after[0], "/rate_limit");
    assert_contains_all(&after, &[PROBE_A_PATH, RUNS_PATH, PULLS_PATH]);
    assert!(!h.last().offline);
    assert_eq!(h.last().banner, None);
}

// ── 單一目標的錯誤與 repo 的變化 ──────────────────────────────────

#[tokio::test]
async fn E7回403只停PR追蹤E4照常() {
    let h = EngineHarness::create(|h| {
        let success = run(9001, 42, "completed", Some("success"), start() - minutes(30)).updated(start() - minutes(25));
        let failure = run(9010, 43, "completed", Some("failure"), start() - minutes(15))
            .updated(start() - minutes(10))
            .branch("feature/login")
            .sha(FEATURE_SHA)
            .event("pull_request")
            .pull_requests(&[17]);
        h.main.runs.lock().extend([success, failure]);
        h.main.pulls.lock().push(pull(17, "feature/login", FEATURE_SHA));
    });
    h.drain().await;

    // 開啟中 PR 的分支是追蹤鍵：它的失敗讓系統匣變紅。
    assert_eq!(h.last().summary.failing_count, 1);
    assert_eq!(h.github.count(PULLS_PATH), 1);

    h.github.override_path(PULLS_PATH, |github, _| {
        let headers = [("X-Accepted-GitHub-Permissions", "pull_requests=read")];
        Ok(github.error(403, "Resource not accessible by personal access token", &headers))
    });
    h.advance(tuning::PULL_LIST_TTL_ACTIVE).await;
    assert_eq!(h.github.count(PULLS_PATH), 2);

    // 只停 PR 追蹤：PR 鍵的狀態變成未知（不再算失敗），預設分支的成功照常亮綠燈，repo 仍在監看中。
    assert_eq!(h.last().summary.failing_count, 0);
    assert_eq!(h.last().summary.state, OverallState::Success);
    assert!(h.repo_row(REPO_ID).monitored);
    assert!(problem_note(&h).contains("缺少 Pull requests 權限或無法存取"));
    assert!(!has_issue(&h, ConnectionIssue::RATE_LIMITED));

    // E4 照常輪詢；E7 每 PERMISSION_RETRY_INTERVAL 才再試一次。
    let runs = h.github.count(RUNS_PATH);
    h.advance(tuning::QUIET_MAX).await;
    assert!(h.github.count(RUNS_PATH) > runs);
    assert_eq!(h.github.count(PULLS_PATH), 2);

    h.advance(tuning::PERMISSION_RETRY_INTERVAL - tuning::QUIET_MAX - SECOND).await;
    assert_eq!(h.github.count(PULLS_PATH), 2);
    h.advance(SECOND).await;
    assert_eq!(h.github.count(PULLS_PATH), 3);
}

#[tokio::test]
async fn repo回404後清單仍有則每小時重試() {
    let h = EngineHarness::create(arrange_success_a_day_ago);
    h.drain().await;
    h.github.override_error(RUNS_PATH, 404, "Not Found");
    let before = h.github.api_requests().len();

    h.post_and_drain(EngineCommand::RefreshAll).await;

    // 404 不立刻判定刪除，先重抓 repo 清單確認（spec §5.4）。
    let after = requests_after(&h, before);
    let position = |wanted: &str| after.iter().position(|path| path == wanted);
    assert!(position(RUNS_PATH).is_some());
    assert!(position(LIST_A_PATH) > position(RUNS_PATH));
    assert!(h.repo_row(REPO_ID).monitored);
    assert!(problem_note(&h).contains("Actions 端點回 404"));
    let runs = h.github.count(RUNS_PATH);

    let almost_due = tuning::NOT_FOUND_RETRY_INTERVAL - TimeSpan::from_secs(60);
    h.advance_in_steps(almost_due, TimeSpan::from_secs(600)).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);
    h.advance(TimeSpan::from_secs(60)).await;
    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
}

#[tokio::test]
async fn 連續兩輪清單不見才移除() {
    let h = EngineHarness::create(|h| {
        arrange_success_a_day_ago(h);
        let api = h.github.add_repo(repo(2003, "octo-org/sample-api", Some(start() - days(2))));
        api.runs
            .lock()
            .push(run(9101, 7, "completed", Some("success"), start() - days(1)).in_repo(2003, "octo-org/sample-api"));
    });
    h.drain().await;
    h.main.set_listed(false);

    h.advance(tuning::REPO_LIST_REFRESH).await;
    assert!(listed_repos(&h).contains(&REPO_ID));
    assert!(shown_runs(&h).contains(&9001));
    assert_eq!(h.cache.get_repo_states().unwrap()[&REPO_ID].missing_rounds, 1);

    h.advance(tuning::REPO_LIST_REFRESH).await;
    assert!(!listed_repos(&h).contains(&REPO_ID));
    assert!(!shown_runs(&h).contains(&9001));
    assert!(!h.cache.get_repos().unwrap().iter().any(|repo| repo.id == REPO_ID));
    assert!(shown_runs(&h).contains(&9101));

    let main_requests = count_prefix(&h, "/repos/octo-org/sample-app/");
    h.advance(tuning::QUIET_MAX).await;
    assert_eq!(count_prefix(&h, "/repos/octo-org/sample-app/"), main_requests);
}

#[tokio::test]
async fn 同id改名後用新名稱重組網址() {
    const NEW_NAME: &str = "octo-org/sample-app-renamed";
    const NEW_RUNS_PATH: &str = "/repos/octo-org/sample-app-renamed/actions/runs?per_page=30";
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().push(run(9001, 42, "in_progress", None, start() - minutes(1)).updated(start()));
    });
    h.drain().await;
    assert!(is_cached(&h, RUNS_PATH));
    let before = h.github.api_requests().len();

    h.github.rename(REPO_NAME, NEW_NAME);
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;

    // 舊網址回 301：照 Location 重送這一次，再重抓清單，用 id 對照出新名稱（spec §5.4）。
    let after = requests_after(&h, before);
    assert_eq!(after[..2], [RUNS_PATH, NEW_RUNS_PATH]);
    let listed = after.iter().position(|path| path == LIST_A_PATH).expect("the repo list is fetched again");
    assert!(after[listed..].iter().any(|path| path == NEW_RUNS_PATH));

    assert!(!is_cached(&h, RUNS_PATH));
    assert!(is_cached(&h, NEW_RUNS_PATH));
    assert_eq!(h.repo_row(REPO_ID).repo.full_name, NEW_NAME);
    assert_eq!(h.repo_row(REPO_ID).repo.html_url, format!("https://github.com/{NEW_NAME}"));
    assert_eq!(h.last().rows.iter().map(|row| row.repo.full_name.clone()).collect::<Vec<_>>(), [NEW_NAME]);
    assert_eq!(h.cache.get_repos().unwrap().iter().map(|repo| &repo.full_name).collect::<Vec<_>>(), [NEW_NAME]);

    let old_count = h.github.count(RUNS_PATH);
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(RUNS_PATH), old_count);
}

// ── 鎖定、睡眠 ────────────────────────────────────────────────────

#[tokio::test]
async fn 鎖定時間隔至少300秒解鎖後全量刷新並彙總通知() {
    let running = run(9001, 42, "in_progress", None, start() - minutes(1)).updated(start());
    let h = EngineHarness::create(|h| h.main.runs.lock().push(running.clone()));
    h.drain().await;

    h.engine().post(EngineCommand::SetLocked(true));
    assert_eq!(h.step().await, 0);
    let count = h.github.requests().len();

    let interval = tuning::ACTIVE_REPO_INTERVAL;
    h.advance_in_steps(tuning::LOCKED_MIN_INTERVAL - interval, interval).await;
    assert_eq!(h.github.requests().len(), count);

    complete(&running, "failure", h.clock.utc_now());
    h.advance(interval).await;
    assert!(h.github.requests().len() > count);
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;
    assert!(h.toasts().is_empty());

    let before_unlock = h.github.api_requests().len();
    h.post_and_drain(EngineCommand::SetLocked(false)).await;

    assert_contains_all(&requests_after(&h, before_unlock), &[PROBE_A_PATH, RUNS_PATH, PULLS_PATH]);
    let toasts = toast_titles(&h);
    assert_eq!(toasts.len(), 1);
    assert!(toasts[0].starts_with("鎖定期間的變化"), "{}", toasts[0]);
}

#[tokio::test]
async fn 單調時鐘跳超過120秒視為喚醒() {
    let h = EngineHarness::create(arrange_success_a_day_ago);
    h.drain().await;
    let pulls = h.github.count(PULLS_PATH);

    h.engine().tick();
    h.clock.advance(tuning::SLEEP_GAP_THRESHOLD - SECOND);
    h.engine().tick();
    h.drain().await;
    assert_eq!(h.github.count(PULLS_PATH), pulls);

    h.clock.advance(tuning::SLEEP_GAP_THRESHOLD + SECOND);
    h.engine().tick();
    h.drain().await;

    // PR 清單平常 30 分鐘才查一次；喚醒後的全量刷新讓它立即重查（spec §6.5、§6.6）。
    assert_eq!(h.github.count(PULLS_PATH), pulls + 1);
}

// ── E6、靜音、標記 ────────────────────────────────────────────────

#[tokio::test]
async fn 不在第一頁的進行中run用E6以安靜間隔追蹤() {
    const DETAIL_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9100";
    let stuck = stuck_feature_run();
    let h = EngineHarness::create(|h| h.main.runs.lock().push(stuck.clone()));
    h.drain().await;

    // 這筆 run 被擠出第 1 頁，但本地仍顯示進行中。
    h.main.runs.lock().clear();
    h.main.older_runs.lock().push(stuck.clone());
    let step = tuning::ACTIVE_REPO_INTERVAL;
    h.advance(step).await;
    assert_eq!(h.github.count(DETAIL_PATH), 0);
    assert!(shown_runs(&h).contains(&9100));

    h.advance_in_steps(tuning::QUIET_MAX - step, step).await;
    assert_eq!(h.github.count(DETAIL_PATH), 0);
    h.advance(step).await;
    assert_eq!(h.github.count(DETAIL_PATH), 1);

    h.advance_in_steps(tuning::QUIET_MAX - step, step).await;
    assert_eq!(h.github.count(DETAIL_PATH), 1);
    h.advance(step).await;
    assert_eq!(h.github.count(DETAIL_PATH), 2);

    // 完成後就不再用 E6 追蹤。
    complete(&stuck, "success", h.clock.utc_now());
    h.advance(tuning::QUIET_MAX).await;
    assert_eq!(h.github.count(DETAIL_PATH), 3);
    h.advance(tuning::QUIET_MAX * 2.0).await;
    assert_eq!(h.github.count(DETAIL_PATH), 3);
    assert!(!shown_runs(&h).contains(&9100));
}

#[tokio::test]
async fn 靜音後從清單與計數移除() {
    let h = EngineHarness::create(|h| {
        let created = start() - TimeSpan::from_hours(2);
        let failure = run(9001, 42, "completed", Some("failure"), created).updated(start() - TimeSpan::from_hours(1));
        h.main.runs.lock().push(failure);
    });
    h.drain().await;
    assert_eq!(h.last().summary.failing_count, 1);
    assert!(shown_runs(&h).contains(&9001));

    h.engine().post(EngineCommand::SetOverride { repo_id: REPO_ID, value: MUTED });
    h.step().await;

    assert!(h.last().rows.is_empty());
    assert_eq!(h.last().summary.failing_count, 0);
    assert_eq!(h.last().summary.state, OverallState::NoData);
    let row = h.repo_row(REPO_ID);
    assert!(!row.monitored);
    assert_eq!(row.reason, SkipReason::Muted);
    assert!(row.override_.muted);
    assert!(h.cache.get_overrides().unwrap()[&REPO_ID].muted);

    let repo_requests = count_prefix(&h, "/repos/");
    h.advance(tuning::QUIET_MAX * 2.0).await;
    assert_eq!(count_prefix(&h, "/repos/"), repo_requests);
}

#[tokio::test]
async fn 取消靜音後以操作時間為界線() {
    let h = EngineHarness::create(|h| h.cache.set_override(REPO_ID, MUTED).unwrap());
    h.drain().await;
    assert_eq!(count_prefix(&h, "/repos/"), 0);

    // 靜音期間（啟動之後）完成的失敗。
    let muted_failure = run(9001, 42, "completed", Some("failure"), start() + minutes(3)).updated(start() + minutes(5));
    h.main.runs.lock().push(muted_failure);
    h.advance(minutes(10)).await;

    h.post_and_drain(EngineCommand::SetOverride { repo_id: REPO_ID, value: RepoOverride::NONE }).await;
    assert!(h.github.count(RUNS_PATH) > 0);
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;
    assert!(h.toasts().is_empty());
    assert!(h.cache.contains(9001, 1, "failure").unwrap());

    // 取消靜音之後才完成的失敗照常通知。
    let unmuted_at = start() + minutes(10);
    let new_failure = run(9002, 43, "completed", Some("failure"), unmuted_at + TimeSpan::from_secs(30))
        .updated(unmuted_at + minutes(1));
    h.main.runs.lock().insert(0, new_failure);
    h.advance(minutes(1)).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), ["失敗：octo-org/sample-app · CI #43"]);
}

// ── 使用者操作 ────────────────────────────────────────────────────

const JOBS_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9001/jobs?filter=latest&per_page=100";

#[tokio::test]
async fn 複製失敗log只取failure與timed_out的job並截尾() {
    let h = EngineHarness::create(|h| {
        arrange_failure_before_start(h);
        let jobs = vec![
            job(7001, "build", Some("failure")),
            job(7002, "lint", Some("success")),
            job(7003, "test", Some("timed_out")),
            job(7004, "deploy", Some("cancelled")),
        ];
        h.main.jobs.lock().insert(9001, jobs);
        h.main.logs.lock().extend([
            (7001, log_lines("build", 300)),
            (7002, log_lines("lint", 10)),
            (7003, log_lines("test", 300)),
            (7004, log_lines("deploy", 10)),
        ]);
    });
    h.drain().await;
    let before = h.github.api_requests().len();

    let result = h.engine().copy_failed_log(REPO_ID, 9001, &Cancel::none()).await.unwrap();

    assert!(result.success, "{}", result.message);
    let text = result.text.unwrap();
    let lines: Vec<&str> = text.split('\n').collect();
    let count = |prefix: &str| lines.iter().filter(|line| line.starts_with(prefix)).count();
    let tail_lines = h.settings().log_tail_lines as usize;
    assert_eq!(lines[0], "=== build（失敗）===");
    assert_eq!(count("build line "), tail_lines);
    assert!(lines.contains(&"build line 300"));
    assert!(lines.contains(&"build line 101"));
    assert!(!lines.contains(&"build line 100"));
    assert!(lines.contains(&"=== test（失敗（逾時））==="));
    assert_eq!(count("test line "), tail_lines);
    assert_eq!(count("lint") + count("deploy"), 0);
    assert!(!text.contains(LOG_SIGNATURE));

    assert_eq!(
        requests_after(&h, before),
        [
            JOBS_PATH,
            "/repos/octo-org/sample-app/actions/jobs/7001/logs",
            "/repos/octo-org/sample-app/actions/jobs/7003/logs",
        ]
    );
}

#[tokio::test]
async fn E9的版本錯誤只顯示訊息不停止輪詢() {
    let h = EngineHarness::create(|h| {
        arrange_failure_before_start(h);
        h.main.jobs.lock().insert(9001, vec![job(7001, "build", Some("failure"))]);
        h.main.logs.lock().insert(7001, log_lines("build", 5));
        let path = "/repos/octo-org/sample-app/actions/jobs/7001/logs";
        h.github.override_error(path, 410, "This API version is no longer supported.");
    });
    h.drain().await;

    let result = h.engine().copy_failed_log(REPO_ID, 9001, &Cancel::none()).await.unwrap();
    assert!(!result.success);
    assert!(result.message.contains("拿不到這個 job 的 log（狀態碼 410）"), "{}", result.message);

    // 使用者操作的 E9 錯誤不進全域流程：沒有版本錯誤橫幅，輪詢照常。
    h.step().await;
    assert_ne!(banner_kind(&h), Some(BannerKind::VersionError));
    assert!(!has_issue(&h, ConnectionIssue::VERSION_ERROR));
    let count = h.github.api_requests().len();
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_contains_all(&requests_after(&h, count), &[PROBE_A_PATH]);
}

#[tokio::test]
async fn 使用者操作與輪詢共用節流器() {
    let h = EngineHarness::create(arrange_failure_before_start);

    // 同一刻把每分鐘上限用完。
    h.fill_request_window().await;
    assert_eq!(h.github.requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);

    let copy = copy_in_background(&h);
    settle().await;
    assert!(!copy.is_finished());
    assert_eq!(h.step().await, 0);
    assert_eq!(h.github.requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);

    // 視窗空出來、但使用者操作的計時器還沒觸發：輪詢讓路給排隊中的使用者操作（spec §6.3 第 1 級）。
    h.clock.set_utc_now(h.clock.utc_now() + tuning::REQUEST_WINDOW);
    h.clock.advance_monotonic(tuning::REQUEST_WINDOW);
    assert_eq!(h.step().await, 0);
    assert_eq!(h.github.requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);

    h.advance_clock(TimeSpan::ZERO).await;
    assert!(copy.is_finished());
    let result = copy.await.unwrap().unwrap();

    assert_eq!(result.message, "這次 run 沒有失敗的 job log 可複製");
    assert_eq!(h.github.api_requests()[tuning::MAX_REQUESTS_PER_MINUTE], JOBS_PATH);

    // 使用者操作送完，輪詢接著送。
    assert_eq!(h.step().await, 1);
}

#[tokio::test]
async fn 檢查連線顯示看得到的repo數與私有數() {
    let h = EngineHarness::create(|h| {
        let notes = repo(2005, "alice/private-notes", Some(start() - days(200)));
        h.github.add_repo(notes.owner(fake_data::MY_ID, "User").private());
        h.github.add_collaborated_repo(repo(2006, "carol/shared-tool", Some(start() - days(3))).owner(4001, "User"));
    });
    h.drain().await;

    let result = h.engine().check_connection(&Cancel::none()).await.unwrap();

    assert!(result.ok, "{}", result.message);
    assert_eq!(result.login.as_deref(), Some(fake_data::MY_LOGIN));
    assert_eq!((result.visible_repos, result.private_repos), (3, 1));
    assert_eq!(result.message, "看得到 3 個 repo（其中私有 1 個）");
}

// ── 迴圈的健壯性 ──────────────────────────────────────────────────

#[tokio::test]
async fn 迴圈內的例外寫入error_log且迴圈繼續() {
    let h = EngineHarness::create(arrange_success_a_day_ago);
    h.drain().await;
    h.github.override_times(PULLS_PATH, 1, |_, _| panic!("測試注入的例外"));

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert!(h.error_log_text().contains("測試注入的例外"));
    assert_eq!(banner_kind(&h), Some(BannerKind::UnexpectedError));
    assert_eq!(banner_text(&h).as_deref(), Some("發生未預期的錯誤，已記錄到 error.log。"));

    // 迴圈沒有停：之後的輪詢照常送出。
    let count = h.github.api_requests().len();
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_contains_all(&requests_after(&h, count), &[PROBE_A_PATH]);
}

#[tokio::test]
async fn 快照事件處理丟例外不影響迴圈() {
    let received = Arc::new(AtomicI32::new(0));
    let h = EngineHarness::create(arrange_success_a_day_ago);
    h.engine().on_snapshot(|_| panic!("快照事件處理失敗"));
    let counter = Arc::clone(&received);
    h.engine().on_snapshot(move |_| {
        counter.fetch_add(1, Ordering::Relaxed);
    });
    h.engine().on_toast(|_| panic!("提示事件處理失敗"));

    let sent = h.drain().await;

    assert_eq!(sent, 6);
    assert!(received.load(Ordering::Relaxed) >= sent);
    assert!(h.error_log_text().contains("快照事件處理失敗"));
    let count = h.github.api_requests().len();
    h.advance(tuning::PROBE_INTERVAL).await;
    assert!(h.github.api_requests().len() > count);
}

#[tokio::test]
async fn DisposeAsync停止迴圈() {
    let h = EngineHarness::create(arrange_success_a_day_ago);
    let engine = h.engine();

    engine.start(&Cancel::none()).await.unwrap();
    settle().await;
    assert_eq!(h.github.count(PULLS_PATH), 1);

    // 迴圈閒置時，指令會把它喚醒。
    assert_eq!(h.github.count(PROBE_A_PATH), 0);
    engine.post(EngineCommand::RefreshAll);
    settle().await;
    assert_eq!(h.github.count(PROBE_A_PATH), 1);

    engine.dispose().await;
    let count = h.github.requests().len();

    engine.post(EngineCommand::RefreshAll);
    engine.tick();
    h.advance_clock(TimeSpan::from_hours(1)).await;
    engine.tick();
    settle().await;

    assert_eq!(h.github.requests().len(), count);
    assert!(matches!(engine.run_once(&Cancel::none()).await, Err(CoreError::Disposed)));
}

#[tokio::test]
async fn api_log與快照都不含token() {
    let h = EngineHarness::create(|h| {
        h.tokens.returns(&other_fake_token());
        h.github.override_times("/user", 1, |github, _| Ok(github.error(401, "Bad credentials", &[])));
        h.github.override_times(PULLS_PATH, 1, |_, _| panic!("Authorization: Bearer {}", other_fake_token()));
        arrange_failure_before_start(h);
        h.main.jobs.lock().insert(9001, vec![job(7001, "build", Some("failure"))]);
        h.main.logs.lock().insert(7001, log_lines("build", 5));
    });

    h.drain().await;
    let copy = h.engine().copy_failed_log(REPO_ID, 9001, &Cancel::none()).await.unwrap();
    assert!(copy.success, "{}", copy.message);
    h.step().await;

    let api_log = h.api_log_text();
    let error_log = h.error_log_text();
    assert!(api_log.contains("401"));
    assert!(api_log.contains(&format!("{LOG_HOST}/jobs/7001?***")));
    assert!(error_log.contains(PANIC_TYPE));

    let snapshots = format!("{:?}", h.snapshots());
    let toasts = format!("{:?}", h.toasts());
    let other = other_fake_token();
    for secret in [FAKE_TOKEN, other.as_str(), LOG_SIGNATURE] {
        for text in [&api_log, &error_log, &snapshots, &toasts] {
            assert!(!text.contains(secret));
        }
    }
}

// ── 輔助 ──────────────────────────────────────────────────────────

const MUTED: RepoOverride = RepoOverride { muted: true, force_included: false };

/// 預設分支在一天前成功：安靜間隔是上限。
fn arrange_success_a_day_ago(h: &EngineHarness) {
    h.main.runs.lock().push(run(9001, 42, "completed", Some("success"), start() - days(1)));
}

/// 預設分支在啟動之前失敗。
fn arrange_failure_before_start(h: &EngineHarness) {
    let created = start() - minutes(30);
    h.main.runs.lock().push(run(9001, 42, "completed", Some("failure"), created).updated(start() - minutes(20)));
}

/// 暖機後網路中斷：全量刷新的 3 個請求都是連線層錯誤，轉成離線。
async fn go_offline(h: &EngineHarness) {
    h.drain().await;
    let before = h.github.requests().len();
    h.github.set_network_down(true);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.github.requests().len() - before, tuning::OFFLINE_THRESHOLD as usize);
}

/// App 呼叫使用者操作的樣子：和輪詢同時進行的另一條工作。
fn copy_in_background(h: &EngineHarness) -> JoinHandle<iigy_core::Result<CopyLogResult>> {
    let engine = h.engine();
    tokio::spawn(async move { engine.copy_failed_log(REPO_ID, 9001, &Cancel::none()).await })
}

fn primary_limit(github: &FakeGitHub, reset_epoch: i64) -> Reply {
    let reset = reset_epoch.to_string();
    let headers = [("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", reset.as_str())];
    github.error(403, "API rate limit exceeded", &headers)
}

fn secondary_limit(github: &FakeGitHub, retry_after: &str) -> Reply {
    let message = "You have exceeded a secondary rate limit. Please wait a few minutes before you try again.";
    github.error(403, message, &[("retry-after", retry_after)])
}

/// 探測在第一個探測間隔收到異常大的限流時，暫停最晚到這時。
fn longest_pause_end() -> DateTimeOffset {
    start() + tuning::PROBE_INTERVAL + tuning::MAX_RATE_LIMIT_WAIT
}

fn pause_capped_logs(h: &EngineHarness) -> usize {
    h.error_log_text().matches(PAUSE_CAPPED_LOG_MARKER).count()
}

fn banner_kind(h: &EngineHarness) -> Option<BannerKind> {
    h.last().banner.as_ref().map(|banner| banner.kind)
}

fn banner_text(h: &EngineHarness) -> Option<String> {
    h.last().banner.as_ref().map(|banner| banner.text.clone())
}

fn banner_until(h: &EngineHarness) -> Option<DateTimeOffset> {
    h.last().banner.as_ref().and_then(|banner| banner.until)
}

fn has_issue(h: &EngineHarness, issue: ConnectionIssue) -> bool {
    h.last().summary.issues.contains(issue)
}

fn problem_note(h: &EngineHarness) -> String {
    h.repo_row(REPO_ID).problem_note.unwrap_or_default()
}

fn toast_titles(h: &EngineHarness) -> Vec<String> {
    h.toasts().into_iter().map(|toast| toast.title).collect()
}

fn shown_runs(h: &EngineHarness) -> Vec<i64> {
    h.last().rows.iter().map(|row| row.run.id).collect()
}

fn listed_repos(h: &EngineHarness) -> Vec<i64> {
    h.last().repos.iter().map(|row| row.repo.id).collect()
}

/// 前 `count` 個之後送出的請求。
fn requests_after(h: &EngineHarness, count: usize) -> Vec<String> {
    h.github.api_requests().split_off(count)
}

fn count_prefix(h: &EngineHarness, prefix: &str) -> usize {
    h.github.api_requests().iter().filter(|path| path.starts_with(prefix)).count()
}

#[track_caller]
fn assert_contains_all(requests: &[String], wanted: &[&str]) {
    for path in wanted {
        assert!(requests.iter().any(|request| request == path), "{path} is not in {requests:?}");
    }
}

fn last_status(h: &EngineHarness, path: &str) -> u16 {
    h.github.responses().into_iter().rfind(|(responded, _)| responded == path).expect("a response").1
}

fn cached_etag(h: &EngineHarness, path: &str) -> Option<String> {
    h.cache.get(&format!("{API_BASE}{path}")).unwrap().and_then(|entry| entry.etag)
}

fn is_cached(h: &EngineHarness, path: &str) -> bool {
    h.cache.get(&format!("{API_BASE}{path}")).unwrap().is_some()
}
