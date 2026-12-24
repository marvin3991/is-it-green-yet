//! repo 的分類與排程（`monitor_engine/repos.rs`）的補充測試，C# 版沒有對應的測試方法：故意放進移植錯誤時，翻譯過來的測試沒有抓到的地方。
//! 期望值照 C# 的原始碼（MonitorEngine.Repos.cs），同樣的情境也在 C# 版的引擎上跑過，結果相同。

use iigy_core::discovery::SkipReason;
use iigy_core::engine::EngineCommand;
use iigy_core::github::WriteAction;
use iigy_core::models::{RefreshMode, RepoOverride};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::engine_harness::{
    LIST_A_PATH, PROBE_A_PATH, PULLS_PATH, RUNS_PATH, SEED_PATH, WORKFLOWS_PATH, start, stuck_feature_run,
};
use iigy_test_support::{EngineHarness, RepoWorld, fake_data};

use super::targets::{
    OTHER, OTHER_ID, PR_SEED_PATH, PROBE_B_PATH, RUN_DETAIL_PATH, SUCCESS_ID, add_other_repo, forbidden, hours, mins,
    mute, open_pull_request, other_run, pulls_path, quiet, runs_path, secs, server_error, shown_runs, toast_titles,
    workflows_path, yesterday, yesterday_success,
};
use super::write_support;

/// 失敗在程式啟動之後多久完成：晚於啟動，早於接著的使用者操作。
const AFTER_START: TimeSpan = TimeSpan::from_mins(5);

/// 第二筆 [`stuck_feature_run`]；同一個鍵的兩筆失敗。
const STUCK_NEXT_ID: i64 = 9101;
const NEWEST_FAILURE_ID: i64 = 9602;
const OLDER_FAILURE_ID: i64 = 9601;

/// 第二個 workflow。
const LINT_ID: i64 = 161_336;

// ── 啟動與恢復 ────────────────────────────────────────────────────

/// 重新啟動時，有 run 在跑的 repo 先查（spec §6.3 的優先序），不照 repo 的順序。
#[tokio::test]
async fn 重新啟動時有run在跑的repo先查() {
    let h = quiet();
    let other = add_other_repo(&h);
    let running = other_run(9301, "success", start()).with("status", "in_progress").with("conclusion", None::<String>);
    other.runs.lock().push(running);
    h.drain().await;
    let before = h.github.api_requests().len();

    h.restart().await;
    h.drain().await;

    let requests = h.github.api_requests().split_off(before);
    let runs: Vec<_> = requests.into_iter().filter(|path| path.contains("/actions/runs?per_page=30")).collect();
    assert_eq!(runs, [runs_path(OTHER), RUNS_PATH.to_owned()]);
}

/// 已經打開「包含協作 repo」時，啟動之後探測 B 和探測 A 一樣每個間隔送一次。
#[tokio::test]
async fn 包含協作repo時啟動後照間隔送探測b() {
    let h = EngineHarness::create(|h| {
        h.change_settings(|settings| settings.include_collaborator_repos = true);
        h.main.runs.lock().push(yesterday_success());
    });
    h.drain().await;
    assert_eq!(h.github.count(PROBE_B_PATH), 0);

    h.advance_in_steps(tuning::PROBE_INTERVAL * 2.0, tuning::PROBE_INTERVAL).await;

    assert_eq!(h.github.count(PROBE_B_PATH), 2);
}

/// 等權限重試的探測 B 被暫停移出排程，恢復時照重試間隔排回去。
#[tokio::test]
async fn 等權限重試的探測b在暫停恢復後照重試間隔再送() {
    let h = EngineHarness::create(|h| {
        h.change_settings(|settings| settings.include_collaborator_repos = true);
        h.main.runs.lock().push(yesterday_success());
        h.github.override_times(PROBE_B_PATH, 1, |github, _| Ok(forbidden(github)));
    });
    h.drain().await;
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(PROBE_B_PATH), 1);
    pause(&h).await;
    resume(&h).await;
    assert_eq!(h.github.count(PROBE_B_PATH), 1);

    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, mins(5)).await;

    assert_eq!(h.github.count(PROBE_B_PATH), 2);
}

