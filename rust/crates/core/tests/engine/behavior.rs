//! 計畫列出的整合測試以外，其他 spec 行為的整合測試（MonitorEngineBehaviorTests.cs）：重啟、標記、暫停、5xx、版本、stale repo、設定變更。
//! 測試名稱沿用 C# 版的中文方法名。
#![allow(non_snake_case)]

use std::collections::BTreeMap;

use iigy_core::auth::AuthStatus;
use iigy_core::discovery::SkipReason;
use iigy_core::engine::{BannerKind, EngineCommand, LoadingProgress};
use iigy_core::models::{ConnectionIssue, OverallState, RefreshMode, RepoCategory, RepoOverride};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::engine_harness::{
    LIST_A_PATH, PROBE_A_PATH, PULLS_PATH, RUNS_PATH, SEED_PATH, WORKFLOWS_PATH, other_fake_token, start,
};
use iigy_test_support::fake_data::{FEATURE_SHA, Item, MY_ID, REPO_ID, REPO_NAME, complete, pull, repo, run};
use iigy_test_support::fake_github::API_BASE;
use iigy_test_support::{EngineHarness, Reply};
use serde_json::{Value, json};

const SECOND: TimeSpan = TimeSpan::from_secs(1);

const LIST_B_PATH: &str = "/user/repos?affiliation=collaborator&per_page=100";

/// 清單 A 的第 2 頁。
const SECOND_PAGE: &str = "/user/repos?affiliation=owner,organization_member&per_page=100&page=2";

fn minutes(count: i64) -> TimeSpan {
    TimeSpan::from_mins(count)
}

fn hours(count: i64) -> TimeSpan {
    TimeSpan::from_hours(count)
}

fn days(count: i64) -> TimeSpan {
    TimeSpan::from_days(count)
}

#[tokio::test]
async fn 重啟後先發布快取快照且不重發通知() {
    let running = run(9001, 42, "in_progress", None, start() - minutes(1)).updated(start());
    let h = EngineHarness::create(|h| h.main.runs.lock().push(running.clone()));
    h.drain().await;
    h.advance(TimeSpan::from_secs(10)).await;
    complete(&running, "failure", h.clock.utc_now());
    h.advance(TimeSpan::from_secs(5)).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;
    assert_eq!(h.toasts().len(), 1);

    h.advance(minutes(10)).await;
    h.restart().await;
    let requests = h.github.requests().len();
    let snapshots = h.snapshots().len();

    // 第一步先讀 DB 發布快取快照（spec §3.1），之後才送 E1。
    h.step().await;
    let cached = h.snapshots()[snapshots].clone();
    assert_eq!(cached.rows.iter().map(|row| row.run.id).collect::<Vec<_>>(), [9001]);
    assert_eq!(cached.summary.failing_count, 1);
    assert_eq!(h.github.requests().len(), requests + 1);

    h.drain().await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;
    assert_eq!(h.toasts().len(), 1);
    let responses = h.github.responses();
    assert_eq!(responses.iter().rfind(|(path, _)| path == RUNS_PATH), Some(&(RUNS_PATH.to_owned(), 304)));
}

#[tokio::test]
async fn 抓完一輪repo清單後快照標示清單已抓過即使一個repo都沒有() {
    // 看得到 0 個 repo 的帳號：主畫面要靠這個旗標分辨「還在載入」與「真的沒有資料」（spec §10.11）。
    let h = EngineHarness::create(|h| h.github.change_owned(Vec::clear));

    h.step().await;
    assert!(!h.last().repo_list_fetched);

    h.drain().await;
    assert!(h.last().repo_list_fetched);
    assert!(h.last().repos.is_empty());
    assert_eq!(h.last().loading, LoadingProgress { completed: 0, total: 0 });
}

