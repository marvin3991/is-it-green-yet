//! 使用者操作的細節（user_actions.rs）：複製失敗 log 的文字與停止條件、檢查連線的計數、401 重送、和輪詢共用的額度狀態。
//!
//! C# 沒有這些測試：故意放進移植錯誤時，翻譯過來的測試沒有一個失敗，所以補在這裡；期望值是拿同樣的情境問過 C# 版的引擎。

use iigy_core::auth::AuthStatus;
use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::engine::{ActionBlock, BannerKind, ConnectionCheckResult, CopyLogResult, EngineCommand, NotSentReason};
use iigy_core::github::{HttpCacheEntry, HttpCacheStore};
use iigy_core::http::TransportError;
use iigy_core::localization::AppLanguage;
use iigy_core::{CoreError, Result, tuning};
use iigy_test_support::engine_harness::{LIST_A_PATH, PROBE_A_PATH, other_fake_token};
use iigy_test_support::fake_data::{self, REPO_ID, job, log_lines};
use iigy_test_support::fake_github::{API_BASE, LOG_HOST};
use iigy_test_support::{EngineHarness, FAKE_TOKEN, Reply, settle};
use tokio::task::JoinHandle;

use crate::write_support::{
    FAILED_RUN_ID, assert_not_sent, banner_kind, create, finished, guarded, immediately, one_day_ago, rerun,
};

const JOBS_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9001/jobs?filter=latest&per_page=100";
const LIST_B_PATH: &str = "/user/repos?affiliation=collaborator&per_page=100";
const USER_PATH: &str = "/user";

const PRIVATE_REPO_ID: i64 = 2005;
const PRIVATE_REPO_NAME: &str = "alice/private-notes";

const BOB_ID: i64 = 1002;
const BOB_LOGIN: &str = "bob";

/// classic token 的 scope，不含 repo。
const SCOPES_WITHOUT_REPO: &str = "read:org, workflow";

const BUILD: (i64, &str) = (7001, "build");
const TEST: (i64, &str) = (7002, "test");
const DEPLOY: (i64, &str) = (7003, "deploy");

const BUILD_SECTION: &str = "=== build（失敗）===\nbuild line 1\nbuild line 2";

const NOT_LOGGED_IN: &str = "尚未登入 GitHub。";
const NO_FAILED_JOBS: &str = "這次 run 沒有失敗的 job log 可複製";
const UNEXPECTED_ERROR: &str = "發生未預期的錯誤，已記錄到 error.log。";

const MOVED_PERMANENTLY: u16 = 301;
const FOUND: u16 = 302;
const UNAUTHORIZED: u16 = 401;
const TOO_MANY_REQUESTS: u16 = 429;
const SERVER_ERROR: u16 = 500;

fn log_path((job_id, _): (i64, &str)) -> String {
    format!("/repos/octo-org/sample-app/actions/jobs/{job_id}/logs")
}

/// 失敗的 run（9001）有這幾個失敗的 job，每一個的 log 都是 2 行。
fn add_failed_jobs(h: &EngineHarness, jobs: &[(i64, &str)]) {
    let items = jobs.iter().map(|(id, name)| job(*id, name, Some("failure"))).collect();
    h.main.jobs.lock().insert(FAILED_RUN_ID, items);
    h.main.logs.lock().extend(jobs.iter().map(|(id, name)| (*id, log_lines(name, 2))));
}

/// 這個路徑的第一個請求回 401；重新取得的 token 是 `next`。
fn refuse_once(h: &EngineHarness, path: &str, next: &str) {
    h.github.override_times(path, 1, |github, _| Ok(github.error(UNAUTHORIZED, "Bad credentials", &[])));
    h.tokens.returns(next);
}

fn start_copy(h: &EngineHarness) -> JoinHandle<Result<CopyLogResult>> {
    let engine = h.engine();
    tokio::spawn(async move { engine.copy_failed_log(REPO_ID, FAILED_RUN_ID, &Cancel::none()).await })
}

fn start_check(h: &EngineHarness) -> JoinHandle<Result<ConnectionCheckResult>> {
    let engine = h.engine();
    tokio::spawn(async move { engine.check_connection(&Cancel::none()).await })
}

async fn copy(h: &EngineHarness) -> CopyLogResult {
    finished(start_copy(h)).await.expect("a copy result")
}