/// 恢復時立即送探測（spec §6.2 恢復時全量刷新）：排回週期性目標不會把已經排好的這一次往後延。
#[tokio::test]
async fn 恢復自動更新時立即送探測() {
    let h = quiet();
    h.drain().await;
    let probes = h.github.count(PROBE_A_PATH);
    let lists = h.github.count(LIST_A_PATH);
    pause(&h).await;

    resume(&h).await;

    assert_eq!(h.github.count(PROBE_A_PATH), probes + 1);
    assert_eq!(h.github.count(LIST_A_PATH), lists);
}

/// 恢復之後，完整清單從上一次送出起算一小時，不從恢復的時間重新算（spec §5.3 每小時）。
#[tokio::test]
async fn 恢復後完整清單從上一次送出起算一小時() {
    let h = quiet();
    h.drain().await;
    h.advance_in_steps(mins(30), mins(5)).await;
    pause(&h).await;
    resume(&h).await;

    h.advance_in_steps(mins(25), mins(5)).await;
    assert_eq!(h.github.count(LIST_A_PATH), 1);
    h.advance(mins(5)).await;

    assert_eq!(h.github.count(LIST_A_PATH), 2);
}

/// 單筆查詢在重新啟動、恢復的當下就排回去，不必等 E4 成功一次。
#[tokio::test]
async fn 重新啟動或恢復時e4失敗也照常送單筆查詢() {
    for restart in [true, false] {
        let stuck = stuck_feature_run();
        let h = EngineHarness::create(|h| h.main.runs.lock().push(stuck.clone()));
        h.drain().await;
        push_off_first_page(&h.main, &stuck);
        h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
        assert_eq!(h.github.count(RUN_DETAIL_PATH), 0);
        h.github.override_path(RUNS_PATH, |github, _| Ok(server_error(github)));

        if restart {
            h.restart().await;
            h.drain().await;
        } else {
            pause(&h).await;
            resume(&h).await;
        }
        h.advance_in_steps(tuning::QUIET_MAX, mins(1)).await;

        assert_eq!(h.github.count(RUN_DETAIL_PATH), 1, "{restart}");
    }
}

/// 還沒送出的預設分支補抓被暫停移出排程：恢復的當下就排回去，不必等 E4 或 E7 成功一次。
#[tokio::test]
async fn 恢復時e4與e7都失敗也照常補抓預設分支() {
    let h = EngineHarness::new();
    h.step_until(|h| h.github.count(PULLS_PATH) == 1).await;
    pause(&h).await;
    for path in [RUNS_PATH, PULLS_PATH] {
        h.github.override_path(path, |github, _| Ok(server_error(github)));
    }
    assert_eq!(h.github.count(SEED_PATH), 0);

    resume(&h).await;

    assert_eq!(h.github.count(SEED_PATH), 1);
}

// ── 重新分類與時間界線 ────────────────────────────────────────────

/// 你的操作沒有改變略過原因的 repo，界線不動（spec §9.3）：之後 workflow 才啟用時照程式啟動時間，操作之前完成的失敗照常通知。
#[tokio::test]
async fn 改設定不影響原本因為其他原因略過的repo的界線() {
    let h = quiet();
    let other = add_other_repo(&h);
    other.workflows.lock()[0].set("state", "disabled_manually");
    h.drain().await;
    assert_eq!(h.repo_row(OTHER_ID).reason, SkipReason::AllWorkflowsDisabled);
    h.advance(AFTER_START).await;
    other.runs.lock().push(other_run(9301, "failure", h.clock.utc_now()));
    h.advance(mins(1)).await;

    h.save_settings(|settings| settings.include_forks = true);
    h.drain().await;
    other.workflows.lock()[0].set("state", "active");
    h.advance_in_steps(tuning::WORKFLOWS_REFRESH, mins(5)).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert!(h.repo_row(OTHER_ID).monitored);
    assert_eq!(toast_titles(&h), ["失敗：octo-org/other-app · CI #9301"]);
}

