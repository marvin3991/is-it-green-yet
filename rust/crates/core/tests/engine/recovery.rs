//! 重建資料庫與喚醒裡，翻譯的測試看不出差別的規則（C# 版沒有對應的測試）：故意改錯程式時沒有任何測試失敗，所以補上。
#![allow(non_snake_case)]

use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::cancel::Cancel;
use iigy_core::engine::{ActionBlock, BannerKind, EngineCommand, LoadingProgress};
use iigy_core::models::{AuthMode, ConnectionIssue, OverallState, RepoCategory, RepoOverride};
use iigy_core::time::TimeSpan;
use iigy_core::{hooks, tuning};
use iigy_test_support::engine_harness::{
    LIST_A_PATH, PROBE_A_PATH, PULLS_PATH, RUNS_PATH, STALE_REPO_ID, STALE_REPO_NAME, WORKFLOWS_PATH, start,
};
use iigy_test_support::fake_data::{
    self, FEATURE_SHA, Item, MY_ID, REPO_ID, REPO_NAME, pull, pull_of, run, workflow_of,
};
use iigy_test_support::fake_github::API_BASE;
use iigy_test_support::{EngineHarness, Reply, settle};
use serde_json::Value;

const SECOND: TimeSpan = TimeSpan::from_secs(1);

/// 引擎寫狀態表時會讀到損毀。用它觸發重建：到了心跳的時間一定會寫，和輪詢的內容無關。
async fn rebuild_at_next_heartbeat(h: &EngineHarness) {
    let before = h.engine().database_rebuild_count();
    h.corrupt_table("status_snapshot");
    h.advance(tuning::STATUS_HEARTBEAT_INTERVAL).await;
    // 沒有請求要送的那一步才讀到損毀時，要到下一步才重建。
    h.drain().await;
    assert_eq!(h.engine().database_rebuild_count(), before + 1);
}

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
    // 同一步一起發生的提示依嚴重度：設定遺失要讓使用者知道，不能被「未預期的錯誤」蓋住。
    assert_eq!(banner_kind(&h), Some(BannerKind::DatabaseRecovered));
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

/// 先排好下一次重試再回報：退避中的損毀不喚醒迴圈，失敗的重試只跑那一步，不會緊接著再跑。
#[tokio::test]
async fn 退避中改名又失敗時迴圈只跑那一步() {
    let h = EngineHarness::create_without_token(|h| {
        h.change_settings(|settings| settings.auth_mode = AuthMode::Pat);
        h.tokens.returns_none();
    });
    h.engine().start(&Cancel::none()).await.unwrap();
    settle().await;
    h.corrupt_table("status_snapshot");
    let _other_program = File::open(h.database_path()).unwrap();
    h.advance_clock(tuning::STATUS_HEARTBEAT_INTERVAL).await;
    let failures = || h.error_log_text().matches("重建快取資料庫").count();
    assert_eq!(failures(), 1);
    let published = h.snapshots().len();

    h.advance_clock(tuning::ENGINE_TICK).await;

    assert_eq!(failures(), 2);
    assert_eq!(h.snapshots().len(), published + 1);
    h.engine().dispose().await;
}

/// 退避中又讀到損毀：重試的時間已經排好，不喚醒迴圈，讀到的那一步之後就停下來等。
#[tokio::test]
async fn 退避中讀到損毀時迴圈不多跑一步() {
    let h = EngineHarness::new();
    h.drain().await;
    h.engine().start(&Cancel::none()).await.unwrap();
    settle().await;
    h.corrupt_table("repo_overrides");
    let _other_program = File::open(h.database_path()).unwrap();
    let mute = || {
        let value = RepoOverride { muted: true, force_included: false };
        h.engine().post(EngineCommand::SetOverride { repo_id: REPO_ID, value });
    };
    let corruptions = || h.error_log_text().matches("處理指令 SetOverride").count();
    mute();
    settle().await;
    assert_eq!(corruptions(), 1);
    assert!(h.error_log_text().contains("重建快取資料庫"));
    let published = h.snapshots().len();

    mute();
    settle().await;

    assert_eq!(corruptions(), 2);
    assert_eq!(h.snapshots().len(), published + 1);
    h.engine().dispose().await;
}