async fn check(h: &EngineHarness) -> ConnectionCheckResult {
    finished(start_check(h)).await.expect("a check result")
}

fn failed_copy(message: &str) -> CopyLogResult {
    CopyLogResult { success: false, text: None, message: message.to_owned() }
}

/// 還沒數 repo 就失敗的檢查連線。
fn failed_check(message: &str) -> ConnectionCheckResult {
    ConnectionCheckResult {
        ok: false,
        login: None,
        visible_repos: 0,
        private_repos: 0,
        scopes_note: None,
        message: message.to_owned(),
    }
}

fn account_id(h: &EngineHarness) -> Option<i64> {
    h.cache.get_account().unwrap().map(|account| account.user_id)
}

/// 輪詢收到 401、重新取得 token 拿回同一個值：進入未登入（spec §13.2 第 2 點）。
async fn sign_out_by_polling(h: &EngineHarness) {
    refuse_once(h, PROBE_A_PATH, FAKE_TOKEN);
    h.engine().post(EngineCommand::RefreshAll);
    h.step_until(|h| h.last().auth == AuthStatus::Unauthorized).await;
}

// ── 複製失敗 log 的文字與停止條件（spec §10.9）──────────────────────

#[tokio::test]
async fn 每個失敗的job各一段而拿不到的寫原因() {
    let h = create(|h| {
        add_failed_jobs(h, &[BUILD, TEST, DEPLOY]);
        h.main.logs.lock().remove(&TEST.0);
    });
    h.drain().await;

    let expected = CopyLogResult {
        success: true,
        text: Some(format!(
            "{BUILD_SECTION}\n\n=== test（失敗）===\n拿不到這個 job 的 log（狀態碼 404）\n\n\
             === deploy（失敗）===\ndeploy line 1\ndeploy line 2"
        )),
        message: "已複製 2 個失敗 job 的 log；1 個拿不到".to_owned(),
    };
    assert_eq!(copy(&h).await, expected);
}

#[tokio::test]
async fn 遇到限流或未登入就不再要其他job的log而且沒送的也算拿不到() {
    for status in [TOO_MANY_REQUESTS, UNAUTHORIZED] {
        let h = create(|h| add_failed_jobs(h, &[BUILD, TEST, DEPLOY]));
        h.drain().await;
        h.github.override_error(&log_path(TEST), status, "refused");
        h.tokens.returns(FAKE_TOKEN);

        let result = copy(&h).await;

        let reason = format!("拿不到這個 job 的 log（狀態碼 {status}）");
        assert_eq!(result.text, Some(format!("{BUILD_SECTION}\n\n=== test（失敗）===\n{reason}")));
        assert_eq!(result.message, "已複製 1 個失敗 job 的 log；2 個拿不到");
        assert_eq!(h.github.count(&log_path(DEPLOY)), 0);
    }
}

#[tokio::test]
async fn 全部的job都拿不到log時回第一個原因() {
    let h = create(|h| {
        add_failed_jobs(h, &[BUILD, TEST]);
        h.main.logs.lock().clear();
    });
    h.drain().await;
    h.github.override_error(&log_path(TEST), SERVER_ERROR, "Server Error");

    assert_eq!(copy(&h).await, failed_copy("拿不到這個 job 的 log（狀態碼 404）"));
    assert_eq!(h.github.count(&log_path(TEST)), 1);
}

#[tokio::test]
async fn 進行中換語言時結果用開始時的語言而停下的原因用目前的語言() {
    let h = create(|h| add_failed_jobs(h, &[BUILD, TEST]));
    h.drain().await;
    let log = h.github.hold_path(&log_path(BUILD));
    let copy = start_copy(&h);
    guarded(log.seen()).await;

    h.save_settings(|settings| settings.language = AppLanguage::English);
    sign_out_by_polling(&h).await;
    log.release();

    let expected = CopyLogResult {
        success: true,
        text: Some(format!("{BUILD_SECTION}\n\n=== test（失敗）===\nNot signed in to GitHub.")),
        message: "已複製 1 個失敗 job 的 log；1 個拿不到".to_owned(),
    };
    assert_eq!(finished(copy).await.unwrap(), expected);
}

