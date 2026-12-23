//! 輪詢目標（`monitor_engine/targets.rs`）的補充測試，C# 版沒有對應的測試方法：故意放進移植錯誤時，翻譯過來的測試沒有抓到的地方。
//! 期望值照 C# 的原始碼（MonitorEngine.Targets.cs），同樣的情境也在 C# 版的引擎上跑過，結果相同。repo 分類與排程的在 repos.rs。

use std::sync::Arc;

use iigy_core::auth::AuthStatus;
use iigy_core::cancel::Cancel;
use iigy_core::discovery::SkipReason;
use iigy_core::engine::{ActionBlock, EngineCommand, LoadingProgress};
use iigy_core::github::WriteAction;
use iigy_core::models::{RefreshMode, RepoCategory, RepoOverride};
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::engine_harness::{
    LIST_A_PATH, PROBE_A_PATH, PULLS_PATH, RUNS_PATH, SEED_PATH, WORKFLOWS_PATH, other_fake_token, start,
    stuck_feature_run,
};
use iigy_test_support::fake_data::Item;
use iigy_test_support::fake_github::API_BASE;
use iigy_test_support::{EngineHarness, FAKE_TOKEN, FakeGitHub, Reply, RepoWorld, fake_data, settle};
use serde_json::json;
use tokio::task::JoinHandle;

use super::review_early::last_authorization;
use super::write_support::{self, FAILED_DETAIL_PATH, FAILED_RUN_ID};

const RATE_LIMIT_PATH: &str = "/rate_limit";
const SECOND_PAGE: &str = "/user/repos?affiliation=owner,organization_member&per_page=100&page=2";
const LIST_B_PATH: &str = "/user/repos?affiliation=collaborator&per_page=100";
pub(super) const PROBE_B_PATH: &str = "/user/repos?affiliation=collaborator&sort=pushed&per_page=100";
const JOBS_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9001/jobs?filter=latest&per_page=100";
pub(super) const RUN_DETAIL_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9100";
pub(super) const PR_SEED_PATH: &str =
    "/repos/octo-org/sample-app/actions/runs?head_sha=1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d&per_page=30";

/// 預設 repo 改名後的名稱。
const NEW_NAME: &str = "octo-org/renamed-app";

/// 同一個組織的第二個 repo。
pub(super) const OTHER_ID: i64 = 2002;
pub(super) const OTHER: &str = "octo-org/other-app";

/// carol 的協作 repo。
const TOOL_ID: i64 = 2006;
const TOOL: &str = "carol/shared-tool";
const CAROL_ID: i64 = 4001;

/// 另一個帳號。
const BOB_ID: i64 = 1002;
const BOB_LOGIN: &str = "bob";
const BOB_REPO_ID: i64 = 2050;
const BOB_REPO: &str = "bob/tool";

/// [`yesterday_success`] 與 [`stuck_feature_run`] 的 run id，第二個 workflow 的 id。
pub(super) const SUCCESS_ID: i64 = 9001;
const STUCK_ID: i64 = 9100;
const LINT_ID: i64 = 161_336;

/// 無法分類的 403（不是限流、也不是「Resource not accessible by」，spec §6.4 第 4 列）。
const FORBIDDEN_BY_POLICY: &str = "Forbidden by organization policy";

/// E1 的回應在送出多久之後才回來；比請求的逾時短。
const ANSWER_DELAY: TimeSpan = TimeSpan::from_secs(20);

/// 等重試的測試每次推進的時間。
const RETRY_STEP: TimeSpan = TimeSpan::from_mins(5);

/// 每一次完整清單的請求有沒有帶 ETag。
fn list_requests_with_etag(h: &EngineHarness) -> Vec<bool> {
    let requests = h.github.requests();
    let list = requests.iter().filter(|request| request.url.path_and_query() == LIST_A_PATH);
    list.map(|request| request.header("If-None-Match").is_some()).collect()
}

/// 快取項還在、repo 卻不在本地（例如資料表被外部清掉）：這一輪的 304 對不上，不算抓完；
/// 下一次不帶 ETag 重抓，否則會一直拿到 304，清單永遠補不回來（spec §4.1 分頁）。
#[tokio::test]
async fn 清單回304卻對不上本地資料時下一次不帶etag重抓() {
    let h = EngineHarness::new();
    h.drain().await;
    h.execute("DELETE FROM repos;");
    h.restart().await;
    h.drain().await;
    assert!(!h.last().repo_list_fetched);
    assert!(h.last().repos.is_empty());

    h.advance(tuning::QUIET_MAX).await;

    assert_eq!(list_requests_with_etag(&h), [false, true, false]);
    assert!(h.last().repo_list_fetched);
    assert!(h.last().repos.iter().any(|row| row.repo.id == fake_data::REPO_ID));
}

/// 等錯誤重試的目標被暫停移出排程再排回去：重試間隔從上一次送出起算，不從恢復的時間起算（spec §6.1）。
#[tokio::test]
async fn 等錯誤重試的探測暫停再恢復後從上一次送出起算重試間隔() {
    let h = EngineHarness::create(|h| h.github.override_error(PROBE_A_PATH, 403, "Forbidden by organization policy"));
    h.drain().await;
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(PROBE_A_PATH), 1);
    let half = tuning::PERMISSION_RETRY_INTERVAL / 2.0;
    h.advance_in_steps(half, RETRY_STEP).await;

    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;

    h.advance_in_steps(half - RETRY_STEP, RETRY_STEP).await;
    assert_eq!(h.github.count(PROBE_A_PATH), 1);
    h.advance(RETRY_STEP).await;
    assert_eq!(h.github.count(PROBE_A_PATH), 2);
}

/// 分頁期間資料變動時同一個 run 會在一頁裡出現兩次：留 attempt 較新、再來是 updated_at 較晚的那一份，和先後無關。
#[tokio::test]
async fn 同一頁出現兩次的run留較新的那一份() {
    let created = start() - TimeSpan::from_days(1);
    let later = created + TimeSpan::from_mins(5);
    let running = || fake_data::run(9001, 42, "in_progress", None, created);
    let failed = || fake_data::run(9001, 42, "completed", Some("failure"), created).updated(later);
    // 第二次 attempt 的 updated_at 比較早：先比 attempt。
    let rerun = || fake_data::run(9001, 42, "completed", Some("success"), created).attempt(2);

    for (page, attempt, conclusion) in [
        ([failed(), rerun()], 2, "success"),
        ([rerun(), failed()], 2, "success"),
        ([running(), failed()], 1, "failure"),
        ([failed(), running()], 1, "failure"),
    ] {
        let h = EngineHarness::create(|h| h.main.runs.lock().extend(page));
        h.drain().await;

        let last = h.last();
        let [row] = last.rows.as_slice() else { panic!("清單要剛好一列：{:?}", last.rows) };
        assert_eq!((row.run.run_attempt, row.run.conclusion.as_deref()), (attempt, Some(conclusion)));
    }
}

/// 啟動時依 repo id 由小到大排入，不是資料庫讀出來的名稱順序：同一刻到期、同一級的依排入順序送出。
#[tokio::test]
async fn 重新啟動時依repo_id的順序查各個repo() {
    const OTHER_RUNS_PATH: &str = "/repos/octo-org/other-app/actions/runs?per_page=30";

    // 名稱排在預設 repo 前面，id 排在後面。
    let h = EngineHarness::create(|h| {
        h.github.add_repo(fake_data::repo(fake_data::REPO_ID + 1, "octo-org/other-app", Some(start())));
    });
    h.drain().await;
    let before = h.github.api_requests().len();

    h.restart().await;
    h.drain().await;

    let requests = h.github.api_requests();
    let runs = requests[before..].iter().filter(|path| [RUNS_PATH, OTHER_RUNS_PATH].contains(&path.as_str()));
    assert_eq!(runs.collect::<Vec<_>>(), [RUNS_PATH, OTHER_RUNS_PATH]);
}

// ── E1：驗證帳號 ──────────────────────────────────────────────────

/// 進入未登入之後，每 `AUTH_RECHECK_INTERVAL` 在本機重新取得一次 token：從 E1 的回應回來的那一刻起算，不是送出的時間（spec §13.2）。
#[tokio::test]
async fn 進入未登入後的定期檢查從e1的回應回來時起算() {
    for scenario in ["啟動時收到401", "未登入時重新檢查遇到5xx", "已登入時重新檢查收到401"] {
        let h = quiet();
        match scenario {
            "啟動時收到401" => h.github.override_times("/user", 1, |github, _| Ok(bad_credentials(github))),
            "未登入時重新檢查遇到5xx" => {
                sign_out(&h).await;
                h.github.override_times("/user", 1, |github, _| Ok(server_error(github)));
                h.engine().post(EngineCommand::RecheckAuth);
                h.tokens.returns(FAKE_TOKEN);
            }
            _ => {
                h.drain().await;
                h.github.override_times("/user", 1, |github, _| Ok(bad_credentials(github)));
                h.engine().post(EngineCommand::RecheckAuth);
                h.tokens.returns(FAKE_TOKEN);
            }
        }
        // 收到 401 時重新取得的仍是同一把。
        h.tokens.returns(FAKE_TOKEN);
        step_answered_after(&h, "/user", ANSWER_DELAY).await;
        assert_eq!(h.last().auth, AuthStatus::Unauthorized, "{scenario}");
        let calls = h.tokens.calls();

        h.advance(tuning::AUTH_RECHECK_INTERVAL - ANSWER_DELAY).await;
        assert_eq!(h.tokens.calls(), calls, "{scenario}");
        h.tokens.returns(FAKE_TOKEN);
        h.advance(ANSWER_DELAY).await;
        assert_eq!(h.tokens.calls(), calls + 1, "{scenario}");
    }
}

/// 已登入時「重新檢查」的 E1 是單一請求；遇到限流時等暫停結束再送這一次，不擋其他輪詢（spec §13.2 第 3 點）。
#[tokio::test]
async fn 已登入時重新檢查遇到限流就等暫停結束再送一次() {
    let h = quiet();
    h.drain().await;
    h.github.override_times("/user", 1, |github, _| {
        Ok(github.error(403, "You have exceeded a secondary rate limit", &[("Retry-After", "60")]))
    });
    h.tokens.returns(FAKE_TOKEN);

    h.post_and_drain(EngineCommand::RecheckAuth).await;
    assert_eq!(h.github.count("/user"), 2);
    assert_eq!(h.last().auth, AuthStatus::Ok);

    h.advance_in_steps(mins(5), mins(1)).await;
    assert_eq!(h.github.count("/user"), 3);
}