/// 兩次重建相隔**不到** `REBUILD_STREAK_WINDOW` 才算連續：剛好相等時從頭算，立即重建、不退避。
#[tokio::test]
async fn 和上一次重建相隔剛好滿視窗時不算連續() {
    let h = EngineHarness::new();
    h.drain().await;
    rebuild_at_next_heartbeat(&h).await;
    rebuild_at_next_heartbeat(&h).await;

    h.corrupt_table("status_snapshot");
    h.advance(tuning::REBUILD_STREAK_WINDOW).await;

    assert_eq!(h.engine().database_rebuild_count(), 3);
}

/// 離線探測是唯一會讓引擎恢復連線的目標，重建時不可以一起清掉。
#[tokio::test]
async fn 離線時重建之後照樣探測到恢復連線() {
    let h = EngineHarness::new();
    h.drain().await;
    h.github.set_network_down(true);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(h.last().offline);

    rebuild_at_next_heartbeat(&h).await;
    assert!(h.last().offline);
    h.github.set_network_down(false);
    h.advance(tuning::OFFLINE_PROBE_MAX).await;

    assert!(!h.last().offline);
}

/// 進行到一半的完整重抓是照舊的資料庫開始的：重建後從第 1 頁重來。
#[tokio::test]
async fn 重建時放棄進行中的完整重抓從第1頁重來() {
    let second_page = format!("{LIST_A_PATH}&page=2");
    let third_page = format!("{LIST_A_PATH}&page=3");
    let listed = |id: i64, name: &str| fake_data::repo(id, name, Some(start() - TimeSpan::from_days(2)));
    let h = EngineHarness::create(|h| {
        // 探測看不到第 2、3 頁的 repo：只有完整重抓才會列出來。
        h.github.add_repo(listed(2003, "octo-org/sample-api")).set_listed(false);
        h.github.add_repo(listed(2004, "octo-org/sample-web")).set_listed(false);
        let pages = [
            (LIST_A_PATH, Some(second_page.clone()), listed(REPO_ID, REPO_NAME)),
            (&second_page, Some(third_page.clone()), listed(2003, "octo-org/sample-api")),
            (&third_page, None, listed(2004, "octo-org/sample-web")),
        ];
        for (path, next, repo) in pages {
            h.github.override_path(path, move |_, _| Ok(list_page(next.as_deref(), &repo)));
        }
    });
    h.step_until(|h| h.github.count(LIST_A_PATH) == 1).await;

    rebuild_at_next_heartbeat(&h).await;

    assert_eq!(h.github.count(LIST_A_PATH), 2);
    assert_eq!(h.github.count(&third_page), 1);
    let mut ids: Vec<i64> = h.last().repos.iter().map(|row| row.repo.id).collect();
    ids.sort();
    assert_eq!(ids, [REPO_ID, 2003, 2004]);
}

/// 404 之後要等完整重抓確認；重建之前的 404 和重建之後抓回來的清單無關，不能拿來標示。
#[tokio::test]
async fn 重建之前的404不標示在重建之後的repo上() {
    let h = Arc::new(EngineHarness::create(|h| h.main.runs.lock().push(success_a_day_ago())));
    h.drain().await;
    let harness = Arc::downgrade(&h);
    h.github.override_times(RUNS_PATH, 1, move |github, _| {
        // 收到 404 的這一步結尾就讀到損毀，完整重抓還沒開始。
        let h = harness.upgrade().expect("the test is still running");
        h.corrupt_table("status_snapshot");
        h.clock.advance_monotonic(tuning::STATUS_HEARTBEAT_INTERVAL);
        Ok(github.error(404, "Not Found", &[]))
    });

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.engine().database_rebuild_count(), 1);
    assert_eq!(h.repo_row(REPO_ID).problem_note, None);
    assert_eq!(h.last().rows.len(), 1);
}