/// 取消靜音之後落在另一個由你決定的略過原因（fork）：還沒有開始監看，不記界線；之後不再是 fork 才開始監看時照程式啟動時間。
#[tokio::test]
async fn 取消靜音後仍是fork時不記界線() {
    let h = quiet();
    let other = add_other_repo(&h);
    other.repo.set("fork", true);
    h.drain().await;
    h.post_and_drain(mute(OTHER_ID)).await;
    h.advance(AFTER_START).await;
    other.runs.lock().push(other_run(9301, "failure", h.clock.utc_now()));
    h.advance(mins(1)).await;
    h.post_and_drain(unmute(OTHER_ID)).await;
    assert_eq!(h.repo_row(OTHER_ID).reason, SkipReason::Fork);

    other.repo.set("fork", false);
    h.advance(tuning::PROBE_INTERVAL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert!(h.repo_row(OTHER_ID).monitored);
    assert_eq!(toast_titles(&h), ["失敗：octo-org/other-app · CI #9301"]);
}

/// 暫停中，stale 的首次檢查讓 repo 轉成監看：不自動送 PR 清單，等 F5 或恢復（spec §6.2）。
#[tokio::test]
async fn 暫停中首次檢查轉成監看時不自動送pr清單() {
    let h = quiet();
    let stale = h.arrange_stale_repo_with_recent_run();
    let paths = |h: &EngineHarness| {
        [workflows_path, runs_path, pulls_path].map(|path| h.github.count(&path(&stale.full_name())))
    };
    h.step_until(|h| h.github.count(&workflows_path(&stale.full_name())) == 1).await;

    pause(&h).await;
    // 暫停時照樣做完首次檢查（同一個規則補排）。
    h.post_and_drain(mute(OTHER_ID)).await;
    h.save_settings(|settings| settings.include_forks = true);
    h.drain().await;
    assert!(h.repo_row(stale.id()).monitored);
    assert_eq!(paths(&h), [1, 1, 0]);

    resume(&h).await;
    assert_eq!(paths(&h)[2], 1);
}

/// 取消靜音時立即重查，但等權限重試的目標照重試間隔（spec §6.1）。
#[tokio::test]
async fn 取消靜音不提前重送等權限重試的目標() {
    let h = quiet();
    h.drain().await;
    for path in [WORKFLOWS_PATH, RUNS_PATH] {
        h.github.override_path(path, |github, _| Ok(forbidden(github)));
    }
    h.advance_in_steps(tuning::WORKFLOWS_REFRESH, mins(5)).await;
    let before = [WORKFLOWS_PATH, RUNS_PATH].map(|path| h.github.count(path));

    h.post_and_drain(mute(fake_data::REPO_ID)).await;
    h.post_and_drain(unmute(fake_data::REPO_ID)).await;

    assert_eq!([WORKFLOWS_PATH, RUNS_PATH].map(|path| h.github.count(path)), before);
}

/// 第一次查 workflow 清單就權限不足的也一樣：取消靜音不當成「還沒查過」立即送。
#[tokio::test]
async fn 取消靜音不提前重送第一次就權限不足的workflow清單() {
    let h = EngineHarness::create(|h| h.github.override_path(WORKFLOWS_PATH, |github, _| Ok(forbidden(github))));
    h.drain().await;

    h.post_and_drain(mute(fake_data::REPO_ID)).await;
    h.post_and_drain(unmute(fake_data::REPO_ID)).await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 1);

    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, mins(5)).await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);
}

/// 靜音之後，這個 repo 的每一種請求都不再送（spec §11.1），包括已經排好的 E3、E5～E7 與退避中的 PR 分支補抓。
#[tokio::test]
async fn 靜音後不再送這個repo的任何請求() {
    // 預設分支沒有結論（E5 每小時再查）、一筆不在第 1 頁的進行中 run（E6）、一個補抓失敗的 PR。
    let stuck = stuck_feature_run();
    let h = EngineHarness::create(|h| h.main.runs.lock().push(stuck.clone()));
    open_pull_request(&h);
    h.github.override_path(PR_SEED_PATH, |github, _| Ok(server_error(github)));
    h.drain().await;
    push_off_first_page(&h.main, &stuck);
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    h.advance_in_steps(tuning::QUIET_MAX, tuning::ACTIVE_REPO_INTERVAL).await;
    let paths = [WORKFLOWS_PATH, RUNS_PATH, PULLS_PATH, SEED_PATH, PR_SEED_PATH, RUN_DETAIL_PATH];
    assert!(paths.iter().all(|path| h.github.count(path) > 0));
    let sent = |h: &EngineHarness| h.github.api_requests().iter().filter(|path| path.starts_with("/repos/")).count();
    let before = sent(&h);

    h.post_and_drain(mute(fake_data::REPO_ID)).await;
    h.advance_in_steps(hours(2), mins(5)).await;

    assert_eq!(sent(&h), before);
}

// ── 每個 repo 該有的目標 ──────────────────────────────────────────