/// 還沒拿到任何 log 就停下（這裡是等 E8 第 2 頁）：整個操作的結果就是停下的原因。
#[tokio::test]
async fn 抓job清單途中進入未登入時回停下的原因() {
    let second_page = format!("{JOBS_PATH}&page=2");
    let next = format!("<{API_BASE}{second_page}>; rel=\"next\"");
    let h = create(|h| add_failed_jobs(h, &[BUILD]));
    h.drain().await;
    h.github.add_header(JOBS_PATH, "Link", &next);
    let jobs = h.github.hold_path(JOBS_PATH);
    let copy = start_copy(&h);
    guarded(jobs.seen()).await;

    sign_out_by_polling(&h).await;
    jobs.release();

    assert_eq!(finished(copy).await.unwrap(), failed_copy(NOT_LOGGED_IN));
    assert_eq!(h.github.count(&second_page), 0);
}

/// 兩頁之間 job 清單變動，同一個 job 出現兩次：只要一次。
#[tokio::test]
async fn job清單兩頁重複的job只複製一次() {
    let second_page = format!("{JOBS_PATH}&page=2");
    let next = format!("<{API_BASE}{second_page}>; rel=\"next\"");
    let h = create(|h| add_failed_jobs(h, &[BUILD]));
    h.drain().await;
    h.github.add_header(JOBS_PATH, "Link", &next);

    let expected = CopyLogResult {
        success: true,
        text: Some(BUILD_SECTION.to_owned()),
        message: "已複製 1 個失敗 job 的 log".to_owned(),
    };
    assert_eq!(copy(&h).await, expected);
    assert_eq!(h.github.count(&second_page), 1);
    assert_eq!(h.github.count(&log_path(BUILD)), 1);
}

/// E9 給的下載網址只能用一次、很快過期：下載主機回錯誤時重新要一個網址（spec §4.2 E9），只多試一次。
#[tokio::test]
async fn 下載主機回錯誤時重新要一次下載網址() {
    let expired = |times| {
        let h = create(|h| add_failed_jobs(h, &[BUILD]));
        h.github.override_times(&log_path(BUILD), times, |_, _| {
            Ok(Reply::status(FOUND).header("Location", &format!("https://{LOG_HOST}/jobs/expired")))
        });
        h
    };

    let h = expired(1);
    h.drain().await;
    assert_eq!(copy(&h).await.text.as_deref(), Some(BUILD_SECTION));
    assert_eq!(h.github.count(&log_path(BUILD)), 2);

    let h = expired(2);
    h.drain().await;
    assert_eq!(copy(&h).await, failed_copy("拿不到這個 job 的 log（狀態碼 404）"));
    assert_eq!(h.github.count(&log_path(BUILD)), 2);
}

#[tokio::test]
async fn 要log時連線失敗不重試() {
    let h = create(|h| add_failed_jobs(h, &[BUILD]));
    h.drain().await;
    h.github.override_path(&log_path(BUILD), |_, _| Err(TransportError::new("模擬的連線中斷")));

    assert_eq!(copy(&h).await, failed_copy("拿不到這個 job 的 log（連線失敗）"));
    assert_eq!(h.github.count(&log_path(BUILD)), 1);
}

// ── 不能送的時候（spec §13.2、§6.4）─────────────────────────────────

#[tokio::test]
async fn 限流暫停中不送而且寫出恢復時間() {
    let h = create(|h| add_failed_jobs(h, &[BUILD]));
    h.drain().await;
    h.github.override_times(PROBE_A_PATH, 1, |github, _| {
        Ok(github.error(TOO_MANY_REQUESTS, "rate limited", &[("retry-after", "600")]))
    });
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(banner_kind(&h), Some(BannerKind::SecondaryLimit));

    // 台北時間 10:00 起暫停 10 分鐘。
    let paused = "目前被 GitHub 限流，所有請求暫停到 10:10，請稍後再試。";
    assert_eq!(copy(&h).await, failed_copy(paused));
    assert_eq!(check(&h).await, failed_check(paused));

    // 同時未登入時先說未登入：暫停結束之後也還不能用。
    h.tokens.returns_none();
    h.engine().post(EngineCommand::RecheckAuth);
    h.step().await;
    assert_eq!(copy(&h).await, failed_copy(NOT_LOGGED_IN));
    assert_eq!(h.github.count(JOBS_PATH), 0);
}