/// 重建後像冷啟動一樣重新抓：之前的權限錯誤不讓 E4 再等一小時，停掉的 PR 追蹤（E7）也重新開始。
#[tokio::test]
async fn 重建之前等權限重試的目標在重建後立即重新抓() {
    for path in [RUNS_PATH, PULLS_PATH] {
        let h = EngineHarness::create(|h| h.main.runs.lock().push(success_a_day_ago()));
        h.drain().await;
        h.github.override_error(path, 403, "Resource not accessible by integration");
        h.post_and_drain(EngineCommand::RefreshAll).await;
        assert!(h.repo_row(REPO_ID).problem_note.is_some(), "{path}");
        h.github.remove_overrides(path);
        let sent = h.github.count(path);

        rebuild_at_next_heartbeat(&h).await;

        assert_eq!(h.github.count(path), sent + 1, "{path}");
        assert_eq!(h.repo_row(REPO_ID).problem_note, None, "{path}");
    }
}

/// 同上，不屬於任何 repo 的 push 探測：重建之後按 F5 就送，不必等之前那次 404 的重試間隔。
#[tokio::test]
async fn 重建之前等錯誤重試的探測在重建後按F5就送() {
    let h = EngineHarness::new();
    h.drain().await;
    h.github.override_error(PROBE_A_PATH, 404, "Not Found");
    h.advance(tuning::PROBE_INTERVAL).await;
    let sent = h.github.count(PROBE_A_PATH);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.github.count(PROBE_A_PATH), sent);

    rebuild_at_next_heartbeat(&h).await;
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.count(PROBE_A_PATH), sent + 1);
}

/// 重建之前送過、沒有拿到答案的補抓，它的 PR 已經關閉、不會再送：不可以一直擋著重建後的總狀態。
#[tokio::test]
async fn 重建之前沒有答案的補抓不擋重建後的總狀態() {
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().push(success_a_day_ago());
        let stale = h.arrange_stale_repo_with_recent_run();
        stale.pulls.lock().push(pull_of(17, "feature/login", FEATURE_SHA, STALE_REPO_ID, STALE_REPO_NAME));
        let seed = format!("/repos/{STALE_REPO_NAME}/actions/runs?head_sha={FEATURE_SHA}&per_page=30");
        h.github.override_error(&seed, 500, "Server Error");
    });
    h.drain().await;
    assert_eq!(h.last().summary.state, OverallState::NoData);
    h.github.world(STALE_REPO_NAME).pulls.lock().clear();

    rebuild_at_next_heartbeat(&h).await;

    assert_eq!(h.last().summary.state, OverallState::Success);
}

/// PR 分支補抓的界線是排入的時間；重建後重新排入，照重新排入的時間：之前就完成的是補抓回來的舊結果，不通知。
#[tokio::test]
async fn 重建後重新排的PR分支補抓以重新排入的時間為界線() {
    let seed = format!("/repos/{REPO_NAME}/actions/runs?head_sha={FEATURE_SHA}&per_page=30");
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().push(success_a_day_ago());
        h.main.pulls.lock().push(pull(17, "feature/login", FEATURE_SHA));
        // 功能分支上 push 的 run，早就被擠出第 1 頁；第一次排入補抓之後、重建之前失敗。
        let created = start() + TimeSpan::from_mins(1);
        h.main.older_runs.lock().push(
            run(9010, 43, "completed", Some("failure"), created)
                .updated(created + TimeSpan::from_mins(1))
                .branch("feature/login")
                .sha(FEATURE_SHA),
        );
        h.github.override_error(&seed, 502, "Server Error");
    });
    h.drain().await;
    assert_eq!(h.github.count(&seed), 1);
    h.advance(TimeSpan::from_mins(5)).await;
    h.github.remove_overrides(&seed);

    rebuild_at_next_heartbeat(&h).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert!(h.cache.contains(9010, 1, "failure").unwrap());
    assert_eq!(h.last().summary.failing_count, 1);
    assert!(h.toasts().is_empty());
}