/// 「重新檢查」的 E1 還在路上時，使用者操作用同一把 token 收到 401 而進入未登入：這次 200 不算數，帳號也不更新（spec §13.2）。
#[tokio::test]
async fn 重新檢查的e1不算數時不更新帳號() {
    let h = quiet();
    h.drain().await;
    h.tokens.returns(FAKE_TOKEN);
    h.engine().post(EngineCommand::RecheckAuth);
    h.github.set_user(fake_data::user_of(fake_data::MY_ID, "alice-renamed"));
    let user = h.github.hold_path("/user");
    let recheck = spawn_step(&h);
    settle().await;
    assert!(user.is_seen());
    h.github.override_path(JOBS_PATH, |github, _| Ok(bad_credentials(github)));
    h.tokens.returns(FAKE_TOKEN);
    h.engine().copy_failed_log(fake_data::REPO_ID, SUCCESS_ID, &Cancel::none()).await.unwrap();

    user.release();
    recheck.await.unwrap();

    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(h.cache.get_account().unwrap().unwrap().login, fake_data::MY_LOGIN);
}

/// E1 還在路上時，使用者操作用同一把 token 收到 401、換到新的 token：這次 200 不算驗證了新的那一把，下一步再用它驗證（spec §13.2）。
#[tokio::test]
async fn 驗證的e1回來時使用者操作已經換到新token就再驗證一次() {
    let h = quiet();
    h.drain().await;
    h.restart().await;
    let requests = h.github.api_requests().len();
    let user = h.github.hold_path("/user");
    let verify = spawn_step(&h);
    settle().await;
    assert!(user.is_seen());
    h.github.override_times(JOBS_PATH, 1, |github, _| Ok(bad_credentials(github)));
    h.tokens.returns(&other_fake_token());
    h.engine().copy_failed_log(fake_data::REPO_ID, SUCCESS_ID, &Cancel::none()).await.unwrap();

    user.release();
    verify.await.unwrap();
    assert_eq!(h.github.api_requests().split_off(requests), ["/user", JOBS_PATH, JOBS_PATH]);
    h.step().await;

    assert_eq!(h.github.api_requests().split_off(requests + 3), ["/user"]);
    assert_eq!(last_authorization(&h), format!("Bearer {}", other_fake_token()));
    h.drain().await;
    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert!(h.last().repo_list_fetched);
}

/// 驗證成功之後，退避的間隔重設：下一次換到新的 token 又遇到 5xx 時，從最短的間隔開始。
#[tokio::test]
async fn 驗證成功後下一次驗證失敗的退避從最短的間隔開始() {
    let h = quiet();
    h.github.override_times("/user", 2, |github, _| Ok(server_error(github)));
    h.drain().await;
    let first = until_next(&h, "/user").await;
    let second = until_next(&h, "/user").await;
    assert!(second > first);
    h.drain().await;
    assert!(h.last().repo_list_fetched);

    h.github.override_times("/user", 1, |github, _| Ok(server_error(github)));
    h.tokens.returns(&other_fake_token());
    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_eq!(until_next(&h, "/user").await, first);
}

/// 已登入時的「重新檢查」還沒送出就換到新的 token：驗證新的那一次就夠了，不再多送一次。
#[tokio::test]
async fn 重新檢查還沒送出就換到新token時只驗證一次() {
    let h = quiet();
    h.drain().await;
    h.tokens.returns(FAKE_TOKEN).returns(&other_fake_token());

    h.engine().post(EngineCommand::RecheckAuth);
    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_eq!(h.github.count("/user"), 2);
    assert_eq!(h.last().auth, AuthStatus::Ok);
}

/// 恢復登入時照「恢復輪詢」全量刷新：還沒到期的探測也立即送（spec §13.2 第 3 點）。
#[tokio::test]
async fn 恢復登入時立即全量刷新() {
    let h = quiet();
    sign_out(&h).await;
    let probes = h.github.count(PROBE_A_PATH);

    h.tokens.returns(&other_fake_token());
    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert_eq!(h.github.count(PROBE_A_PATH), probes + 1);
}

/// 未登入期間重建了資料庫：排程與 repo 清單都是空的，恢復登入時要把週期性的目標排回去，不然清單永遠是空的。
#[tokio::test]
async fn 未登入期間重建資料庫後恢復登入會重新抓完整清單() {
    let h = quiet();
    sign_out(&h).await;
    h.corrupt_table("repo_overrides");
    h.engine().post(mute(fake_data::REPO_ID + 1));
    h.step().await;
    assert_eq!(h.engine().database_rebuild_count(), 1);
    assert!(h.last().repos.is_empty());

    h.tokens.returns(&other_fake_token());
    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert!(h.last().repo_list_fetched);
    assert_eq!(listed_repos(&h), [fake_data::REPO_ID]);
}

/// 換帳號時改讀新帳號存過的 push 權限（第二階段 spec §4.1）：換回來時清單不再帶權限，仍照上次存的停用。
#[tokio::test]
async fn 換回原本的帳號時讀回它存過的push權限() {
    let h = EngineHarness::create(|h| {
        h.change_settings(|settings| settings.allow_write_actions = true);
        h.main.runs.lock().push(yesterday_success());
        h.main.repo.set("permissions", json!({ "admin": false, "push": false, "pull": true }));
    });
    h.drain().await;
    let rerun = |h: &EngineHarness| h.last().actions[&SUCCESS_ID].rerun_all;
    let blocked = rerun(&h);
    assert_ne!(blocked, ActionBlock::None);
    h.main.repo.set("permissions", serde_json::Value::Null);
    switch_to_bob(&h).await;
    assert_eq!(rerun(&h), ActionBlock::None);

    h.github.set_user(fake_data::user());
    h.tokens.returns(FAKE_TOKEN);
    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_eq!(rerun(&h), blocked);
}

/// 進行到一半的完整重抓混了舊帳號的分頁：換帳號時放棄，從第 1 頁重來。
#[tokio::test]
async fn 換帳號時放棄抓到一半的完整清單() {
    let h = quiet();
    link_first_page_once(&h, SECOND_PAGE);
    h.step_until(|h| h.github.count(LIST_A_PATH) == 1).await;

    switch_to_bob(&h).await;

    assert_eq!(h.github.count(LIST_A_PATH), 2);
    assert_eq!(h.github.count(SECOND_PAGE), 0);
    assert!(h.last().repo_list_fetched);
}

/// 程式沒開的時候換了帳號：這次執行第一次驗證不算換帳號，第一次看到的 repo 界線仍是程式啟動時間（spec §9.3）。
#[tokio::test]
async fn 啟動時第一次驗證就是另一個帳號時界線仍是啟動時間() {
    let h = quiet();
    h.drain().await;
    let other = add_other_repo(&h);
    h.github.set_user(fake_data::user_of(BOB_ID, BOB_LOGIN));
    h.github.override_times("/user", 1, |github, _| Ok(server_error(github)));
    h.restart().await;
    h.drain().await;
    // 啟動之後、驗證成功之前完成的失敗。
    let restarted = h.clock.utc_now();
    other.runs.lock().push(other_run(9301, "failure", restarted + secs(10)));

    h.advance(mins(2)).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), ["失敗：octo-org/other-app · CI #9301"]);
}

/// E10 的額度讀內容：回應的標頭沒有額度時也看得到（啟動時的一次與離線探測）。
#[tokio::test]
async fn 額度查詢的內容用來更新額度() {
    let body =
        json!({ "resources": { "core": { "limit": 5000, "remaining": 1234, "used": 3766, "reset": 1_800_000_000 } } });
    let plain = move || Ok(Reply::json(200, body.to_string()));
    let remaining = |h: &EngineHarness| h.last().rate_limit.as_ref().and_then(|limit| limit.remaining);

    let h = quiet();
    let reply = plain.clone();
    h.github.override_path(RATE_LIMIT_PATH, move |_, _| reply());
    h.step_until(|h| h.github.count(RATE_LIMIT_PATH) == 1).await;
    assert_eq!(remaining(&h), Some(1234));

    h.drain().await;
    assert_ne!(remaining(&h), Some(1234));
    h.github.set_network_down(true);
    for _ in 0..tuning::OFFLINE_THRESHOLD {
        h.post_and_drain(EngineCommand::RefreshAll).await;
    }
    assert!(h.last().offline);
    h.github.set_network_down(false);
    h.advance_clock(tuning::OFFLINE_PROBE_MAX).await;
    h.step().await;
    assert_eq!(remaining(&h), Some(1234));
}

/// 離線探測每次失敗間隔加倍，最長 `OFFLINE_PROBE_MAX`（spec §6.4「從 30 秒起倍增到 300 秒」）。
#[tokio::test]
async fn 離線探測的間隔倍增到上限為止() {
    let h = quiet();
    h.drain().await;
    h.github.set_network_down(true);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    while !h.last().offline {
        h.advance(secs(5)).await;
    }

    let mut intervals = Vec::new();
    for _ in 0..6 {
        intervals.push(until_next(&h, RATE_LIMIT_PATH).await);
    }

    // 第一個是從轉成離線起算。
    assert_eq!(intervals, [30, 60, 120, 240, 300, 300].map(secs));
}

// ── E2：探測 ──────────────────────────────────────────────────────

/// 回應的 x-poll-interval 比自己的間隔長時照它（spec §4.1）：每一種週期性的目標都一樣。
#[tokio::test]
async fn 每一種目標的下次間隔都不短於x_poll_interval() {
    const HEADER: TimeSpan = TimeSpan::from_hours(2);
    let paths = [PROBE_A_PATH, LIST_A_PATH, WORKFLOWS_PATH, RUNS_PATH, PULLS_PATH, SEED_PATH, RUN_DETAIL_PATH];
    // 預設分支沒有結論（E5 每小時再查）、功能分支有一筆不在第 1 頁的進行中 run（E6）。
    let stuck = stuck_feature_run();
    let h = EngineHarness::create(|h| h.main.runs.lock().push(stuck.clone()));
    for path in paths {
        h.github.add_header(path, "X-Poll-Interval", &(HEADER.total_seconds() as i64).to_string());
    }
    h.drain().await;
    h.main.runs.lock().clear();
    h.main.older_runs.lock().push(stuck);
    h.advance_in_steps(HEADER, mins(5)).await;
    // E6 在 E4 第 2 次回應之後才排，第一次在一個安靜間隔之後送。
    h.advance(tuning::QUIET_MAX).await;
    let counts = paths.map(|path| h.github.count(path));
    assert_eq!(counts, [2, 2, 2, 2, 2, 2, 1]);

    h.advance_in_steps(HEADER - mins(15), mins(5)).await;
    assert_eq!(paths.map(|path| h.github.count(path)), counts);

    h.advance_in_steps(mins(20), mins(5)).await;
    assert_eq!(paths.map(|path| h.github.count(path)), counts.map(|count| count + 1));
}