#[tokio::test]
async fn 結束時還在佇列裡的靜音與完成時通知我照樣寫進資料庫() {
    // 剛按了靜音或「完成時通知我」就結束程式：迴圈來不及處理，使用者的選擇也不能遺失。
    let h = EngineHarness::create(|h| {
        let running = run(9001, 42, "in_progress", None, start() - minutes(1)).updated(start());
        let done = run(9002, 41, "completed", Some("success"), start() - minutes(30)).updated(start() - minutes(20));
        h.main.runs.lock().extend([running, done]);
    });
    h.drain().await;

    let muted = RepoOverride { muted: true, force_included: false };
    h.engine().post(EngineCommand::SetOverride { repo_id: REPO_ID, value: muted });
    h.engine().post(EngineCommand::SetWatched { run_id: 9001, watched: true });
    h.engine().post(EngineCommand::SetWatched { run_id: 9002, watched: true });
    h.engine().dispose().await;

    assert_eq!(h.cache.get_overrides().unwrap()[&REPO_ID], muted);
    assert!(h.cache.get_watched().unwrap().contains(&9001));

    // 已經完成的 run 照平常的規則不接受標記，結束時也不寫（不會留下永遠清不掉的標記）。
    assert!(!h.cache.get_watched().unwrap().contains(&9002));
}

#[tokio::test]
async fn 開啟repo管理頁時抓一次清單B並列出協作repo() {
    // spec §5.1：沒開「包含協作 repo」時，開啟 repo 管理頁仍要抓一次清單 B，才能列出所有看得到的 repo（§11.1）。
    let h = EngineHarness::create(|h| {
        h.github.add_collaborated_repo(shared_tool());
    });
    h.drain().await;
    assert_eq!(h.github.count(LIST_B_PATH), 0);
    assert!(!is_listed(&h, 2006));

    h.post_and_drain(EngineCommand::RepoManagerOpened).await;

    assert_eq!(h.github.count(LIST_B_PATH), 1);
    let shared = h.repo_row(2006);
    assert_eq!(shared.repo.category, RepoCategory::Collaborator);
    assert!(!shared.monitored);
    assert_eq!(shared.reason, SkipReason::Collaborator);
    assert!(shared.can_force_include);

    // 只抓一次：之後的定期完整重抓不再帶清單 B，而且協作 repo 不會因此被當成消失。
    h.advance(tuning::REPO_LIST_REFRESH + minutes(1)).await;
    h.advance(tuning::REPO_LIST_REFRESH + minutes(1)).await;
    assert_eq!(h.github.count(LIST_B_PATH), 1);
    assert!(is_listed(&h, 2006));
}

#[tokio::test]
async fn 完整重抓進行中開啟repo管理頁時同一輪接著抓清單B() {
    let h = EngineHarness::create(|h| {
        h.github.add_collaborated_repo(shared_tool());
    });

    // 送出第一個請求（E1）之前就開啟 repo 管理頁：啟動時的完整重抓還沒開始，指令要在它開始時帶上清單 B。
    h.post_and_drain(EngineCommand::RepoManagerOpened).await;

    assert_eq!(h.github.count(LIST_B_PATH), 1);
    assert!(is_listed(&h, 2006));
}

#[tokio::test]
async fn 重啟後要重新抓完一輪repo清單才標示清單已抓過() {
    let h = EngineHarness::create(|h| h.github.change_owned(Vec::clear));
    h.drain().await;
    assert!(h.last().repo_list_fetched);

    h.restart().await;
    h.step().await;
    assert!(!h.last().repo_list_fetched);

    h.drain().await;
    assert!(h.last().repo_list_fetched);
}

#[tokio::test]
async fn 多頁repo清單的每一頁權限都寫進資料庫() {
    // 清單 A 有兩頁：第 1 頁的 sample-app 能寫、第 2 頁的 sample-api 不能寫（第二階段 spec §4.1）。
    // 假 GitHub 的探測看不到 sample-api、也不帶 permissions，所以兩個值都只能來自完整重抓的分頁。
    let h = EngineHarness::create(|h| {
        h.github.add_repo(sample_api()).set_listed(false);
        h.github.override_path(LIST_A_PATH, |_, _| {
            Ok(repo_list_page(Some(SECOND_PAGE), &[repo(REPO_ID, REPO_NAME, Some(start() - days(2))).push(true)]))
        });
        h.github.override_path(SECOND_PAGE, |_, _| Ok(repo_list_page(None, &[sample_api().push(false)])));
    });

    h.drain().await;

    assert_eq!(h.github.count(SECOND_PAGE), 1);
    assert!(is_listed(&h, 2003));
    assert_eq!(permissions(&h), BTreeMap::from([(REPO_ID, true), (2003, false)]));
}