/// 重建後的第一次失敗照第一次算，不接著之前加倍過的間隔。
#[tokio::test]
async fn 重建後清單失敗的退避從頭算() {
    let h = EngineHarness::create(|h| h.github.override_error(LIST_A_PATH, 502, "Server Error"));
    h.drain().await;
    h.advance(tuning::QUIET_MAX).await;
    assert_eq!(h.github.count(LIST_A_PATH), 2);

    // 這時的間隔已經是 REPO_ERROR_BACKOFF_MAX。
    rebuild_at_next_heartbeat(&h).await;
    assert_eq!(h.github.count(LIST_A_PATH), 3);

    h.advance(tuning::QUIET_MAX - SECOND).await;
    assert_eq!(h.github.count(LIST_A_PATH), 3);
    h.advance(SECOND).await;
    assert_eq!(h.github.count(LIST_A_PATH), 4);
}

/// 新的資料庫沒有耗時樣本：不拿重建之前的來估。
#[tokio::test]
async fn 重建後不用之前的耗時樣本() {
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().push(run(9001, 42, "in_progress", None, start()));
        for run_id in 1..=tuning::ETA_MIN_SAMPLES {
            h.execute(&format!(
                "INSERT INTO duration_samples VALUES
                 ({run_id}, 1, {REPO_ID}, 161335, 60, '2026-10-20T00:00:0{run_id}.0000000Z');"
            ));
        }
    });
    h.drain().await;
    assert_eq!(h.last().eta[&9001].median, Some(TimeSpan::from_secs(60)));

    rebuild_at_next_heartbeat(&h).await;

    assert_eq!(h.last().eta[&9001].median, None);
}

/// 清單裡沒有的 workflow 只多查一次清單；重建之後重新算。
#[tokio::test]
async fn 重建後沒見過的workflow再多查一次清單() {
    let h = EngineHarness::create(|h| h.main.runs.lock().push(success_a_day_ago().workflow_id(999)));
    h.drain().await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);

    rebuild_at_next_heartbeat(&h).await;

    assert_eq!(h.github.count(WORKFLOWS_PATH), 4);
}

/// 打開「包含協作 repo」之後、抓到清單 B 之前重建：打開的時間跟著遺失，協作 repo 的界線是程式啟動時間。
#[tokio::test]
async fn 重建後才抓到的協作repo以程式啟動時間為界線() {
    const PROBE_B_PATH: &str = "/user/repos?affiliation=collaborator&sort=pushed&per_page=100";
    let h = Arc::new(EngineHarness::create(|h| {
        // 探測也會看到協作 repo；這裡只讓完整重抓看到。
        h.github.override_error(PROBE_B_PATH, 502, "Server Error");
        let shared = fake_data::repo(2006, "carol/shared-tool", Some(start() - TimeSpan::from_days(1)));
        let shared = h.github.add_collaborated_repo(shared.owner(4001, "User"));
        let created = start() + TimeSpan::from_mins(3);
        shared.runs.lock().push(
            run(9401, 5, "completed", Some("failure"), created)
                .updated(created + TimeSpan::from_mins(2))
                .in_repo(2006, "carol/shared-tool"),
        );
    }));
    h.drain().await;
    h.advance(TimeSpan::from_mins(10)).await;

    let harness = Arc::downgrade(&h);
    let armed = AtomicBool::new(true);
    h.github.on_request(move |request| {
        if request.url.path_and_query() == LIST_A_PATH && armed.swap(false, Ordering::Relaxed) {
            let h = harness.upgrade().expect("the test is still running");
            h.corrupt_table("status_snapshot");
            h.clock.advance_monotonic(tuning::STATUS_HEARTBEAT_INTERVAL);
        }
    });
    h.save_settings(|settings| settings.include_collaborator_repos = true);
    h.drain().await;
    assert_eq!(h.engine().database_rebuild_count(), 1);
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    let titles: Vec<String> = h.toasts().into_iter().map(|toast| toast.title).collect();
    assert_eq!(titles, ["失敗：carol/shared-tool · CI #5"]);
}