/// 權限錯誤的探測重試成功之後就不再等重試：F5 立即送。
#[tokio::test]
async fn 探測重試成功之後f5立即送探測() {
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().push(yesterday_success());
        h.github.override_times(PROBE_A_PATH, 1, |github, _| Ok(forbidden(github)));
    });
    h.drain().await;
    h.advance(tuning::PROBE_INTERVAL).await;
    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, mins(5)).await;
    assert_eq!(h.github.count(PROBE_A_PATH), 2);

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.count(PROBE_A_PATH), 3);
}

/// 清單的權限錯誤也一樣：重試成功之後開啟 repo 管理頁，立即開一輪。
#[tokio::test]
async fn 完整清單重試成功之後開啟repo管理頁立即開一輪() {
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().push(yesterday_success());
        h.github.override_times(LIST_A_PATH, 1, |github, _| Ok(forbidden(github)));
    });
    h.drain().await;
    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, mins(5)).await;
    assert_eq!(h.github.count(LIST_A_PATH), 2);

    h.post_and_drain(EngineCommand::RepoManagerOpened).await;

    assert_eq!(h.github.count(LIST_A_PATH), 3);
    assert_eq!(h.github.count(LIST_B_PATH), 1);
}

/// 只因為強制納入協作 repo 才需要探測 B：取消之後，已經排好的那一次也不送。
#[tokio::test]
async fn 不再需要清單b之後已經排好的探測b不送() {
    let h = quiet();
    h.github.add_collaborated_repo(fake_data::repo(TOOL_ID, TOOL, Some(yesterday())).owner(CAROL_ID, "User"));
    h.post_and_drain(EngineCommand::RepoManagerOpened).await;
    let force = |force_included| {
        let value = RepoOverride { muted: false, force_included };
        EngineCommand::SetOverride { repo_id: TOOL_ID, value }
    };
    h.post_and_drain(force(true)).await;
    assert_eq!(h.github.count(PROBE_B_PATH), 1);

    h.post_and_drain(force(false)).await;
    h.advance_in_steps(mins(5), tuning::PROBE_INTERVAL).await;

    assert_eq!(h.github.count(PROBE_B_PATH), 1);
}

/// 清單 A 已經有的 repo 也出現在清單 B 時維持原本的類別（spec §5.1），不會因此變成協作 repo 而略過。
#[tokio::test]
async fn 探測b看到清單a的repo時維持原本的類別() {
    let h = quiet();
    let listed = h.github.add_collaborated_repo(h.main.repo.clone());
    h.github.add_collaborated_repo(fake_data::repo(TOOL_ID, TOOL, Some(yesterday())).owner(CAROL_ID, "User"));
    h.post_and_drain(EngineCommand::RepoManagerOpened).await;
    let value = RepoOverride { muted: false, force_included: true };
    h.post_and_drain(EngineCommand::SetOverride { repo_id: TOOL_ID, value }).await;
    assert_eq!(listed.id(), fake_data::REPO_ID);
    assert_eq!(h.github.count(PROBE_B_PATH), 1);

    let row = h.repo_row(fake_data::REPO_ID);
    assert_eq!((row.monitored, row.repo.category), (true, RepoCategory::Organization));
    assert_eq!(h.repo_row(TOOL_ID).repo.category, RepoCategory::Collaborator);
}

/// 探測看到的 push 權限立即生效，不等下一次完整重抓（第二階段 spec §4.1）。
#[tokio::test]
async fn 探測回應的push權限立即反映在可操作性() {
    let set_push = |h: &EngineHarness, push: bool| {
        h.main.repo.set("permissions", json!({ "admin": false, "push": push, "pull": true }));
    };
    let h = EngineHarness::create(|h| {
        h.change_settings(|settings| settings.allow_write_actions = true);
        h.main.runs.lock().push(yesterday_success());
        set_push(h, true);
    });
    h.drain().await;
    let rerun = |h: &EngineHarness| h.last().actions[&SUCCESS_ID].rerun_all;
    assert_eq!(rerun(&h), ActionBlock::None);

    set_push(&h, false);
    h.advance(tuning::PROBE_INTERVAL).await;

    assert_eq!(h.github.count(LIST_A_PATH), 1);
    assert_ne!(rerun(&h), ActionBlock::None);
}

/// 探測發現改名之後，使用者操作立即用新的名稱組網址。
#[tokio::test]
async fn 探測發現改名後複製log立即用新名稱() {
    let h = quiet();
    h.drain().await;
    h.github.rename(fake_data::REPO_NAME, NEW_NAME);
    h.advance_clock(tuning::PROBE_INTERVAL).await;
    h.step_until(|h| h.github.count(PROBE_A_PATH) == 1).await;

    h.engine().copy_failed_log(fake_data::REPO_ID, SUCCESS_ID, &Cancel::none()).await.unwrap();

    let jobs = h.github.api_requests().into_iter().find(|path| path.contains("/jobs?")).unwrap();
    assert!(jobs.starts_with(&format!("/repos/{NEW_NAME}/")), "{jobs}");
}

/// 改名與 push 在同一次探測裡看到時，舊網址的快取照樣刪掉、舊的問題照樣清掉，用新名稱立即重送。
#[tokio::test]
async fn 改名同時有新的push時也刪掉舊網址的快取() {
    let h = quiet();
    h.drain().await;
    let old_url = format!("{API_BASE}{RUNS_PATH}");
    assert!(h.cache.get(&old_url).unwrap().is_some());
    h.github.rename(fake_data::REPO_NAME, NEW_NAME);
    h.main.set_pushed_at(h.clock.utc_now());

    h.advance(tuning::PROBE_INTERVAL).await;

    assert!(h.cache.get(&old_url).unwrap().is_none());
    assert_eq!(h.github.count(&runs_path(NEW_NAME)), 1);
    assert_eq!(h.github.count(&workflows_path(NEW_NAME)), 1);
}

/// 改名時清掉舊名稱留下的問題標示（spec §5.4），不等新名稱的第一次成功。
#[tokio::test]
async fn 改名後清掉舊名稱的問題標示() {
    let h = quiet();
    h.github.override_path(RUNS_PATH, |github, _| Ok(forbidden(github)));
    h.drain().await;
    assert!(h.repo_row(fake_data::REPO_ID).problem_note.is_some());
    h.github.rename(fake_data::REPO_NAME, NEW_NAME);
    h.github.override_path(&runs_path(NEW_NAME), |github, _| Ok(server_error(github)));

    h.advance(tuning::PROBE_INTERVAL).await;

    assert_eq!(h.github.count(&runs_path(NEW_NAME)), 1);
    assert_eq!(h.repo_row(fake_data::REPO_ID).problem_note, None);
}

/// 改名後舊名稱沒有轉址、直接回 404：完整重抓用新名稱重送，不標示「沒有 Actions 權限」（那是名稱沒變時才判定的，spec §5.4）。
#[tokio::test]
async fn 改名後舊名稱回404時不標示權限問題() {
    let h = quiet();
    h.drain().await;
    let before = h.snapshots().len();
    // 探測先擋掉，由完整重抓發現改名。
    h.github.override_path(PROBE_A_PATH, |github, _| Ok(forbidden(github)));
    h.advance(tuning::PROBE_INTERVAL).await;
    h.github.rename(fake_data::REPO_NAME, NEW_NAME);
    h.github.override_path(RUNS_PATH, |github, _| Ok(github.error(404, "Not Found", &[])));

    h.advance_in_steps(tuning::QUIET_MAX, tuning::PROBE_INTERVAL).await;

    assert_eq!(h.github.count(LIST_A_PATH), 2);
    assert_eq!(h.github.count(&runs_path(NEW_NAME)), 1);
    let snapshots = h.snapshots().split_off(before);
    assert!(snapshots.iter().flat_map(|snapshot| snapshot.repos.iter()).all(|row| row.problem_note.is_none()));
}

/// 改名時只重送本來就該送的：workflow 清單還沒查過就不送 E4，PR 追蹤停用就不送 E7。
#[tokio::test]
async fn 改名時不送還不能送的目標() {
    let h = EngineHarness::create(|h| h.github.override_path(WORKFLOWS_PATH, |github, _| Ok(server_error(github))));
    h.drain().await;
    h.github.rename(fake_data::REPO_NAME, NEW_NAME);
    h.github.override_path(&workflows_path(NEW_NAME), |github, _| Ok(server_error(github)));
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(&workflows_path(NEW_NAME)), 1);
    assert_eq!(h.github.count(&runs_path(NEW_NAME)), 0);

    let h = quiet();
    h.github.override_path(PULLS_PATH, |github, _| Ok(forbidden(github)));
    h.drain().await;
    h.github.rename(fake_data::REPO_NAME, NEW_NAME);
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(&runs_path(NEW_NAME)), 1);
    assert_eq!(h.github.count(&pulls_path(NEW_NAME)), 0);
}

/// 新的 push 立即重查，但等錯誤重試的目標不提前（spec §6.1）；workflow 清單還沒查過時不送 E4。
#[tokio::test]
async fn 新的push不提前重送等錯誤重試的目標() {
    for (held, expected) in [(WORKFLOWS_PATH, [1, 0, 1]), (RUNS_PATH, [2, 1, 2]), (PULLS_PATH, [2, 2, 1])] {
        let h = quiet();
        h.github.override_path(held, |github, _| Ok(forbidden(github)));
        h.drain().await;
        h.main.set_pushed_at(h.clock.utc_now());

        h.advance(tuning::PROBE_INTERVAL).await;

        assert_eq!([WORKFLOWS_PATH, RUNS_PATH, PULLS_PATH].map(|path| h.github.count(path)), expected, "{held}");
    }
}