#[tokio::test]
async fn 同一輪重複出現的repo沒有permissions時不蓋掉已讀到的值() {
    // 分頁途中排序變動，同一個 repo 在第 2 頁又出現一次、這次沒有 permissions：不確定，不蓋掉第 1 頁讀到的值。
    let h = EngineHarness::create(|h| {
        let main = || repo(REPO_ID, REPO_NAME, Some(start() - days(2)));
        h.github.override_path(LIST_A_PATH, move |_, _| Ok(repo_list_page(Some(SECOND_PAGE), &[main().push(true)])));
        h.github.override_path(SECOND_PAGE, move |_, _| Ok(repo_list_page(None, &[main()])));
    });

    h.drain().await;

    assert_eq!(h.github.count(SECOND_PAGE), 1);
    assert_eq!(permissions(&h), BTreeMap::from([(REPO_ID, true)]));
}

#[tokio::test]
async fn push探測回應的權限也寫進資料庫() {
    let h = EngineHarness::new();
    h.drain().await;
    assert!(permissions(&h).is_empty());

    // 之後的回應才帶 permissions：完整重抓要一小時後，這個值只能來自探測（第二階段 spec §4.1）。
    h.main.repo.set("permissions", json!({ "push": false }));
    h.advance(tuning::PROBE_INTERVAL).await;

    assert_eq!(h.github.count(LIST_A_PATH), 1);
    assert!(h.github.responses().contains(&(PROBE_A_PATH.to_owned(), 200)));
    assert_eq!(permissions(&h), BTreeMap::from([(REPO_ID, false)]));
}

#[tokio::test]
async fn 標記完成時通知我的run完成後通知並取消標記() {
    // 別人在功能分支上的 run：不在追蹤範圍，也不是我觸發的，只有 N3 會通知。
    let running = run(9001, 42, "in_progress", None, start() - minutes(1))
        .updated(start())
        .branch("feature/x")
        .sha(FEATURE_SHA)
        .actor(4001, "carol");
    let h = EngineHarness::create(|h| h.main.runs.lock().push(running.clone()));
    h.drain().await;

    h.engine().post(EngineCommand::SetWatched { run_id: 9001, watched: true });
    h.step().await;
    assert!(h.last().watched_run_ids.contains(&9001));
    assert!(h.cache.get_watched().unwrap().contains(&9001));

    complete(&running, "cancelled", h.clock.utc_now());
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    let toasts = h.toasts();
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts[0].title, "取消：octo-org/sample-app · CI #42");
    assert!(h.last().watched_run_ids.is_empty());
    assert!(h.cache.get_watched().unwrap().is_empty());
}

#[tokio::test]
async fn 暫停自動更新時不排週期性輪詢但F5仍刷新一次() {
    let h = EngineHarness::create(arrange_paused);
    h.drain().await;
    assert_eq!(h.github.api_requests(), ["/user", "/rate_limit"]);

    h.advance(hours(2)).await;
    assert_eq!(h.github.api_requests().len(), 2);
    assert_eq!(h.last().refresh_mode, RefreshMode::Paused);

    // F5：探測找到 repo、查 workflow 清單，接著送 runs 與 PR，按一次就刷新完（spec §6.2、§6.6）。
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.github.count(RUNS_PATH), 1);
    assert_eq!(h.github.count(PULLS_PATH), 1);
    assert_eq!(h.last().loading, LoadingProgress { completed: 1, total: 1 });
    assert_eq!(h.last().summary.state, OverallState::Success);

    let count = h.github.api_requests().len();
    h.advance(hours(2)).await;
    assert_eq!(h.github.api_requests().len(), count);

    // 恢復自動更新：立即全量刷新並排回週期性輪詢。
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;
    assert_eq!(h.github.count(RUNS_PATH), 2);
    h.advance(tuning::QUIET_MAX).await;
    assert_eq!(h.github.count(RUNS_PATH), 3);
}