/// stale 的首次檢查只做一次（Q7）：E3 查到有 workflow、E4 沒有 90 天內的 run 之後，不再送；沒有 workflow 的不必 E4。
#[tokio::test]
async fn stale的首次檢查只做一次() {
    for (workflows, expected) in [(1, [1, 1]), (0, [1, 0])] {
        let h = quiet();
        let stale = add_stale_repo(&h);
        stale.workflows.lock().truncate(workflows);

        h.drain().await;
        h.advance_in_steps(hours(2), mins(5)).await;

        assert_eq!(h.repo_row(OTHER_ID).reason, SkipReason::Stale);
        let counts = [workflows_path(OTHER), runs_path(OTHER)].map(|path| h.github.count(&path));
        assert_eq!(counts, expected, "{workflows}");
    }
}

/// stale 首次檢查失敗之後的重新分類（改設定）不提前重送：E3 回 5xx 照退避，E3、E4 回 403 照重試間隔，暫停中也一樣。
#[tokio::test]
async fn stale首次檢查失敗後重新分類不提前重送() {
    let (workflows, runs) = (workflows_path(OTHER), runs_path(OTHER));
    for (path, status, expected) in [(&workflows, 500, [1, 0]), (&workflows, 403, [1, 0]), (&runs, 403, [1, 1])] {
        for paused in [false, true] {
            let h = quiet();
            add_stale_repo(&h);
            h.github.override_error(path, status, "Forbidden by organization policy");
            h.drain().await;
            let counts = |h: &EngineHarness| [&workflows, &runs].map(|path| h.github.count(path));
            assert_eq!(counts(&h), expected, "{status}");
            if paused {
                pause(&h).await;
            }

            h.save_settings(|settings| settings.include_forks = true);
            h.drain().await;

            assert_eq!(counts(&h), expected, "{status} {paused}");
        }
    }
}

/// 還沒做完首次檢查就有新的 push：改成監看，照一般的 workflow 清單重查，原本排好的首次檢查不再送。
#[tokio::test]
async fn 開始監看後不再送stale的首次檢查() {
    let h = quiet();
    let stale = add_stale_repo(&h);
    h.github.override_times(&workflows_path(OTHER), 1, |github, _| Ok(server_error(github)));
    h.drain().await;
    stale.set_pushed_at(h.clock.utc_now());

    h.advance(tuning::PROBE_INTERVAL).await;
    assert!(h.repo_row(OTHER_ID).monitored);
    assert_eq!(h.github.count(&workflows_path(OTHER)), 2);
    h.advance_in_steps(mins(30), mins(5)).await;

    assert_eq!(h.github.count(&workflows_path(OTHER)), 2);
}

/// 回 404、等完整重抓確認的時候按了暫停：靜音再取消靜音不會在暫停中排入完整重抓；恢復之後才確認（spec §5.4、§6.2）。
/// 監看中 repo 的 E3，與 stale 首次檢查的 E3、E4 都一樣。
#[tokio::test]
async fn 暫停中不為等確認的404排入完整重抓() {
    let targets = [
        (fake_data::REPO_ID, WORKFLOWS_PATH.to_owned()),
        (OTHER_ID, workflows_path(OTHER)),
        (OTHER_ID, runs_path(OTHER)),
    ];
    for (repo_id, path) in targets {
        let h = quiet();
        add_stale_repo(&h);
        h.github.override_error(&path, 404, "Not Found");
        h.step_until(|h| h.github.count(&path) == 1).await;
        pause(&h).await;
        let lists = h.github.count(LIST_A_PATH);

        h.post_and_drain(mute(repo_id)).await;
        h.post_and_drain(unmute(repo_id)).await;
        h.advance(mins(1)).await;
        assert_eq!(h.github.count(LIST_A_PATH), lists, "{path}");
        assert_eq!(h.github.count(&path), 1, "{path}");

        resume(&h).await;
        assert_eq!(h.github.count(LIST_A_PATH), lists + 1, "{path}");
        assert!(h.repo_row(repo_id).problem_note.is_some(), "{path}");
    }
}

/// 暫停中改設定會重新分類，但不自動查 E4 與 E7（spec §6.2）。
#[tokio::test]
async fn 暫停中改設定不查runs與pr清單() {
    let h = quiet();
    h.drain().await;
    pause(&h).await;

    h.save_settings(|settings| settings.include_forks = true);
    h.drain().await;

    assert_eq!([RUNS_PATH, PULLS_PATH].map(|path| h.github.count(path)), [1, 1]);
}