/// 剛 push 的 repo 的 E4 先送（spec §6.3 的優先序）：原本就在監看的，和因為這次 push 才開始監看的都一樣。
#[tokio::test]
async fn 剛push的repo先查() {
    for newly_monitored in [false, true] {
        let h = quiet();
        let old = start() - TimeSpan::from_days(tuning::STALE_REPO_DAYS + 1);
        let other = add_other_repo(&h);
        if newly_monitored {
            other.set_pushed_at(old);
        } else {
            other.runs.lock().push(other_run(9301, "success", yesterday()));
        }
        h.drain().await;
        assert_eq!(h.repo_row(OTHER_ID).monitored, !newly_monitored);
        let requests = h.github.api_requests().len();
        other.set_pushed_at(h.clock.utc_now() + mins(1));

        // 這一刻主要的 repo 也剛好到期，而且排得比較早。
        h.advance(tuning::QUIET_MAX).await;

        let requests = h.github.api_requests().split_off(requests);
        let runs: Vec<_> = requests.into_iter().filter(|path| path.contains("/actions/runs?per_page=30")).collect();
        assert_eq!(runs, [runs_path(OTHER), RUNS_PATH.to_owned()], "{newly_monitored}");
    }
}

// ── repo 完整清單 ─────────────────────────────────────────────────

/// Link 的 next 一直指回同一頁時就停，不會一直繞。第 1 頁的網址沒有主機、next 有，所以第 2 次才認得出抓過了。
#[tokio::test]
async fn 清單的下一頁指回抓過的分頁時就結束這一輪() {
    let h = quiet();
    let body = json!([h.main.repo.to_value()]);
    let link = format!("<{API_BASE}{LIST_A_PATH}>; rel=\"next\"");
    h.github.override_path(LIST_A_PATH, move |github, _| Ok(github.json(200, &body, &[("Link", &link)])));

    h.drain().await;

    assert_eq!(h.github.count(LIST_A_PATH), 2);
    assert!(h.last().repo_list_fetched);
}

/// 分頁中途失敗的那一輪不算數，但已經抓到的分頁照常寫入（spec §5.4）。
#[tokio::test]
async fn 清單分頁中途失敗時已抓到的分頁照常寫入() {
    let h = quiet();
    link_first_page_once(&h, SECOND_PAGE);
    h.github.override_path(SECOND_PAGE, |github, _| Ok(server_error(github)));

    h.drain().await;

    assert!(!h.last().repo_list_fetched);
    assert_eq!(listed_repos(&h), [fake_data::REPO_ID]);
    assert!(h.github.count(RUNS_PATH) > 0);
}

/// 清單 A 的 304 對不上本地資料：這一輪已經不完整，不接著抓清單 B。
#[tokio::test]
async fn 清單a對不上本地資料時不接著抓清單b() {
    let h = EngineHarness::create(|h| {
        h.change_settings(|settings| settings.include_collaborator_repos = true);
        h.main.runs.lock().push(yesterday_success());
    });
    h.drain().await;
    assert_eq!(h.github.count(LIST_B_PATH), 1);
    h.execute("DELETE FROM repos;");
    h.restart().await;

    h.drain().await;

    assert_eq!(h.github.count(LIST_A_PATH), 2);
    assert_eq!(h.github.count(LIST_B_PATH), 1);
}

/// 清單 B 只在開啟 repo 管理頁時抓一次：之後的完整重抓沒有抓清單 B，協作 repo 不算消失（spec §5.4）。
#[tokio::test]
async fn 沒抓清單b的那幾輪不移除協作repo() {
    let h = quiet();
    h.github.add_collaborated_repo(fake_data::repo(TOOL_ID, TOOL, Some(yesterday())).owner(CAROL_ID, "User"));
    h.post_and_drain(EngineCommand::RepoManagerOpened).await;
    let rounds = h.github.count(LIST_A_PATH);

    h.advance_in_steps(tuning::REPO_LIST_REFRESH * 3.0, mins(5)).await;

    assert_eq!(h.github.count(LIST_A_PATH), rounds + 3);
    assert_eq!(h.github.count(LIST_B_PATH), 1);
    assert_eq!(listed_repos(&h), [TOOL_ID, fake_data::REPO_ID]);
}

/// 開啟 repo 管理頁要的清單 B 中途失敗：要求留著，下一輪照樣帶上，抓完一輪才算數（spec §5.1）。
#[tokio::test]
async fn 清單b抓不完時下一輪再抓一次() {
    let h = quiet();
    h.drain().await;
    h.github.override_times(LIST_B_PATH, 1, |github, _| Ok(server_error(github)));

    h.post_and_drain(EngineCommand::RepoManagerOpened).await;
    assert_eq!(h.github.count(LIST_B_PATH), 1);
    h.advance_in_steps(tuning::REPO_LIST_REFRESH * 2.0, mins(5)).await;

    assert_eq!(h.github.count(LIST_B_PATH), 2);
}

/// 換帳號之後的第一輪抓不完：之後才看到的 repo 仍以換帳號的時間為界線（spec §9.3），換之前完成的失敗不通知，之後完成的照常。
#[tokio::test]
async fn 換帳號後第一輪清單失敗時界線仍留到抓完一輪() {
    let h = quiet();
    // 探測先擋掉，新的 repo 只有完整清單看得到。
    h.github.override_path(PROBE_A_PATH, |github, _| Ok(forbidden(github)));
    h.drain().await;
    h.advance(mins(10)).await;
    let switched_at = h.clock.utc_now();
    let failed = [other_run(9302, "failure", switched_at + mins(5)), other_run(9301, "failure", switched_at - mins(5))];
    add_other_repo(&h).runs.lock().extend(failed);
    switch_to_bob(&h).await;
    link_first_page_once(&h, SECOND_PAGE);
    h.github.override_times(SECOND_PAGE, 1, |github, _| Ok(server_error(github)));
    h.advance_in_steps(hours(1), mins(5)).await;
    assert_eq!(h.github.count(SECOND_PAGE), 1);
    assert_eq!(listed_repos(&h), [fake_data::REPO_ID]);

    h.advance_in_steps(hours(2), mins(5)).await;

    assert!(h.repo_row(OTHER_ID).monitored);
    assert!(shown_runs(&h).contains(&9301));
    assert_eq!(toast_titles(&h), ["失敗：octo-org/other-app · CI #9302"]);
}

/// 執行中重建資料庫之後的第一輪抓不完：重建前的界線（取消靜音的時間）留到抓完一輪，靜音期間完成的失敗不通知。
#[tokio::test]
async fn 重建資料庫後第一輪清單失敗時沿用重建前的界線() {
    let h = quiet();
    h.github.override_path(PROBE_A_PATH, |github, _| Ok(forbidden(github)));
    let other = add_other_repo(&h);
    h.drain().await;
    h.post_and_drain(mute(OTHER_ID)).await;
    h.advance(mins(5)).await;
    other.runs.lock().push(other_run(9301, "failure", h.clock.utc_now()));
    h.advance(mins(5)).await;
    // 取消靜音之後 E4 一直失敗，重建之前沒有看到這筆失敗。
    h.github.override_path(&runs_path(OTHER), |github, _| Ok(server_error(github)));
    let value = RepoOverride::NONE;
    h.post_and_drain(EngineCommand::SetOverride { repo_id: OTHER_ID, value }).await;
    link_first_page_once(&h, SECOND_PAGE);
    h.github.override_times(SECOND_PAGE, 1, |github, _| Ok(server_error(github)));
    h.corrupt_table("repo_overrides");
    h.post_and_drain(mute(TOOL_ID)).await;
    assert_eq!(h.engine().database_rebuild_count(), 1);
    h.drain().await;
    assert_eq!(listed_repos(&h), [fake_data::REPO_ID]);
    h.github.remove_overrides(&runs_path(OTHER));

    h.advance_in_steps(hours(1), mins(5)).await;

    assert!(shown_runs(&h).contains(&9301));
    assert_eq!(h.toasts(), []);
}

/// 打開「包含協作 repo」只影響協作 repo 的界線：同一輪才第一次出現的組織 repo 仍是程式啟動時間（spec §9.3）。
#[tokio::test]
async fn 打開包含協作repo後才出現的組織repo界線仍是啟動時間() {
    let h = quiet();
    h.drain().await;
    h.advance(mins(10)).await;
    add_other_repo(&h).runs.lock().push(other_run(9301, "failure", h.clock.utc_now() - mins(5)));

    h.save_settings(|settings| settings.include_collaborator_repos = true);
    h.drain().await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), ["失敗：octo-org/other-app · CI #9301"]);
}

/// 換帳號與打開「包含協作 repo」都還沒抓完一輪時，第一次看到的協作 repo 取較晚的那一個當界線，和先後無關。
#[tokio::test]
async fn 兩個操作之後才看到的協作repo以較晚的操作為界線() {
    for include_first in [false, true] {
        let h = quiet();
        let tool =
            h.github.add_collaborated_repo(fake_data::repo(TOOL_ID, TOOL, Some(yesterday())).owner(CAROL_ID, "User"));
        tool.set_listed(false);
        h.drain().await;
        // 完整清單一直失敗，由探測 B 看到協作 repo。
        h.github.override_path(LIST_A_PATH, |github, _| Ok(server_error(github)));
        let include = |h: &EngineHarness| h.save_settings(|settings| settings.include_collaborator_repos = true);
        h.advance(mins(10)).await;
        if include_first {
            include(&h)
        } else {
            switch_to_bob(&h).await
        }
        h.drain().await;
        h.advance(mins(5)).await;
        let failed_at = h.clock.utc_now();
        tool.runs.lock().push(
            fake_data::run(9401, 4, "completed", Some("failure"), failed_at)
                .in_repo(TOOL_ID, TOOL)
                .actor(CAROL_ID, "carol"),
        );
        h.advance(mins(5)).await;
        if include_first {
            switch_to_bob(&h).await
        } else {
            include(&h)
        }
        tool.set_listed(true);

        h.advance_in_steps(mins(5), tuning::PROBE_INTERVAL).await;

        assert!(shown_runs(&h).contains(&9401), "{include_first}");
        assert_eq!(h.toasts(), [], "{include_first}");
    }
}