#[tokio::test]
async fn 固定刷新秒數取代安靜間隔() {
    let h = EngineHarness::create(arrange_success_a_day_ago);
    h.drain().await;

    h.engine().post(EngineCommand::SetRefreshMode(RefreshMode::Seconds30));
    h.step().await;
    let runs = h.github.count(RUNS_PATH);

    // 安靜公式是 300 秒；固定 30 秒時 30 秒後就再輪詢（spec §6.2）。
    h.advance(TimeSpan::from_secs(30)).await;
    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
}

#[tokio::test]
async fn 回應帶x_poll_interval時下次間隔不短於它() {
    let h = EngineHarness::create(arrange_running);
    h.drain().await;
    h.github.add_header(RUNS_PATH, "x-poll-interval", "60");

    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    let runs = h.github.count(RUNS_PATH);

    // 進行中本來 15 秒一次；回應要求 60 秒，就取 max(15, 60)（spec §4.1）。
    h.advance_in_steps(TimeSpan::from_secs(59), tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);
    h.advance(SECOND).await;
    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
}

#[tokio::test]
async fn 連續3個5xx加角標與橫幅且該目標退避() {
    let h = EngineHarness::create(arrange_success_a_day_ago);
    h.drain().await;
    for path in [PROBE_A_PATH, RUNS_PATH, PULLS_PATH] {
        h.github.override_error(path, 502, "Server Error");
    }

    h.post_and_drain(EngineCommand::RefreshAll).await;

    let banner = h.last().banner.clone().expect("a banner");
    assert_eq!(banner.kind, BannerKind::ServerErrors);
    assert_eq!(banner.text, "GitHub 回應異常 · 最後更新 10:00");
    assert!(h.last().summary.issues.contains(ConnectionIssue::SERVER_ERRORS));
    assert!(h.error_log_text().contains("ServerError"));

    // runs 的正常間隔是 300 秒；5xx 後退避成 min(300 × 2, REPO_ERROR_BACKOFF_MAX) = 600 秒（spec §6.4）。
    let runs = h.github.count(RUNS_PATH);
    h.advance(tuning::QUIET_MAX).await;
    assert_eq!(h.github.count(RUNS_PATH), runs);
    h.advance(tuning::REPO_ERROR_BACKOFF_MAX - tuning::QUIET_MAX).await;
    assert_eq!(h.github.count(RUNS_PATH), runs + 1);

    for path in [PROBE_A_PATH, RUNS_PATH, PULLS_PATH] {
        h.github.remove_overrides(path);
    }

    // 探測已退避到 REPO_ERROR_BACKOFF_MAX 以內，下一個回應不是 5xx 就清掉角標。
    h.advance(tuning::REPO_ERROR_BACKOFF_MAX).await;
    assert_eq!(h.last().banner, None);
    assert!(!h.last().summary.issues.contains(ConnectionIssue::SERVER_ERRORS));
}

#[tokio::test]
async fn 版本錯誤停止所有輪詢() {
    let h = EngineHarness::new();
    h.drain().await;
    h.github.override_error(PROBE_A_PATH, 410, "API version is no longer supported.");

    h.advance(tuning::PROBE_INTERVAL).await;
    let count = h.github.requests().len();
    assert_eq!(h.last().banner.as_ref().map(|banner| banner.kind), Some(BannerKind::VersionError));
    assert!(h.last().summary.issues.contains(ConnectionIssue::VERSION_ERROR));
    assert_eq!(h.last().tray_issue_line.as_deref(), Some("需要更新程式"));

    h.engine().post(EngineCommand::RefreshAll);
    h.advance(hours(2)).await;
    assert_eq!(h.github.requests().len(), count);
}