/// 執行中系統時間往回調，暫停再恢復時 workflow 清單照單調時鐘從上一次送出起算，不看牆鐘（spec §15）。
#[tokio::test]
async fn 執行中系統時間往回調後恢復時照單調時鐘重查workflow清單() {
    let h = quiet();
    h.drain().await;
    h.advance_in_steps(mins(30), mins(5)).await;
    pause(&h).await;
    h.clock.set_utc_now(start() - hours(5));
    resume(&h).await;

    h.advance_in_steps(mins(25), mins(5)).await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 1);
    h.advance(mins(5)).await;

    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);
}

/// 系統時間往回調之後重新啟動：上次查的時間在未來，workflow 清單最晚一個間隔之後就重查（spec §15）。
#[tokio::test]
async fn 上次查的時間在未來時workflow清單最晚一個間隔後重查() {
    let h = quiet();
    h.drain().await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 1);
    h.clock.set_utc_now(start() - hours(5));
    h.restart().await;
    h.drain().await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 1);

    h.advance_in_steps(tuning::WORKFLOWS_REFRESH, mins(5)).await;

    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);
}

/// 靜音很久之後才取消：上一次送出的時間已經清理掉，等權限重試的 E4 保守地從現在起算一個間隔。
#[tokio::test]
async fn 上一次送出的時間被清理掉時從現在起算重試間隔() {
    let h = quiet();
    h.github.override_path(RUNS_PATH, |github, _| Ok(forbidden(github)));
    h.drain().await;
    h.post_and_drain(mute(fake_data::REPO_ID)).await;
    h.advance(tuning::CLEANUP_INTERVAL + mins(1)).await;

    h.post_and_drain(unmute(fake_data::REPO_ID)).await;
    assert_eq!(h.github.count(RUNS_PATH), 1);
    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL - mins(5), mins(5)).await;
    assert_eq!(h.github.count(RUNS_PATH), 1);
    h.advance(mins(5)).await;

    assert_eq!(h.github.count(RUNS_PATH), 2);
}

// ── E6：單筆 run ──────────────────────────────────────────────────

/// 排好的 E6 在送出之前，run 又回到第 1 頁：E4 已經看得到它，E6 不必送。
#[tokio::test]
async fn run回到第1頁後不送已經排好的單筆查詢() {
    let stuck = stuck_feature_run();
    let h = quiet();
    h.main.runs.lock().insert(0, stuck.clone());
    h.drain().await;
    push_off_first_page(&h.main, &stuck);
    h.main.runs.lock().push(yesterday_success());
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(shown_runs(&h), [stuck.id(), SUCCESS_ID]);

    h.main.older_runs.lock().clear();
    h.main.runs.lock().insert(0, stuck);
    h.advance_in_steps(tuning::QUIET_MAX * 2.0, tuning::ACTIVE_REPO_INTERVAL).await;

    assert_eq!(h.github.count(RUN_DETAIL_PATH), 0);
}

/// 等權限重試看的是送過的那一筆：同一個 repo 另一筆還沒查過的 run 照一般的間隔查。
#[tokio::test]
async fn 一筆單筆查詢等權限重試時另一筆照一般的間隔查() {
    let (first, second) = (stuck_feature_run(), stuck_feature_run().with("id", STUCK_NEXT_ID).with("run_number", 78));
    let h = EngineHarness::create(|h| h.main.runs.lock().extend([second.clone(), first.clone()]));
    h.github.override_path(RUN_DETAIL_PATH, |github, _| Ok(forbidden(github)));
    h.drain().await;
    h.main.runs.lock().pop();
    h.main.older_runs.lock().push(first);
    h.advance_in_steps(mins(6), tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 1);
    push_off_first_page(&h.main, &second);

    h.advance_in_steps(mins(10), tuning::ACTIVE_REPO_INTERVAL).await;

    let next = RUN_DETAIL_PATH.replace("9100", &STUCK_NEXT_ID.to_string());
    assert!(h.github.count(&next) > 0);
    assert_eq!(h.github.count(RUN_DETAIL_PATH), 1);
}