/// 退避期間沿用上一份快照的內容，只看記憶體的欄位換成目前的值；原因行仍算上那一份裡無法更新的 repo。
#[tokio::test]
async fn 退避期間沿用的快照換上目前的設定並保留無法更新的原因行() {
    let h = EngineHarness::create(|h| h.main.runs.lock().push(success_a_day_ago()));
    h.drain().await;
    for path in [RUNS_PATH, PULLS_PATH, WORKFLOWS_PATH] {
        h.github.override_error(path, 403, "Resource not accessible by integration");
    }
    h.advance(tuning::STALE_DATA_THRESHOLD + SECOND).await;
    assert_eq!(h.last().tray_issue_line.as_deref(), Some("1 個 repo 無法更新"));

    h.corrupt_table("status_snapshot");
    let _other_program = File::open(h.database_path()).unwrap();
    h.advance(tuning::STATUS_HEARTBEAT_INTERVAL).await;
    assert_eq!(h.engine().database_rebuild_count(), 0);
    assert_eq!(h.last().tray_issue_line.as_deref(), Some("1 個 repo 無法更新"));
    assert!(!h.last().writes_enabled);

    h.save_settings(|settings| settings.allow_write_actions = true);
    h.step().await;

    assert!(h.last().writes_enabled);
    assert_eq!(h.last().rows.len(), 1);
}

/// 同上，換上目前的連線與認證狀態：退避最長 10 分鐘，斷線或被登出不能等到重建成功才看得到。
#[tokio::test]
async fn 退避期間沿用的快照換上目前的連線與認證狀態() {
    let h = EngineHarness::create(|h| h.change_settings(|settings| settings.auth_mode = AuthMode::Pat));
    h.drain().await;
    assert_eq!((h.last().auth, h.last().token_source), (AuthStatus::Ok, TokenSource::GhStored));
    h.corrupt_table("status_snapshot");
    let _other_program = File::open(h.database_path()).unwrap();

    h.github.set_network_down(true);
    h.advance(tuning::STATUS_HEARTBEAT_INTERVAL).await;
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert!(h.last().offline);
    assert_eq!(h.last().summary.issues, ConnectionIssue::OFFLINE);

    h.tokens.returns_none();
    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_eq!((h.last().auth, h.last().token_source), (AuthStatus::Unauthorized, TokenSource::None));
    assert!(h.last().summary.issues.contains(ConnectionIssue::UNAUTHORIZED));
    assert_eq!(h.engine().database_rebuild_count(), 0);
}

/// 還沒有上一份快照可以沿用：已經讀進記憶體的 repo 清單與計數照常，run 留空。
#[tokio::test]
async fn 啟動時重建失敗的第一份快照只用記憶體組() {
    let h = EngineHarness::create(|h| h.main.runs.lock().push(success_a_day_ago()));
    h.drain().await;
    h.restart().await;
    let published = h.snapshots().len();

    // repo 與分類都讀完了，最後才讀到損毀；別的程式開著 cache.db，改名也失敗。
    h.corrupt_table("pending_reruns");
    let _other_program = File::open(h.database_path()).unwrap();
    assert_eq!(h.step().await, 0);

    assert_eq!(h.snapshots().len(), published + 1);
    let snapshot = h.last();
    assert_eq!(snapshot.sequence, 1);
    assert!(snapshot.rows.is_empty());
    assert_eq!(snapshot.repos.iter().map(|row| (row.repo.id, row.monitored)).collect::<Vec<_>>(), [(REPO_ID, true)]);
    assert_eq!(snapshot.loading, LoadingProgress { completed: 0, total: 1 });
    assert_eq!(snapshot.summary.state, OverallState::NoData);
    assert_eq!(snapshot.auth, AuthStatus::Unknown);
    assert_eq!(snapshot.last_updated_utc, Some(start()));
    assert_eq!(banner_kind(&h), Some(BannerKind::UnexpectedError));
}

// ── 輔助 ──────────────────────────────────────────────────────────

/// 預設分支在一天前成功：安靜間隔是上限。
fn success_a_day_ago() -> Item {
    run(9001, 42, "completed", Some("success"), start() - TimeSpan::from_days(1))
}

/// repo 清單的一頁；`next` 有值時帶 Link next。
fn list_page(next: Option<&str>, repo: &Item) -> Reply {
    let reply = Reply::json(200, Value::Array(vec![repo.to_value()]).to_string());
    match next {
        Some(next) => reply.header("Link", &format!("<{API_BASE}{next}>; rel=\"next\"")),
        None => reply,
    }
}

fn banner_kind(h: &EngineHarness) -> Option<BannerKind> {
    h.last().banner.as_ref().map(|banner| banner.kind)
}