#[tokio::test]
async fn stale_repo第一次看到時檢查一次有90天內的run就監看() {
    const DORMANT: &str = "octo-org/sample-dormant";
    let h = EngineHarness::create(|h| {
        h.arrange_stale_repo_with_recent_run();
        let dormant = h.github.add_repo(repo(2008, DORMANT, Some(start() - days(200))));
        dormant
            .runs
            .lock()
            .push(run(9301, 1, "completed", Some("success"), start() - days(200)).in_repo(2008, DORMANT));
    });
    h.drain().await;

    // Q7：E3 有 workflow 再用 E4（同主要輪詢的網址），本地有 90 天內的 run 就當成有紀錄並監看。
    assert!(h.github.count("/repos/octo-org/sample-old/actions/workflows?per_page=100") > 0);
    assert!(h.github.count("/repos/octo-org/sample-old/actions/runs?per_page=30") > 0);
    assert!(h.repo_row(2007).monitored);
    assert!(is_shown(&h, 9201));

    assert!(!h.repo_row(2008).monitored);
    assert_eq!(h.repo_row(2008).reason, SkipReason::Stale);
    assert!(!is_shown(&h, 9301));
    let dormant_requests =
        || h.github.api_requests().iter().filter(|path| path.starts_with("/repos/octo-org/sample-dormant/")).count();
    assert_eq!(dormant_requests(), 2);

    // 只做一次：之後不再輪詢被第 6 條略過的 repo。
    h.advance(hours(2)).await;
    assert_eq!(dormant_requests(), 2);
}

#[tokio::test]
async fn 超過1小時沒有成功回應的repo列入無法更新() {
    let h = EngineHarness::create(arrange_running);
    h.drain().await;
    for path in [RUNS_PATH, PULLS_PATH, WORKFLOWS_PATH, SEED_PATH] {
        h.github.override_path(path, |github, _| {
            let headers = [("X-Accepted-GitHub-Permissions", "actions=read")];
            Ok(github.error(403, "Resource not accessible by integration", &headers))
        });
    }

    h.post_and_drain(EngineCommand::RefreshAll).await;
    let note = h.repo_row(REPO_ID).problem_note.unwrap_or_default();
    assert!(note.contains("權限不足，需要 actions=read"), "{note}");
    assert_eq!(h.last().summary.pending_count, 1);

    h.advance(tuning::STALE_DATA_THRESHOLD + SECOND).await;

    // 不再計入進行中（已經不知道它有沒有結束），tooltip 多一行原因；不加角標（Q24）。
    assert_eq!(h.last().summary.stale_repo_count, 1);
    assert_eq!(h.last().summary.pending_count, 0);
    assert_eq!(h.last().tray_issue_line.as_deref(), Some("1 個 repo 無法更新"));
    assert_eq!(h.last().summary.issues, ConnectionIssue::NONE);
}

#[tokio::test]
async fn 開啟包含協作repo的設定後抓清單B並監看() {
    let h = EngineHarness::create(|h| {
        let shared = h.github.add_collaborated_repo(shared_tool());
        shared
            .runs
            .lock()
            .push(run(9401, 5, "completed", Some("success"), start() - hours(3)).in_repo(2006, "carol/shared-tool"));
    });
    h.drain().await;
    assert_eq!(h.github.count(LIST_B_PATH), 0);

    // 引擎要分辨出哪些設定變了。
    h.save_settings(|settings| settings.include_collaborator_repos = true);
    h.drain().await;

    assert!(h.github.count(LIST_B_PATH) > 0);
    assert!(h.github.count("/repos/carol/shared-tool/actions/runs?per_page=30") > 0);
    let row = h.repo_row(2006);
    assert!(row.monitored);
    assert_eq!(row.repo.category, RepoCategory::Collaborator);
    assert!(is_shown(&h, 9401));

    // 之後探測 B 也照常送。
    h.advance(tuning::PROBE_INTERVAL).await;
    assert!(h.github.count("/user/repos?affiliation=collaborator&sort=pushed&per_page=100") > 0);
}