/// 換帳號之後類別變了、同時有新的 push：原本過舊（第 6 條）的 repo 是因為這次 push 才開始監看，界線是 pushed_at，不是換帳號的時間。
#[tokio::test]
async fn 換帳號時過舊的repo因為push開始監看就以push為界線() {
    let h = quiet();
    let bob = h.github.add_repo(bob_repo(Some(yesterday() - TimeSpan::from_days(tuning::STALE_REPO_DAYS))));
    h.drain().await;
    assert_eq!(h.repo_row(BOB_REPO_ID).reason, SkipReason::Stale);
    h.advance(mins(10)).await;
    bob.set_pushed_at(h.clock.utc_now() - mins(5));
    bob.runs.lock().push(bob_failure(h.clock.utc_now() - mins(3)));

    switch_to_bob(&h).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(h.repo_row(BOB_REPO_ID).repo.category, RepoCategory::Own);
    assert_eq!(toast_titles(&h), ["失敗：bob/tool · CI #9501"]);
}

/// 換帳號之後協作 repo 變成自己的、同時有新的 push，但本地記得它沒有 workflow：重查之後才開始監看，界線仍是換帳號的時間（spec §9.3「改設定」）。
#[tokio::test]
async fn 換帳號後重查workflow才開始監看時界線仍是換帳號的時間() {
    let h = EngineHarness::create(|h| {
        h.change_settings(|settings| settings.include_collaborator_repos = true);
        h.main.runs.lock().push(yesterday_success());
    });
    h.github.add_collaborated_repo(bob_repo(Some(yesterday()))).workflows.lock().clear();
    h.drain().await;
    assert_eq!(h.repo_row(BOB_REPO_ID).reason, SkipReason::NoWorkflows);
    h.save_settings(|settings| settings.include_collaborator_repos = false);
    h.drain().await;
    assert_eq!(h.repo_row(BOB_REPO_ID).reason, SkipReason::Collaborator);
    h.advance(mins(10)).await;
    let bob = h.github.add_repo(bob_repo(Some(h.clock.utc_now() - mins(5))));
    bob.runs.lock().push(bob_failure(h.clock.utc_now() - mins(3)));

    switch_to_bob(&h).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert!(shown_runs(&h).contains(&9501));
    assert_eq!(h.toasts(), []);
}

/// 連續兩輪不見而移除的 repo 再出現時就是新的 repo：移除前的問題標示、PR 追蹤停用、查過與補抓的時間都不沿用，每個目標立即重查。
#[tokio::test]
async fn 移除的repo再出現時像第一次看到一樣重新抓() {
    // 兩種壞法：權限不足（問題標示、PR 追蹤停用），與補抓正在 5xx 退避。
    let forbidden = (403, [runs_path(OTHER), pulls_path(OTHER)]);
    let failing = (500, [seed_path(OTHER), pr_seed_path(OTHER)]);
    for (status, broken) in [forbidden, failing] {
        let h = quiet();
        let other = add_other_repo(&h);
        other.pulls.lock().push(fake_data::pull_of(5, "feature/x", fake_data::FEATURE_SHA, OTHER_ID, OTHER));
        // 移除之前完成的 PR 分支失敗，只有補抓看得到。
        let failed = other_run(9302, "failure", start() + hours(2)).branch("feature/x").sha(fake_data::FEATURE_SHA);
        other.older_runs.lock().push(failed);
        let paths = [workflows_path(OTHER), runs_path(OTHER), pulls_path(OTHER), seed_path(OTHER)];
        broken.iter().for_each(|path| h.github.override_error(path, status, FORBIDDEN_BY_POLICY));
        h.drain().await;
        remove_from_list(&h, &other).await;
        let before = paths.each_ref().map(|path| h.github.count(path));
        assert!(before.iter().all(|count| *count > 0), "{before:?}");

        broken.iter().for_each(|path| h.github.remove_overrides(path));
        other.set_listed(true);
        h.advance(tuning::PROBE_INTERVAL).await;
        h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

        assert_eq!(h.repo_row(OTHER_ID).problem_note, None);
        assert_eq!(paths.each_ref().map(|path| h.github.count(path)), before.map(|count| count + 1), "{status}");
        // 補抓的界線從這一次排入算起：之前完成的不通知。
        assert!(shown_runs(&h).contains(&9302));
        assert_eq!(h.toasts(), []);
    }
}

/// 移除的 repo 再出現時，ETA 的樣本與「已經為它重查過 workflow 清單」的紀錄都不沿用；移除前的取消中也不再顯示。
#[tokio::test]
async fn 移除的repo再出現時不沿用耗時與取消中() {
    let finished = |id, minutes| {
        other_run(id, "success", yesterday() + mins(minutes)).with("run_started_at", fake_data::time(yesterday()))
    };
    let running = |id| {
        let run = other_run(id, "success", start()).with("workflow_id", 999_999);
        run.with("status", "in_progress").with("conclusion", None::<String>)
    };
    let h = EngineHarness::create(|h| {
        h.change_settings(|settings| settings.allow_write_actions = true);
        h.main.runs.lock().push(yesterday_success());
    });
    let other = add_other_repo(&h);
    let finished = [finished(9301, 4), finished(9302, 5), finished(9303, 6)].map(|run| run.workflow_id(999_999));
    other.runs.lock().push(running(9304));
    other.runs.lock().extend(finished);
    h.drain().await;
    assert!(h.last().eta[&9304].median.is_some());
    h.engine().send_write(WriteAction::Cancel, OTHER_ID, 9304, 1, &Cancel::none()).await.unwrap();
    h.drain().await;
    assert!(h.last().cancelling.contains_key(&9304));
    remove_from_list(&h, &other).await;
    let workflows = h.github.count(&workflows_path(OTHER));

    *other.runs.lock() = vec![running(9304)];
    other.set_listed(true);
    h.advance(tuning::PROBE_INTERVAL).await;

    assert_eq!(h.last().eta[&9304].median, None);
    assert!(h.last().cancelling.is_empty());
    // 第一次看到這個 repo 查一次，不認得的 workflow 再查一次。
    assert_eq!(h.github.count(&workflows_path(OTHER)), workflows + 2);
}

/// 移除的 repo 再出現、還沒重新抓到 run 之前，不顯示移除之前的 run，也不算「無法更新」（從這次開始監看起算）。
#[tokio::test]
async fn 移除的repo再出現時不沿用舊的run與更新時間() {
    let h = quiet();
    let other = add_other_repo(&h);
    other.runs.lock().push(other_run(9301, "success", yesterday()));
    h.drain().await;
    assert!(shown_runs(&h).contains(&9301));
    remove_from_list(&h, &other).await;
    let requests = [workflows_path(OTHER), runs_path(OTHER)].map(|path| h.github.count(&path));
    for path in [workflows_path(OTHER), runs_path(OTHER), pulls_path(OTHER)] {
        h.github.override_path(&path, |github, _| Ok(server_error(github)));
    }

    other.set_listed(true);
    h.advance(tuning::PROBE_INTERVAL).await;

    // 半小時前才查過的 workflow 清單也重查；查到之前不送 E4。
    let sent = [workflows_path(OTHER), runs_path(OTHER)].map(|path| h.github.count(&path));
    assert_eq!(sent, [requests[0] + 1, requests[1]]);
    assert!(h.repo_row(OTHER_ID).monitored);
    assert_eq!(shown_runs(&h), [SUCCESS_ID]);
    assert_eq!(h.last().loading, LoadingProgress { completed: 1, total: 2 });
    assert_eq!(h.last().summary.stale_repo_count, 0);
}

/// 清單每一輪都重新分類（spec §5.2）：時間經過而超過 90 天沒有活動的 repo，其他請求都失敗時也會變成略過。
#[tokio::test]
async fn 每一輪清單都重新分類() {
    let h = EngineHarness::create(|h| {
        h.main.set_pushed_at(almost_stale());
        h.github.override_path(WORKFLOWS_PATH, |github, _| Ok(forbidden(github)));
    });
    h.drain().await;
    assert!(h.repo_row(fake_data::REPO_ID).monitored);

    h.advance_in_steps(tuning::REPO_LIST_REFRESH, mins(5)).await;

    assert_eq!(h.repo_row(fake_data::REPO_ID).reason, SkipReason::Stale);
}

// ── E3：workflow 清單 ─────────────────────────────────────────────

/// workflow 清單收到 301 時也排入完整重抓，用 id 對照新名稱（spec §4.1、§5.4）。
#[tokio::test]
async fn workflow清單收到301時立即完整重抓() {
    let h = EngineHarness::create(|h| {
        h.github.override_path(PROBE_A_PATH, |github, _| Ok(forbidden(github)));
        h.github.override_times(WORKFLOWS_PATH, 1, |github, _| Ok(server_error(github)));
    });
    // E4 也會收到 301，先擋掉，只看 E3 的。
    h.github.override_path(RUNS_PATH, |github, _| Ok(server_error(github)));
    h.drain().await;
    h.github.rename(fake_data::REPO_NAME, NEW_NAME);

    h.advance_in_steps(tuning::QUIET_MAX * 2.0, tuning::PROBE_INTERVAL).await;

    assert_eq!(h.github.count(LIST_A_PATH), 2);
    assert_eq!(h.last().repos[0].repo.full_name, NEW_NAME);
}

/// 304 也算查過 workflow 清單：重新啟動後從那一次起算一小時，不立即重查。
#[tokio::test]
async fn workflow清單回304也更新查過的時間() {
    let h = quiet();
    h.drain().await;
    h.advance_in_steps(tuning::WORKFLOWS_REFRESH, mins(5)).await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);
    h.advance_in_steps(mins(30), mins(5)).await;

    h.restart().await;
    h.drain().await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);

    h.advance_in_steps(mins(30), mins(5)).await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 3);
}

/// 冷啟動的 E4 與 E7 都失敗時，預設分支的補抓不必等它們：workflow 清單回來就排。
#[tokio::test]
async fn workflow清單回來就排預設分支補抓() {
    let h = EngineHarness::create(|h| {
        h.main.older_runs.lock().push(yesterday_success());
        h.github.override_path(RUNS_PATH, |github, _| Ok(server_error(github)));
        h.github.override_path(PULLS_PATH, |github, _| Ok(server_error(github)));
    });

    h.drain().await;

    assert_eq!(h.github.count(SEED_PATH), 1);
    assert_eq!(shown_runs(&h), [SUCCESS_ID]);
}

/// 暫停中按 F5 看到新的 push：E3、E4、E7 各送一次；接在第一次 E3 之後的那次刷新只給還沒查過 workflow 清單的 repo（spec §6.6）。
#[tokio::test]
async fn 暫停中重查workflow清單後不多送一次runs() {
    let h = quiet();
    h.drain().await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    h.main.set_pushed_at(h.clock.utc_now());

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!([WORKFLOWS_PATH, RUNS_PATH, PULLS_PATH].map(|path| h.github.count(path)), [2, 2, 2]);
}