/// 暫停中，使用者操作之後的單筆查詢查到 404：同一個鍵較舊的失敗不立即接著查，等恢復（spec §6.2）。
#[tokio::test]
async fn 暫停中查到404不接著查下一筆失敗() {
    let failed = |id: i64, days| {
        let created = start() - TimeSpan::from_days(days);
        fake_data::run(id, id as i32, "completed", Some("failure"), created)
    };
    let h = write_support::create(|h| {
        *h.main.runs.lock() = vec![failed(NEWEST_FAILURE_ID, 1), failed(OLDER_FAILURE_ID, 2)];
    });
    h.drain().await;
    // 兩筆都離開第 1 頁，最新的那一筆已經被刪掉。
    h.main.runs.lock().clear();
    h.main.older_runs.lock().push(failed(OLDER_FAILURE_ID, 2));
    h.advance(tuning::QUIET_MAX).await;
    pause(&h).await;

    write_support::send(&h, WriteAction::RerunAll, NEWEST_FAILURE_ID).await;
    h.drain().await;

    let path = |id: i64| RUN_DETAIL_PATH.replace("9100", &id.to_string());
    assert_eq!(h.github.count(&path(NEWEST_FAILURE_ID)), 1);
    assert_eq!(h.github.count(&path(OLDER_FAILURE_ID)), 0);
}

/// 同一組裡還有別的失敗在第 1 頁時，這一組一定還算失敗：已經不在第 1 頁的那一筆不必查。
#[tokio::test]
async fn 同一組有失敗在第1頁時不查另一筆() {
    let failed = |id: i64, days| {
        let created = start() - TimeSpan::from_days(days);
        fake_data::run(id, id as i32, "completed", Some("failure"), created)
    };
    let newest = failed(NEWEST_FAILURE_ID, 1);
    let h = EngineHarness::create(|h| h.main.runs.lock().extend([newest.clone(), failed(OLDER_FAILURE_ID, 2)]));
    h.drain().await;
    h.main.remove_run(&newest);
    h.main.older_runs.lock().push(newest);

    h.advance_in_steps(tuning::FAILING_RUN_RECHECK * 2.0, mins(5)).await;

    assert_eq!(h.github.count(&RUN_DETAIL_PATH.replace("9100", &NEWEST_FAILURE_ID.to_string())), 0);
}

// ── E5：預設分支補抓 ──────────────────────────────────────────────

/// 等著再查的預設分支補抓，在 E4 看到結論之後就不必送。
#[tokio::test]
async fn 預設分支有結論後不送已經排好的補抓() {
    let h = EngineHarness::new();
    h.drain().await;
    assert_eq!(h.github.count(SEED_PATH), 1);
    h.main.runs.lock().push(yesterday_success());

    h.advance_in_steps(hours(2), mins(5)).await;

    assert_eq!(h.github.count(SEED_PATH), 1);
}

/// 補抓回權限不足的標示，在預設分支有結論、不再需要補抓之後就清掉：它已經不是目前的問題。
#[tokio::test]
async fn 不再需要補抓時清掉補抓的問題標示() {
    let h = EngineHarness::create(|h| h.github.override_path(SEED_PATH, |github, _| Ok(forbidden(github))));
    h.drain().await;
    assert!(h.repo_row(fake_data::REPO_ID).problem_note.is_some());
    h.main.runs.lock().push(yesterday_success());

    h.advance_in_steps(mins(10), mins(5)).await;

    assert_eq!(h.repo_row(fake_data::REPO_ID).problem_note, None);
}

/// 暫停中按 F5 不自動補抓（spec §6.2）。
#[tokio::test]
async fn 暫停中按f5不補抓預設分支() {
    let h = EngineHarness::create(|h| h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused));
    h.drain().await;

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert!(h.github.count(RUNS_PATH) > 0);
    assert_eq!(h.github.count(SEED_PATH), 0);
}

/// 補抓過仍沒有結論時一小時後再查（`SEED_RECHECK`）：中間暫停再恢復不提前，剛好滿一小時就送。
#[tokio::test]
async fn 補抓過的預設分支滿一小時才再補抓() {
    for (elapsed, expected) in [(tuning::SEED_RECHECK - secs(1), 1), (tuning::SEED_RECHECK, 2)] {
        let h = EngineHarness::new();
        h.drain().await;
        assert_eq!(h.github.count(SEED_PATH), 1);
        pause(&h).await;
        h.advance(elapsed).await;

        resume(&h).await;

        assert_eq!(h.github.count(SEED_PATH), expected, "{elapsed:?}");
    }
}