#[tokio::test]
async fn 睡眠指令期間不送請求喚醒後全量刷新() {
    let h = EngineHarness::create(arrange_success_a_day_ago);
    h.drain().await;

    h.engine().post(EngineCommand::Suspend);
    let count = h.github.api_requests().len();
    h.advance(minutes(10)).await;
    assert_eq!(h.github.api_requests().len(), count);

    h.post_and_drain(EngineCommand::Resume).await;
    let after = h.github.api_requests().split_off(count);
    for path in [PROBE_A_PATH, RUNS_PATH, PULLS_PATH] {
        assert!(after.iter().any(|request| request == path), "{path} is not in {after:?}");
    }
}

#[tokio::test]
async fn PR分支補抓每個head_sha只抓一次且不通知() {
    let seed_path = format!("/repos/octo-org/sample-app/actions/runs?head_sha={FEATURE_SHA}&per_page=30");
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().push(run(9001, 42, "completed", Some("success"), start() - hours(1)));
    });
    h.drain().await;

    // 功能分支上 push 的 run 在啟動之後失敗，早已被擠出 E4 第 1 頁；之後才開 PR，它因此變成追蹤中。
    // （pull_request 事件的 run 一定晚於 PR，不是這種情況：見 review 的測試。）
    h.main.older_runs.lock().push(
        run(9010, 43, "completed", Some("failure"), start() + minutes(3))
            .updated(start() + minutes(5))
            .branch("feature/login")
            .sha(FEATURE_SHA)
            .pull_requests(&[17]),
    );
    h.advance(minutes(10)).await;
    h.main.pulls.lock().push(pull(17, "feature/login", FEATURE_SHA));
    h.advance(tuning::PULL_LIST_TTL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(h.github.count(&seed_path), 1);
    assert_eq!(h.last().summary.failing_count, 1);
    assert!(h.last().rows.iter().any(|row| row.run.id == 9010 && row.is_tracked_failure));
    assert_eq!(h.last().pull_request_numbers[&9010], [17]);
    // 追蹤範圍的變動（開了 PR）不發通知（spec §9.1）。
    assert!(h.toasts().is_empty());
    assert!(h.cache.pr_seed_checked(REPO_ID, FEATURE_SHA).unwrap());

    // 有 PR 鍵失敗之後，PR 清單下一次重查起改成每 PULL_LIST_TTL_ACTIVE 一次（Q25），同一個 head sha 不再補抓。
    h.advance(tuning::PULL_LIST_TTL).await;
    let pulls = h.github.count(PULLS_PATH);
    h.advance(tuning::PULL_LIST_TTL_ACTIVE).await;
    assert_eq!(h.github.count(PULLS_PATH), pulls + 1);
    assert_eq!(h.github.count(&seed_path), 1);
}

#[tokio::test]
async fn Deprecation回應只記一次error_log並顯示一次性橫幅() {
    let h = EngineHarness::new();
    h.drain().await;
    h.github.add_header(PROBE_A_PATH, "Deprecation", "@1798761600");

    h.advance(tuning::PROBE_INTERVAL).await;
    let banner = h.last().banner.clone().expect("a banner");
    assert_eq!(banner.kind, BannerKind::Deprecated);
    assert_eq!(banner.text, "GitHub API 版本即將停止支援，請留意程式更新。");
    assert_ne!(banner.notice_id, 0);

    // 同一則：識別碼與內容都不變。
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.last().banner.as_ref(), Some(&banner));
    assert_eq!(h.error_log_text().matches("Deprecation").count(), 1);
}