// ── E6：單筆 run ──────────────────────────────────────────────────

/// 權限錯誤的 E4、E6 重試成功之後清掉問題標示；E6 的內容沒變、只回 304 也一樣。
#[tokio::test]
async fn 重試成功後清掉runs與單筆查詢的問題標示() {
    let stuck = stuck_feature_run();
    let h = EngineHarness::create(|h| h.main.runs.lock().extend([stuck.clone(), yesterday_success()]));
    h.drain().await;
    h.main.runs.lock().remove(0);
    h.main.older_runs.lock().push(stuck);
    let forbid_once = |path| h.github.override_times(path, 1, |github, _| Ok(forbidden(github)));
    h.advance_in_steps(mins(10), mins(1)).await;
    let details = h.github.count(RUN_DETAIL_PATH);
    assert!(details > 0);

    forbid_once(RUN_DETAIL_PATH);
    h.advance_in_steps(tuning::QUIET_MAX, mins(1)).await;
    assert!(h.repo_row(fake_data::REPO_ID).problem_note.is_some());
    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, mins(5)).await;
    let responses = h.github.responses();
    let statuses: Vec<_> =
        responses.iter().filter(|(path, _)| path == RUN_DETAIL_PATH).map(|(_, status)| *status).collect();
    assert_eq!(statuses[details..], [403, 304]);
    assert_eq!(h.repo_row(fake_data::REPO_ID).problem_note, None);

    forbid_once(RUNS_PATH);
    h.advance_in_steps(mins(10), mins(5)).await;
    assert!(h.repo_row(fake_data::REPO_ID).problem_note.is_some());
    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, mins(5)).await;
    assert_eq!(h.repo_row(fake_data::REPO_ID).problem_note, None);
}

/// 重新啟動後讀回的待確認重跑，本地可能早已是新的 attempt（刪除那一列之前就結束了）：E6 只回 304 也要結束追蹤。
#[tokio::test]
async fn 讀回的待確認重跑在單筆查詢回304時就結束追蹤() {
    let h = write_support::create(|h| {
        let rerun = h.main.runs.lock().remove(0).attempt(2);
        h.main.older_runs.lock().push(rerun);
    });
    h.drain().await;

    // 第一次查到完整內容，第二次帶著 ETag 只拿到 304。
    for status in [200, 304] {
        let row = write_support::pending_rerun(FAILED_RUN_ID, fake_data::REPO_ID, start());
        h.cache.upsert_pending_rerun(&row).unwrap();
        h.restart().await;
        h.drain().await;

        let detail = h.github.responses().into_iter().rfind(|(path, _)| path == FAILED_DETAIL_PATH);
        assert_eq!(detail.map(|(_, status)| status), Some(status));
        assert_eq!(write_support::pending_reruns(&h), []);
    }
}

/// 被標記「完成時通知我」的 run 在 GitHub 上被刪掉：不會再有完成觀察，標記一起取消。
#[tokio::test]
async fn 被標記的run查到404時取消標記() {
    let h = EngineHarness::create(|h| h.main.runs.lock().push(stuck_feature_run()));
    h.drain().await;
    h.post_and_drain(EngineCommand::SetWatched { run_id: STUCK_ID, watched: true }).await;
    assert!(h.last().watched_run_ids.contains(&STUCK_ID));
    h.main.runs.lock().clear();

    h.advance_in_steps(mins(10), tuning::ACTIVE_REPO_INTERVAL).await;

    assert_eq!(h.github.count(RUN_DETAIL_PATH), 1);
    assert!(h.last().watched_run_ids.is_empty());
    assert!(h.cache.get_watched().unwrap().is_empty());
}

// ── E7 與 PR 分支補抓 ─────────────────────────────────────────────

/// PR 追蹤停用時，還在退避的 PR 分支補抓一起停：PR 清單已經不可信。
#[tokio::test]
async fn pr追蹤停用時一起停掉分支補抓() {
    let h = quiet();
    open_pull_request(&h);
    h.github.override_path(PR_SEED_PATH, |github, _| Ok(server_error(github)));
    h.drain().await;
    assert_eq!(h.github.count(PR_SEED_PATH), 1);
    h.github.override_path(PULLS_PATH, |github, _| Ok(forbidden(github)));
    // 新的 push 立即重查 PR 清單。
    h.main.set_pushed_at(h.clock.utc_now());
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(PULLS_PATH), 2);

    h.advance_in_steps(mins(30), mins(5)).await;

    assert_eq!(h.github.count(PR_SEED_PATH), 1);
}

/// PR 追蹤恢復之後，分支補抓的時間界線從恢復後重新算：停用期間完成的失敗是因為又看得到 PR 才變成追蹤中，不通知。
#[tokio::test]
async fn pr追蹤恢復後的分支補抓不通知停用期間的失敗() {
    let h = quiet();
    open_pull_request(&h);
    h.github.override_times(PR_SEED_PATH, 1, |github, _| Ok(server_error(github)));
    h.drain().await;
    h.github.override_times(PULLS_PATH, 1, |github, _| Ok(forbidden(github)));
    h.main.set_pushed_at(h.clock.utc_now());
    h.advance(tuning::PROBE_INTERVAL).await;
    h.advance_in_steps(mins(30), mins(5)).await;
    h.main.older_runs.lock().push(feature_failure(9010, h.clock.utc_now() - mins(10)));

    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, mins(5)).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(h.github.count(PR_SEED_PATH), 2);
    assert!(h.last().rows.iter().any(|row| row.run.id == 9010 && row.is_tracked_failure));
    assert_eq!(h.toasts(), []);
}

/// 權限錯誤的 E7 重試成功之後就不再等重試，問題標示也清掉：F5 立即送。
#[tokio::test]
async fn pr清單重試成功之後f5立即送() {
    let h = quiet();
    h.github.override_times(PULLS_PATH, 1, |github, _| Ok(forbidden(github)));
    h.drain().await;
    assert!(h.repo_row(fake_data::REPO_ID).problem_note.is_some());
    h.advance_in_steps(tuning::PERMISSION_RETRY_INTERVAL, mins(5)).await;
    assert_eq!(h.github.count(PULLS_PATH), 2);
    assert_eq!(h.repo_row(fake_data::REPO_ID).problem_note, None);

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.count(PULLS_PATH), 3);
}

/// 每個 head sha 只補抓一次（spec §7.2）：查不到任何 run 的也一樣，之後的 E7 不再排。
#[tokio::test]
async fn 查不到run的pr分支只補抓一次() {
    let h = quiet();
    open_pull_request(&h);
    h.drain().await;
    assert_eq!(h.github.count(PR_SEED_PATH), 1);

    h.advance_in_steps(tuning::PULL_LIST_TTL * 3.0, mins(5)).await;

    assert_eq!(h.github.count(PULLS_PATH), 4);
    assert_eq!(h.github.count(PR_SEED_PATH), 1);
}

/// 排入的補抓被暫停移出排程、恢復後才送：時間界線仍是第一次排入的時間，暫停期間完成的失敗照常通知（spec §9.1）。
#[tokio::test]
async fn 分支補抓暫停後才送時界線仍是第一次排入的時間() {
    let h = quiet();
    open_pull_request(&h);
    h.step_until(|h| h.github.count(PULLS_PATH) == 1).await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    assert_eq!(h.github.count(PR_SEED_PATH), 0);
    h.advance(mins(1)).await;
    h.main.older_runs.lock().push(feature_failure(9010, h.clock.utc_now()));
    h.advance(mins(1)).await;

    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(h.github.count(PR_SEED_PATH), 1);
    assert_eq!(toast_titles(&h), ["失敗：octo-org/sample-app · CI #9010"]);
}

/// 補抓排入之後又因為取消靜音換了更晚的界線：兩個界線取較晚的，靜音期間完成的失敗不通知（spec §9.3）。
#[tokio::test]
async fn 分支補抓的界線不早於取消靜音的時間() {
    let h = quiet();
    open_pull_request(&h);
    h.github.override_times(PR_SEED_PATH, 1, |github, _| Ok(server_error(github)));
    h.drain().await;
    h.post_and_drain(mute(fake_data::REPO_ID)).await;
    h.advance(mins(1)).await;
    h.main.older_runs.lock().push(feature_failure(9010, h.clock.utc_now()));
    h.advance(mins(1)).await;
    let value = RepoOverride::NONE;
    h.post_and_drain(EngineCommand::SetOverride { repo_id: fake_data::REPO_ID, value }).await;

    h.advance_in_steps(mins(20), tuning::PROBE_INTERVAL).await;

    assert_eq!(h.github.count(PR_SEED_PATH), 2);
    assert!(h.last().rows.iter().any(|row| row.run.id == 9010));
    assert_eq!(h.toasts(), []);
}

/// 等權限重試看的是送過的那一個：同一個 repo 另一個還沒送過的補抓照常立即送。
#[tokio::test]
async fn 一個補抓等權限重試時另一個還沒送過的照常送() {
    const OTHER_SHA: &str = "2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e";
    let h = quiet();
    open_pull_request(&h);
    h.github.override_path(PR_SEED_PATH, |github, _| Ok(forbidden(github)));
    h.drain().await;
    h.main.pulls.lock().push(fake_data::pull(18, "feature/y", OTHER_SHA));
    h.main.set_pushed_at(h.clock.utc_now());
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(&PR_SEED_PATH.replace(fake_data::FEATURE_SHA, OTHER_SHA)), 1);
    assert_eq!(h.github.count(PR_SEED_PATH), 1);

    let second = format!("/repos/{}/actions/workflows/{LINT_ID}/runs?branch=main&per_page=5", fake_data::REPO_NAME);
    let h = EngineHarness::create(|h| h.github.override_path(SEED_PATH, |github, _| Ok(forbidden(github))));
    h.drain().await;
    let lint = fake_data::workflow_of(LINT_ID, "Lint", ".github/workflows/lint.yml", fake_data::REPO_NAME);
    h.main.workflows.lock().push(lint);
    h.main.set_pushed_at(h.clock.utc_now());
    h.advance(tuning::PROBE_INTERVAL).await;
    assert_eq!(h.github.count(&second), 1);
    assert_eq!(h.github.count(SEED_PATH), 1);
}