// ── 清理 ──────────────────────────────────────────────────────────

/// 超過保留期限的 run 只留還用得到的（spec §14.3）：監看中 repo 各鍵的 latest 與 lastDecisive 組、被標記的；
/// 功能分支上沒有人追蹤的，與靜音中 repo 的都刪掉。
#[tokio::test]
async fn 清理只留下監看中repo用得到的舊run() {
    const LATEST_ONLY: i64 = 9701;
    const DECISIVE_ONLY: i64 = 9702;
    const WATCHED: i64 = 9703;
    const UNTRACKED: i64 = 9704;
    const MUTED: i64 = 9705;
    const RECENT: i64 = 9709;
    let old = start() - TimeSpan::from_days(tuning::RUN_RETENTION_DAYS + 10);
    let run = |id: i64, status, conclusion, created| fake_data::run(id, id as i32, status, conclusion, created);
    let h = EngineHarness::create(|h| {
        let lint = fake_data::workflow_of(LINT_ID, "Lint", ".github/workflows/lint.yml", fake_data::REPO_NAME);
        h.main.workflows.lock().push(lint);
        h.main.runs.lock().extend([
            // CI：最新的是昨天取消的，最後的結論是很久以前的成功。Lint：只有很久以前取消的一筆。
            run(RECENT, "completed", Some("cancelled"), yesterday()).sha("feedfacefeedfacefeedfacefeedfacefeedface"),
            run(DECISIVE_ONLY, "completed", Some("success"), old),
            run(LATEST_ONLY, "completed", Some("cancelled"), old).workflow_id(LINT_ID),
            run(WATCHED, "in_progress", None, old).branch("feature/x").sha(fake_data::FEATURE_SHA),
            run(UNTRACKED, "completed", Some("success"), old).branch("feature/y").sha(fake_data::FEATURE_SHA),
        ]);
        add_other_repo(h).runs.lock().push(run(MUTED, "completed", Some("success"), old).in_repo(OTHER_ID, OTHER));
    });
    let other = h.github.world(OTHER);
    h.drain().await;
    h.post_and_drain(EngineCommand::SetWatched { run_id: WATCHED, watched: true }).await;
    // 第 1 頁的 run 一律保留：舊的都離開第 1 頁。
    for repo in [&h.main, &other] {
        let old: Vec<_> = repo.runs.lock().extract_if(.., |run| run.id() != RECENT).collect();
        repo.older_runs.lock().extend(old);
    }
    h.advance(tuning::QUIET_MAX).await;
    h.post_and_drain(mute(OTHER_ID)).await;
    let stored = |repo_id| {
        let mut ids: Vec<_> = h.cache.get_runs(repo_id).unwrap().iter().map(|run| run.id).collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(stored(fake_data::REPO_ID), [LATEST_ONLY, DECISIVE_ONLY, WATCHED, UNTRACKED, RECENT]);
    assert_eq!(stored(OTHER_ID), [MUTED]);

    h.advance(tuning::CLEANUP_INTERVAL).await;

    assert_eq!(stored(fake_data::REPO_ID), [LATEST_ONLY, DECISIVE_ONLY, WATCHED, RECENT]);
    // CI 的結論一直都在，不是刪掉之後才補抓回來的。
    assert_eq!(h.github.count(SEED_PATH), 0);
    assert!(stored(OTHER_ID).is_empty());
}

// ── 輔助 ──────────────────────────────────────────────────────────

async fn pause(h: &EngineHarness) {
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
}

async fn resume(h: &EngineHarness) {
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;
}

fn unmute(repo_id: i64) -> EngineCommand {
    EngineCommand::SetOverride { repo_id, value: RepoOverride::NONE }
}

/// 超過 90 天沒有 push、也沒有 run 的 repo（第 6 條）；workflow 還沒查過。
fn add_stale_repo(h: &EngineHarness) -> std::sync::Arc<RepoWorld> {
    let other = add_other_repo(h);
    other.set_pushed_at(yesterday() - TimeSpan::from_days(tuning::STALE_REPO_DAYS));
    other
}

/// `run` 被擠出 E4 第 1 頁，E6 仍查得到。
fn push_off_first_page(repo: &RepoWorld, run: &fake_data::Item) {
    repo.runs.lock().clear();
    repo.older_runs.lock().push(run.clone());
}