#[tokio::test]
async fn 輪詢中收到401換到新token後重送成功() {
    let h = EngineHarness::create(|h| {
        arrange_success_a_day_ago(h);
        h.tokens.returns(&other_fake_token());
    });
    h.drain().await;
    h.github.override_times(PROBE_A_PATH, 1, |github, _| Ok(github.error(401, "Bad credentials", &[])));

    assert_eq!(h.advance(TimeSpan::ZERO).await, 0);
    h.clock.advance(tuning::PROBE_INTERVAL);
    assert_eq!(h.step().await, 2);

    let requests = h.github.requests();
    let probe = requests.iter().rfind(|request| request.url.path_and_query() == PROBE_A_PATH).expect("a probe");
    assert_eq!(probe.header("Authorization"), Some(format!("Bearer {}", other_fake_token()).as_str()));
    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert_eq!(h.last().banner, None);
    assert!(h.cache.get(&format!("{API_BASE}{PROBE_A_PATH}")).unwrap().is_some());
}

#[tokio::test]
async fn 每發布一份快照Sequence加1() {
    let h = EngineHarness::create(arrange_running);

    h.drain().await;
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;

    // 第一份是 1，之後每一份加 1，不跳號也不重複：App 用它判斷收到的快照是不是寫入回傳之後的（第二階段 spec §5.3）。
    let sequences: Vec<i64> = h.snapshots().iter().map(|snapshot| snapshot.sequence).collect();
    assert!(!sequences.is_empty());
    assert_eq!(sequences, (1..=sequences.len() as i64).collect::<Vec<_>>());
}

#[tokio::test]
async fn 命令列刷新和F5一樣做一次全量刷新() {
    // 自動更新暫停時照樣刷新（第二階段 spec §10.5）；刷新完成的判斷與狀態表的序號在 status 的測試。
    let h = EngineHarness::create(arrange_paused);
    h.drain().await;
    assert_eq!(h.github.count(RUNS_PATH), 0);

    h.post_and_drain(EngineCommand::CliRefresh).await;

    assert_eq!(h.github.count(RUNS_PATH), 1);
    assert_eq!(h.github.count(PULLS_PATH), 1);
    assert_eq!(h.last().loading, LoadingProgress { completed: 1, total: 1 });
    assert_eq!(h.error_log_text(), "");
}

// ── 輔助 ──────────────────────────────────────────────────────────

/// 預設分支在一天前成功：安靜間隔是上限。
fn arrange_success_a_day_ago(h: &EngineHarness) {
    h.main.runs.lock().push(run(9001, 42, "completed", Some("success"), start() - days(1)));
}

fn arrange_running(h: &EngineHarness) {
    h.main.runs.lock().push(run(9001, 42, "in_progress", None, start() - minutes(1)).updated(start()));
}

/// 自動更新暫停，預設分支一小時前成功。
fn arrange_paused(h: &EngineHarness) {
    h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused);
    h.main.runs.lock().push(run(9001, 42, "completed", Some("success"), start() - hours(1)));
}

fn shared_tool() -> Item {
    repo(2006, "carol/shared-tool", Some(start() - days(1))).owner(4001, "User")
}

fn sample_api() -> Item {
    repo(2003, "octo-org/sample-api", Some(start() - days(3)))
}

/// repo 清單的一頁；`next` 有值時帶 Link next。
fn repo_list_page(next: Option<&str>, repos: &[Item]) -> Reply {
    let reply = Reply::json(200, Value::Array(repos.iter().map(Item::to_value).collect()).to_string());
    match next {
        Some(next) => reply.header("Link", &format!("<{API_BASE}{next}>; rel=\"next\"")),
        None => reply,
    }
}

/// 資料庫裡自己帳號的 push 權限，依 repo id 排序。
fn permissions(h: &EngineHarness) -> BTreeMap<i64, bool> {
    h.cache.get_repo_permissions(MY_ID).unwrap().into_iter().collect()
}

fn is_listed(h: &EngineHarness, repo_id: i64) -> bool {
    h.last().repos.iter().any(|row| row.repo.id == repo_id)
}

fn is_shown(h: &EngineHarness, run_id: i64) -> bool {
    h.last().rows.iter().any(|row| row.run.id == run_id)
}