/// E5 只留這個 repo 自己的、不是 pull_request 開頭事件的 run（spec §4.2 E5）：fork 的同名分支與 PR 的 run 不是預設分支的結果。
#[tokio::test]
async fn 預設分支補抓不收fork與pr事件的run() {
    let failed = |id| fake_data::run(id, id as i32, "completed", Some("failure"), yesterday());
    let h = EngineHarness::create(|h| {
        h.main.older_runs.lock().extend([
            failed(9011).in_repo(TOOL_ID, "carol/sample-app"),
            failed(9012).event("pull_request_target"),
            yesterday_success(),
        ]);
    });

    h.drain().await;

    assert_eq!(h.github.count(SEED_PATH), 1);
    assert_eq!(shown_runs(&h), [SUCCESS_ID]);
    let stored = h.cache.get_runs(fake_data::REPO_ID).unwrap();
    assert_eq!(stored.iter().map(|run| run.id).collect::<Vec<_>>(), [SUCCESS_ID]);
}

// ── run 的寫入與完成觀察 ──────────────────────────────────────────

/// 本地沒有的 workflow id 只讓 workflow 清單立即重查一次：重查回來仍沒有它（檔案已刪除）時，不會每一輪都重抓（spec §7.2）。
#[tokio::test]
async fn 同一個不認得的workflow只重查一次清單() {
    let unknown = |id| fake_data::run(id, id as i32, "completed", Some("success"), yesterday()).workflow_id(999_999);
    let h = EngineHarness::create(|h| h.main.runs.lock().extend([unknown(9002), yesterday_success()]));
    h.drain().await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);

    h.main.runs.lock().insert(0, unknown(9003));
    h.advance(tuning::QUIET_MAX).await;

    assert_eq!(h.github.count(RUNS_PATH), 2);
    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);
}

/// workflow 清單在等權限重試時，不認得的 workflow id 也不提前重查。
#[tokio::test]
async fn workflow清單等權限重試時不為不認得的id提前重查() {
    let h = quiet();
    h.drain().await;
    h.github.override_path(WORKFLOWS_PATH, |github, _| Ok(forbidden(github)));
    h.advance_in_steps(tuning::WORKFLOWS_REFRESH, mins(5)).await;
    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);

    let unknown = fake_data::run(9002, 2, "completed", Some("success"), h.clock.utc_now()).workflow_id(999_999);
    h.main.runs.lock().insert(0, unknown);
    h.advance_in_steps(mins(10), mins(5)).await;

    assert!(shown_runs(&h).contains(&9002));
    assert_eq!(h.github.count(WORKFLOWS_PATH), 2);
}

/// 只有第一次看到的 pull_request 事件 run 才立即重查 PR 清單（spec §6.1）：已經知道的 run 狀態改變、其他事件的新 run 都不算。
#[tokio::test]
async fn 只有新的pr事件run才重查pr清單() {
    let known = feature_run(9010, "pull_request", start() - mins(5));
    let h = quiet();
    open_pull_request(&h);
    h.main.runs.lock().insert(0, known.clone());
    h.drain().await;
    let pulls = h.github.count(PULLS_PATH);

    fake_data::complete(&known, "success", h.clock.utc_now());
    h.main
        .runs
        .lock()
        .insert(0, feature_failure(9011, h.clock.utc_now()).branch("feature/no-pr").sha("0123456789abcdef"));
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    assert!(shown_runs(&h).contains(&9011));
    assert_eq!(h.github.count(PULLS_PATH), pulls);

    h.main.runs.lock().insert(0, feature_run(9012, "pull_request", h.clock.utc_now()));
    h.advance_in_steps(tuning::QUIET_MAX, tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.github.count(PULLS_PATH), pulls + 1);
}

/// PR 的失敗 run 比 PR 清單先看到：清單裡同名但來自 fork 的分支、同一個 repo 的其他分支都不是它，要等這次 E7 回來再判斷（spec §9.1）。
#[tokio::test]
async fn 清單只有別的分支的pr時等重查回來再判斷追蹤中() {
    let h = quiet();
    h.main.pulls.lock().extend([
        fake_data::pull_of(3, "feature/login", "3333333333333333333333333333333333333333", TOOL_ID, "carol/sample-app"),
        fake_data::pull(4, "feature/other", "4444444444444444444444444444444444444444"),
    ]);
    h.drain().await;
    h.advance(mins(1)).await;
    open_pull_request(&h);
    h.main.runs.lock().insert(0, feature_failure(9010, h.clock.utc_now()).event("pull_request"));

    h.advance_in_steps(tuning::QUIET_MAX, tuning::PROBE_INTERVAL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), ["失敗：octo-org/sample-app · CI #9010"]);
}

/// 等 PR 清單的只有失敗：我觸發的成功（N2 不限追蹤範圍）立即通知，PR 清單一直失敗也不受影響。
#[tokio::test]
async fn 我觸發的pr成功不等pr清單就通知() {
    let h = quiet();
    h.drain().await;
    h.advance(mins(1)).await;
    h.github.override_path(PULLS_PATH, |github, _| Ok(server_error(github)));
    let success = feature_run(9010, "pull_request", h.clock.utc_now());
    fake_data::complete(&success, "success", h.clock.utc_now());
    h.main.runs.lock().insert(0, success);

    h.advance_in_steps(tuning::QUIET_MAX, tuning::PROBE_INTERVAL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), ["成功：octo-org/sample-app · CI #9010"]);
}

/// 等 PR 清單的期間按了暫停：E7 已經移出排程、不會再送，下一次處理這個 repo 時就照現有的清單判斷，不留到恢復之後（spec §9.1）。
#[tokio::test]
async fn 暫停移除了pr清單的查詢時不再等它() {
    let h = write_support::create(write_support::add_running);
    h.drain().await;
    h.advance(mins(1)).await;
    let runs = h.github.count(RUNS_PATH);
    open_pull_request(&h);
    h.main.runs.lock().insert(0, feature_failure(9010, h.clock.utc_now()).event("pull_request"));
    h.engine().post(EngineCommand::RefreshAll);
    h.step_until(|h| h.github.count(RUNS_PATH) == runs + 1).await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;

    // 取消另一筆 run：暫停中只送這一次操作後的查詢。
    write_support::cancel_running(&h).await;
    h.drain().await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert!(h.last().rows.iter().any(|row| row.run.id == 9010 && row.is_tracked_failure));
    assert_eq!(h.toasts(), []);
}

/// 兩個 repo 各有一筆在等 PR 清單的失敗：另一個 repo 的 E7 回來時，這個 repo 的繼續等，不會照舊的清單判斷成沒有追蹤。
#[tokio::test]
async fn 另一個repo的pr清單回來時繼續等自己的() {
    let h = quiet();
    let other = add_other_repo(&h);
    other.runs.lock().push(other_run(9301, "success", yesterday()));
    h.drain().await;
    h.advance(mins(1)).await;
    // 主要的 repo：E7 失敗一次，退避後才成功；另一個 repo 的 E7 立即成功。
    h.github.override_times(PULLS_PATH, 1, |github, _| Ok(server_error(github)));
    open_pull_request(&h);
    h.main.runs.lock().insert(0, feature_failure(9010, h.clock.utc_now()).event("pull_request"));
    other.pulls.lock().push(fake_data::pull_of(5, "feature/x", fake_data::FEATURE_SHA, OTHER_ID, OTHER));
    let failed = other_run(9302, "failure", h.clock.utc_now()).event("pull_request").branch("feature/x");
    other.runs.lock().insert(0, failed.sha(fake_data::FEATURE_SHA));
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.github.count(PULLS_PATH), 2);
    // 等主要 repo 的 E4 再處理一次（內容有變）。
    h.main.runs.lock().push(fake_data::run(9000, 41, "completed", Some("success"), yesterday() - mins(1)));
    let runs = h.github.count(RUNS_PATH);
    h.github.override_times(PULLS_PATH, 1, |github, _| Ok(server_error(github)));
    h.advance(tuning::QUIET_MAX).await;
    assert!(h.github.count(RUNS_PATH) > runs);

    h.advance_in_steps(hours(1), mins(5)).await;

    // 前一則提示還沒關掉，兩筆合成一則。
    let last = h.toasts().pop().unwrap();
    let lines: Vec<_> = last.lines.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(lines, ["失敗：octo-org/other-app · CI #9302", "失敗：octo-org/sample-app · CI #9010"]);
}

/// ETA 的樣本有一份記憶體的複本：成功完成時要丟掉，下一筆才用得到新的樣本（spec §7.6 至少 3 筆才估）。
#[tokio::test]
async fn 成功完成後下一筆的eta用到新的樣本() {
    let finished = |id: i64, days| {
        let created = start() - TimeSpan::from_days(days);
        fake_data::run(id, id as i32, "completed", Some("success"), created).updated(created + mins(4))
    };
    let first = fake_data::run(9010, 10, "in_progress", None, start() - mins(1)).updated(start());
    let h = EngineHarness::create(|h| h.main.runs.lock().extend([first.clone(), finished(9002, 1), finished(9001, 2)]));
    h.drain().await;
    assert_eq!(h.last().eta[&9010].median, None);

    fake_data::complete(&first, "success", start() + mins(3));
    let next = fake_data::run(9011, 11, "in_progress", None, start() + mins(3)).updated(start() + mins(3));
    h.main.runs.lock().insert(0, next);
    h.advance(mins(4)).await;

    assert!(h.last().eta[&9011].median.is_some());
}

/// 提示的合併視窗從第一則起算（spec §9.4）：之後又有完成的 run，背景迴圈醒來發提示的時間不往後延。
#[tokio::test]
async fn 提示的合併視窗從第一則起算() {
    let h = quiet();
    let other = add_other_repo(&h);
    other.runs.lock().push(other_run(9301, "success", yesterday()));
    h.drain().await;
    h.advance(mins(1)).await;
    h.engine().start(&Cancel::none()).await.unwrap();
    h.main.runs.lock().insert(0, fake_data::run(9002, 43, "completed", Some("failure"), h.clock.utc_now()));
    h.engine().post(EngineCommand::RefreshAll);
    settle().await;

    let half = tuning::NOTIFICATION_MERGE_WINDOW / 2.0;
    h.advance_clock(half).await;
    other.runs.lock().insert(0, other_run(9302, "failure", h.clock.utc_now()));
    h.engine().post(EngineCommand::RefreshAll);
    settle().await;
    assert_eq!(h.toasts(), []);
    h.advance_clock(half).await;

    assert_eq!(toast_titles(&h), ["2 筆執行有變化（2 失敗）"]);
    h.engine().dispose().await;
}