/// 排在另一個使用者操作後面的：輪到的那一刻才看用哪一種語言、能不能送。
#[tokio::test]
async fn 排隊的操作輪到時才看語言與限流() {
    let h = create(|_| {});
    h.drain().await;
    let verified = h.github.count(USER_PATH);
    h.github.override_path(JOBS_PATH, |github, _| {
        Ok(github.error(TOO_MANY_REQUESTS, "rate limited", &[("retry-after", "600")]))
    });
    let jobs = h.github.hold_path(JOBS_PATH);
    let first = start_copy(&h);
    guarded(jobs.seen()).await;
    let second = start_check(&h);
    settle().await;

    h.save_settings(|settings| settings.language = AppLanguage::English);
    h.step().await;
    jobs.release();

    assert_eq!(finished(first).await.unwrap(), failed_copy("拿不到這次 run 的 job 清單（狀態碼 429）"));
    let paused = "Rate limited by GitHub. All requests are paused until 10:10; try again later.";
    assert_eq!(finished(second).await.unwrap(), failed_check(paused));
    assert_eq!(h.github.count(USER_PATH), verified);
}

/// 名額空著也一樣：呼叫時已經取消就不開始，「檢查連線」不會先清掉被拒的停用。
#[tokio::test]
async fn 呼叫時已經取消就什麼都不做() {
    let h = create(|_| {});
    h.drain().await;
    h.engine().mark_write_denied(REPO_ID, Some(FAKE_TOKEN));
    let requests = h.github.requests().len();
    let cancelled = CancellationToken::new();
    cancelled.cancel();

    let checked = h.engine().check_connection(&Cancel::from(cancelled)).await;

    assert!(matches!(checked, Err(CoreError::Cancelled)));
    assert_eq!(h.github.requests().len(), requests);
    assert_not_sent(&immediately(rerun(&h)), NotSentReason::MissingPermission);
}

// ── 檢查連線（spec §11.2）───────────────────────────────────────────

/// 清單 A 的回應還是上次那一份（304）時用本地資料數：本地沒有的 repo 照數、不當成私有。兩份清單都有的只數一次。
#[tokio::test]
async fn 數看得到的repo時不重複而且不認得的不算私有() {
    const UNKNOWN_REPO_ID: i64 = 555;
    let private_repo = || {
        let repo = fake_data::repo(PRIVATE_REPO_ID, PRIVATE_REPO_NAME, Some(one_day_ago()));
        repo.owner(fake_data::MY_ID, "User").private()
    };
    let h = create(|h| {
        h.github.add_repo(private_repo());
        h.github.add_collaborated_repo(private_repo());
    });
    h.drain().await;
    let entry =
        HttpCacheStore::get(h.cache.as_ref(), &format!("{API_BASE}{LIST_A_PATH}")).unwrap().expect("list A is cached");
    let item_ids = Some(vec![REPO_ID, PRIVATE_REPO_ID, UNKNOWN_REPO_ID]);
    h.cache.put_cache(&HttpCacheEntry { item_ids, ..entry }).unwrap();

    let result = check(&h).await;

    assert!(result.ok, "{}", result.message);
    assert_eq!((result.visible_repos, result.private_repos), (3, 1));
    let list_a = h.github.responses().into_iter().rfind(|(path, _)| path == LIST_A_PATH);
    assert_eq!(list_a.map(|(_, status)| status), Some(304));
}

#[tokio::test]
async fn 檢查連線途中失敗時回已經數到的() {
    let h = create(|h| h.github.set_oauth_scopes(FAKE_TOKEN, SCOPES_WITHOUT_REPO));
    h.drain().await;
    h.github.override_times(LIST_B_PATH, 1, |github, _| Ok(github.error(SERVER_ERROR, "Server Error", &[])));

    let expected = ConnectionCheckResult {
        ok: false,
        login: Some(fake_data::MY_LOGIN.to_owned()),
        visible_repos: 1,
        private_repos: 0,
        scopes_note: Some("這個 token 可能看不到私有 repo".to_owned()),
        message: "拿不到 repo 清單（狀態碼 500）".to_owned(),
    };
    assert_eq!(check(&h).await, expected);

    h.github.override_error(USER_PATH, SERVER_ERROR, "Server Error");
    assert_eq!(check(&h).await, failed_check("無法驗證 token（狀態碼 500）"));
}