/// 沒見過的 conclusion 每個值只寫一次 error.log（spec §7.1）。
#[tokio::test]
async fn 同一個不認得的狀態只記一次() {
    let odd = |id: i64, conclusion| fake_data::run(id, id as i32, "completed", Some(conclusion), yesterday());
    let h = EngineHarness::create(|h| {
        h.main.runs.lock().extend([odd(9001, "exploded"), odd(9002, "exploded"), odd(9003, "imploded")]);
    });

    h.drain().await;

    let log = h.error_log_text();
    assert_eq!(log.matches("status=completed, conclusion=exploded").count(), 1);
    assert_eq!(log.matches("status=completed, conclusion=imploded").count(), 1);
}

/// 同一個 repo 任何一種請求成功都算更新過（spec §7.3）：其他的都失敗、超過一小時，也不列入「無法更新」。
#[tokio::test]
async fn 任何一種請求成功都算更新過() {
    let all = [WORKFLOWS_PATH, RUNS_PATH, PULLS_PATH, SEED_PATH, PR_SEED_PATH, RUN_DETAIL_PATH];
    for (working, stale) in all.map(|path| (path, 0)).into_iter().chain([("都失敗", 1)]) {
        let stuck = stuck_feature_run();
        let h = EngineHarness::create(|h| h.main.runs.lock().push(stuck.clone()));
        h.drain().await;
        h.main.runs.lock().clear();
        h.main.older_runs.lock().push(stuck);
        h.advance(mins(1)).await;
        open_pull_request(&h);
        // PR 分支補抓要先有 E7 才會排：讓它第一次失敗，退避後才成功。
        h.github.override_times(PR_SEED_PATH, 1, |github, _| Ok(server_error(github)));
        h.main.set_pushed_at(h.clock.utc_now());
        h.advance(tuning::PROBE_INTERVAL).await;
        assert_eq!(h.github.count(PR_SEED_PATH), 1);
        for path in all.into_iter().filter(|path| *path != working) {
            h.github.override_path(path, |github, _| Ok(server_error(github)));
        }

        // 最後一次成功在這之後不到一小時（E3、E5 每小時一次，PR 分支補抓在退避之後）。
        h.advance_in_steps(mins(62), mins(2)).await;

        assert_eq!(h.last().summary.stale_repo_count, stale, "{working}");
    }
}

// ── 輔助 ──────────────────────────────────────────────────────────

pub(super) const fn secs(count: i64) -> TimeSpan {
    TimeSpan::from_secs(count)
}

pub(super) const fn mins(count: i64) -> TimeSpan {
    TimeSpan::from_mins(count)
}

pub(super) const fn hours(count: i64) -> TimeSpan {
    TimeSpan::from_hours(count)
}

pub(super) fn yesterday() -> DateTimeOffset {
    start() - TimeSpan::from_days(1)
}

/// 再過半小時就滿 90 天沒有活動。
fn almost_stale() -> DateTimeOffset {
    start() - TimeSpan::from_days(tuning::STALE_REPO_DAYS) + mins(30)
}

pub(super) fn yesterday_success() -> Item {
    fake_data::run(SUCCESS_ID, 42, "completed", Some("success"), yesterday())
}

/// 預設的 repo 有一筆昨天的成功（E4 每 `QUIET_MAX` 一次，不需要補抓）；還沒開始跑。
pub(super) fn quiet() -> EngineHarness {
    EngineHarness::create(|h| h.main.runs.lock().push(yesterday_success()))
}

/// 同一個組織的第二個 repo，名稱排在預設 repo 前面、id 排在後面；沒有任何 run。
pub(super) fn add_other_repo(h: &EngineHarness) -> Arc<RepoWorld> {
    h.github.add_repo(fake_data::repo(OTHER_ID, OTHER, Some(yesterday())))
}

/// 第二個 repo 預設分支上完成的 run，`run_number` 同 id；`at` 是完成的時間。
pub(super) fn other_run(id: i64, conclusion: &str, at: DateTimeOffset) -> Item {
    fake_data::run(id, id as i32, "completed", Some(conclusion), at - secs(1)).updated(at).in_repo(OTHER_ID, OTHER)
}

/// bob 自己的 repo：用 alice 的 token 看是組織或協作的，換成 bob 之後是自己的。
fn bob_repo(pushed_at: Option<DateTimeOffset>) -> Item {
    fake_data::repo(BOB_REPO_ID, BOB_REPO, pushed_at).owner(BOB_ID, "User")
}

fn bob_failure(at: DateTimeOffset) -> Item {
    fake_data::run(9501, 9501, "completed", Some("failure"), at).in_repo(BOB_REPO_ID, BOB_REPO).actor(BOB_ID, BOB_LOGIN)
}

/// 功能分支 feature/login 上進行中的 run，`run_number` 同 id。
fn feature_run(id: i64, event: &str, created: DateTimeOffset) -> Item {
    fake_data::run(id, id as i32, "in_progress", None, created)
        .branch("feature/login")
        .sha(fake_data::FEATURE_SHA)
        .event(event)
}

/// 功能分支上 push 事件的失敗，`at` 是完成的時間。
fn feature_failure(id: i64, at: DateTimeOffset) -> Item {
    let run = feature_run(id, "push", at - secs(1));
    fake_data::complete(&run, "failure", at);
    run
}

/// feature/login 開了 PR 17。
pub(super) fn open_pull_request(h: &EngineHarness) {
    h.main.pulls.lock().push(fake_data::pull(17, "feature/login", fake_data::FEATURE_SHA));
}

pub(super) fn mute(repo_id: i64) -> EngineCommand {
    EngineCommand::SetOverride { repo_id, value: RepoOverride { muted: true, force_included: false } }
}

fn bad_credentials(github: &FakeGitHub) -> Reply {
    github.error(401, "Bad credentials", &[])
}

/// 無法分類的 403：權限錯誤，每小時重試一次。
pub(super) fn forbidden(github: &FakeGitHub) -> Reply {
    github.error(403, FORBIDDEN_BY_POLICY, &[])
}

pub(super) fn server_error(github: &FakeGitHub) -> Reply {
    github.error(500, "Server Error", &[])
}

pub(super) fn workflows_path(repo: &str) -> String {
    format!("/repos/{repo}/actions/workflows?per_page=100")
}

pub(super) fn runs_path(repo: &str) -> String {
    format!("/repos/{repo}/actions/runs?per_page=30")
}

pub(super) fn pulls_path(repo: &str) -> String {
    format!("/repos/{repo}/pulls?state=open&per_page=100")
}

pub(super) fn seed_path(repo: &str) -> String {
    format!("/repos/{repo}/actions/workflows/{}/runs?branch=main&per_page=5", fake_data::WORKFLOW_ID)
}

fn pr_seed_path(repo: &str) -> String {
    format!("/repos/{repo}/actions/runs?head_sha={}&per_page=30", fake_data::FEATURE_SHA)
}

/// 完整清單的第 1 頁只有預設的 repo，Link 的 next 是 `next`；只有一次，之後照原本的規則回應。
fn link_first_page_once(h: &EngineHarness, next: &str) {
    let body = json!([h.main.repo.to_value()]);
    let link = format!("<{API_BASE}{next}>; rel=\"next\"");
    h.github.override_times(LIST_A_PATH, 1, move |github, _| Ok(github.json(200, &body, &[("Link", &link)])));
}

/// repo 從清單消失，連續兩輪之後移除。清單的輪次和每小時一次的其他目標錯開半小時：移除時它們半小時前才送過。
async fn remove_from_list(h: &EngineHarness, repo: &RepoWorld) {
    h.advance_in_steps(mins(30), mins(5)).await;
    h.post_and_drain(EngineCommand::RepoManagerOpened).await;
    repo.set_listed(false);
    h.advance_in_steps(tuning::REPO_LIST_REFRESH * f64::from(tuning::REMOVAL_CONFIRM_ROUNDS), mins(5)).await;
    assert!(!h.last().repos.iter().any(|row| row.repo.id == repo.id()));
}

/// E4 收到 401、重新取得的仍是同一把 token：進入未登入。
async fn sign_out(h: &EngineHarness) {
    h.drain().await;
    h.github.override_times(RUNS_PATH, 1, |github, _| Ok(bad_credentials(github)));
    h.tokens.returns(FAKE_TOKEN);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
}

/// 換成 bob 的 token，用 E1 驗證成功。
async fn switch_to_bob(h: &EngineHarness) {
    h.github.set_user(fake_data::user_of(BOB_ID, BOB_LOGIN));
    h.tokens.returns(&other_fake_token());
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    assert_eq!(h.cache.get_account().unwrap().map(|account| account.user_id), Some(BOB_ID));
}

fn spawn_step(h: &EngineHarness) -> JoinHandle<i32> {
    let engine = h.engine();
    tokio::spawn(async move { engine.run_once(&Cancel::none()).await.unwrap() })
}

/// 跑一步，這一步送出的 `path` 在 `delay` 之後才有回應。
async fn step_answered_after(h: &EngineHarness, path: &str, delay: TimeSpan) {
    let hold = h.github.hold_path(path);
    let step = spawn_step(h);
    settle().await;
    assert!(hold.is_seen());
    h.advance_clock(delay).await;
    hold.release();
    step.await.unwrap();
}

/// 到下一次送出 `path` 為止經過多久。
async fn until_next(h: &EngineHarness, path: &str) -> TimeSpan {
    let count = h.github.count(path);
    let mut elapsed = TimeSpan::ZERO;
    while h.github.count(path) == count {
        assert!(elapsed < hours(1), "{path} 沒有再送");
        h.advance(secs(5)).await;
        elapsed += secs(5);
    }
    elapsed
}

/// 主清單上的 run，依顯示順序。
pub(super) fn shown_runs(h: &EngineHarness) -> Vec<i64> {
    h.last().rows.iter().map(|row| row.run.id).collect()
}

/// repo 管理頁列出的 repo，依名稱排序。
pub(super) fn listed_repos(h: &EngineHarness) -> Vec<i64> {
    h.last().repos.iter().map(|row| row.repo.id).collect()
}

pub(super) fn toast_titles(h: &EngineHarness) -> Vec<String> {
    h.toasts().into_iter().map(|toast| toast.title).collect()
}