/// 啟動時的 E1 失敗、還在等重試：檢查連線用同一把 token 驗證成功，輪詢不必等到重試的時間。
#[tokio::test]
async fn 檢查連線驗證成功時等著重試驗證的輪詢立刻開始() {
    let h = create(|h| {
        h.github.override_times(USER_PATH, 1, |github, _| Ok(github.error(SERVER_ERROR, "Server Error", &[])));
    });
    h.drain().await;
    assert_eq!(h.github.api_requests(), [USER_PATH]);

    assert!(check(&h).await.ok);
    h.drain().await;

    assert_eq!(h.github.count(USER_PATH), 2);
    assert!(h.last().repo_list_fetched);
    assert_eq!(account_id(&h), Some(fake_data::MY_ID));
}

/// 同一把 token 的 E1 還在路上時輪詢收到 401 而進入未登入：E1 帶回來的帳號不能用（spec §13.2）。
#[tokio::test]
async fn 檢查連線途中進入未登入時不記下帳號() {
    let h = create(|_| {});
    h.drain().await;
    let user = h.github.hold_path(USER_PATH);
    let check = start_check(&h);
    guarded(user.seen()).await;

    sign_out_by_polling(&h).await;
    h.github.set_user(fake_data::user_of(BOB_ID, BOB_LOGIN));
    user.release();

    // 後面的清單請求也不能再送。
    assert_eq!(finished(check).await.unwrap(), failed_check(NOT_LOGGED_IN));
    h.step().await;
    assert_eq!(account_id(&h), Some(fake_data::MY_ID));
}

// ── 401 重送（spec §13.2）───────────────────────────────────────────

/// 新的 token 可能是另一個帳號的：記下的是重送那一次驗證到的帳號，輪詢不必自己再驗證一次。
#[tokio::test]
async fn 檢查連線換到新token重送成功時記下它的帳號() {
    let h = create(|_| {});
    h.drain().await;
    let verified = h.github.count(USER_PATH);
    refuse_once(&h, USER_PATH, &other_fake_token());
    h.github.set_user(fake_data::user_of(BOB_ID, BOB_LOGIN));

    assert_eq!(check(&h).await.login.as_deref(), Some(BOB_LOGIN));
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(account_id(&h), Some(BOB_ID));
    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert_eq!(h.github.count(USER_PATH), verified + 2);
}

/// 檢查連線的結果還在排隊等下一步時，另一個使用者操作換了 token：那個帳號是舊 token 的，丟掉。
#[tokio::test]
async fn 檢查連線的結果套用前token又換了就不記下帳號() {
    let h = create(|_| {});
    h.drain().await;
    h.github.set_user(fake_data::user_of(BOB_ID, BOB_LOGIN));
    assert_eq!(check(&h).await.login.as_deref(), Some(BOB_LOGIN));
    h.github.set_user(fake_data::user());
    refuse_once(&h, JOBS_PATH, &other_fake_token());
    assert_eq!(copy(&h).await, failed_copy(NO_FAILED_JOBS));

    h.step().await;

    assert_eq!(account_id(&h), Some(fake_data::MY_ID));
}

#[tokio::test]
async fn 使用者操作換到新token重送仍401時進入未登入() {
    let h = create(|h| add_failed_jobs(h, &[BUILD]));
    h.drain().await;
    h.github.override_error(JOBS_PATH, UNAUTHORIZED, "Bad credentials");
    h.tokens.returns(&other_fake_token());
    let token_calls = h.tokens.calls();

    assert_eq!(copy(&h).await, failed_copy("拿不到這次 run 的 job 清單（狀態碼 401）"));
    h.step().await;

    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(h.github.count(JOBS_PATH), 2);
    assert_eq!(h.tokens.calls(), token_calls + 1);
}

/// 重送也算一個請求，視窗滿了就等（spec §6.3）。
#[tokio::test]
async fn 使用者操作的401重送也等節流器() {
    let h = create(|_| {});
    h.drain().await;
    // 沒有失敗的 job 時一次複製只送一個請求：用掉每分鐘的額度，只留一格。
    while h.github.requests().len() < tuning::MAX_REQUESTS_PER_MINUTE - 1 {
        assert_eq!(copy(&h).await, failed_copy(NO_FAILED_JOBS));
    }
    refuse_once(&h, JOBS_PATH, &other_fake_token());

    let copy = start_copy(&h);
    settle().await;
    assert!(!copy.is_finished());
    assert_eq!(h.github.requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);

    h.advance_clock(tuning::REQUEST_WINDOW).await;
    assert_eq!(finished(copy).await.unwrap(), failed_copy(NO_FAILED_JOBS));
    assert_eq!(h.github.requests().len(), tuning::MAX_REQUESTS_PER_MINUTE + 1);
}

// ── 和輪詢共用的額度狀態（spec §6.3、§6.4，第二階段 spec §4.1）────────

#[tokio::test]
async fn 使用者操作跟隨的轉址也計入每分鐘上限() {
    const NEW_JOBS_PATH: &str = "/repositories/2001/actions/runs/9001/jobs";
    let h = create(|_| {});
    h.drain().await;
    h.github.override_path(JOBS_PATH, |_, _| {
        Ok(Reply::status(MOVED_PERMANENTLY).header("Location", &format!("{API_BASE}{NEW_JOBS_PATH}")))
    });
    h.github.override_path(NEW_JOBS_PATH, |_, _| Ok(Reply::json(200, r#"{"total_count":0,"jobs":[]}"#)));

    assert_eq!(copy(&h).await, failed_copy(NO_FAILED_JOBS));
    assert_eq!(h.github.count(NEW_JOBS_PATH), 1);

    h.fill_request_window().await;
    assert_eq!(h.github.api_requests().len(), tuning::MAX_REQUESTS_PER_MINUTE);
}

#[tokio::test]
async fn 使用者操作的回應更新額度與scope與停用警告() {
    const REMAINING: i32 = 4321;
    let h = create(|_| {});
    h.drain().await;
    assert_eq!(h.last().actions[&FAILED_RUN_ID].rerun_all, ActionBlock::None);
    h.github.set_rate_remaining(REMAINING);
    h.github.set_oauth_scopes(FAKE_TOKEN, SCOPES_WITHOUT_REPO);
    h.github.add_header(JOBS_PATH, "Deprecation", "true");

    assert_eq!(copy(&h).await, failed_copy(NO_FAILED_JOBS));

    // 這一步沒有到期的目標：改變的都是使用者操作帶回來的。
    assert_eq!(h.step().await, 0);
    let last = h.last();
    assert_eq!(last.rate_limit.as_ref().and_then(|limit| limit.remaining), Some(REMAINING));
    assert_eq!(last.actions[&FAILED_RUN_ID].rerun_all, ActionBlock::MissingPermission);
    assert_eq!(banner_kind(&h), Some(BannerKind::Deprecated));
}

// ── 未預期的錯誤與結束（spec §15）───────────────────────────────────

/// 背景迴圈沒有別的事要做時，也要馬上醒來發布橫幅。
#[tokio::test]
async fn 使用者操作遇到未預期的錯誤時立刻顯示橫幅() {
    let h = create(|_| {});
    h.engine().start(&Cancel::none()).await.unwrap();
    settle().await;
    let jobs = h.github.hold_path(JOBS_PATH);
    h.github.override_path(JOBS_PATH, |_, _| panic!("測試注入的未預期錯誤"));

    let copy = start_copy(&h);
    guarded(jobs.seen()).await;
    settle().await;
    assert_eq!(banner_kind(&h), None);
    jobs.release();

    assert_eq!(finished(copy).await.unwrap(), failed_copy(UNEXPECTED_ERROR));
    settle().await;
    assert_eq!(banner_kind(&h), Some(BannerKind::UnexpectedError));
    let log = h.error_log_text();
    assert!(log.contains("複製失敗 log") && log.contains("測試注入的未預期錯誤"), "{log}");
    guarded(h.engine().dispose()).await;
}

/// 釋放引擎期間才發生的錯誤當成取消：不寫 error.log、不回結果。
#[tokio::test]
async fn 釋放期間才發生的錯誤當成取消() {
    let h = create(|_| {});
    h.drain().await;
    let jobs = h.github.hold_path(JOBS_PATH);
    h.github.override_path(JOBS_PATH, |_, _| panic!("測試注入的未預期錯誤"));
    let copy = start_copy(&h);
    guarded(jobs.seen()).await;

    // 這裡不讓出執行緒：開始釋放之後，被放行的請求才輪得到，而且在看到取消之前就出錯。
    jobs.release();
    guarded(h.engine().dispose()).await;

    assert!(matches!(finished(copy).await, Err(CoreError::Cancelled)));
    assert_eq!(h.error_log_text(), "");
}
