//! C# 版沒有測到、移植時補的規則：App 的指令、全量刷新、鎖定與刷新模式、認證的重新檢查（`monitor_engine/commands.rs`）。
//! 故意放進移植錯誤時沒有測試失敗，才補在這裡；期望值照 C# 的原始碼（MonitorEngine.Commands.cs）。
//! 比較細的情境（限流與橫幅、退避、驗證、補做的完整重抓、狀態表的讀回等）另外寫成 C# 的測試在 C# 版跑過，結果相同。
#![allow(non_snake_case)]

use iigy_core::CoreError;
use iigy_core::auth::AuthStatus;
use iigy_core::cancel::Cancel;
use iigy_core::engine::EngineCommand;
use iigy_core::models::{AuthMode, RefreshMode, RepoOverride};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::engine_harness::{LIST_A_PATH, PROBE_A_PATH, PULLS_PATH, RUNS_PATH, other_fake_token, start};
use iigy_test_support::fake_data::{self, Item, REPO_ID};
use iigy_test_support::fake_github::API_BASE;
use iigy_test_support::{EngineHarness, FAKE_TOKEN};
use serde_json::json;

use super::gaps_requests::{
    ALWAYS, JOBS_PATH, RATE_LIMIT_PATH, STUCK_DETAIL_PATH, USER_PATH, deny, go_offline, quiet, recent_failure,
    running_run, with_stuck_run_off_first_page, yesterday_success,
};
use super::review_early::third_fake_token;
use super::status::MUTED;

const LIST_B_PATH: &str = "/user/repos?affiliation=collaborator&per_page=100";
const PROBE_B_PATH: &str = "/user/repos?affiliation=collaborator&sort=pushed&per_page=100";

/// 協作 repo：擁有者不是我。
const COLLABORATOR: &str = "carol/shared-tool";
const COLLABORATOR_REPO_ID: i64 = 2006;

const UNAUTHORIZED: u16 = 401;
const FORBIDDEN: u16 = 403;
const BAD_GATEWAY: u16 = 502;

const NOT_ACCESSIBLE: &str = "Resource not accessible by integration";

const STEP: TimeSpan = tuning::PROBE_INTERVAL;
const TICK: TimeSpan = tuning::ENGINE_TICK;
const FIVE_MINUTES: TimeSpan = TimeSpan::from_mins(5);

// ── 沒有事要做的指令 ──────────────────────────────────────────────

/// 沒有離線時，網路恢復的通知不送任何請求；重複的鎖定狀態也不會再全量刷新一次。
#[tokio::test]
async fn 連線正常時的網路通知與重複的解鎖不送請求() {
    let h = quiet().await;

    assert_eq!(h.post_and_drain(EngineCommand::NetworkAvailable).await, 0);
    assert_eq!(h.post_and_drain(EngineCommand::SetLocked(false)).await, 0);
}

// ── 寫入失敗的指令 ────────────────────────────────────────────────

/// 靜音與「完成時通知我」都先寫 DB 再改記憶體：寫不進去就不生效，只寫 error.log。
#[tokio::test]
async fn 靜音與標記寫不進資料庫時不生效() {
    let h = EngineHarness::create(|h| h.main.runs.lock().push(running_run()));
    h.drain().await;
    for table in ["repo_overrides", "watched_runs"] {
        h.execute(&format!(
            "CREATE TRIGGER block_{table} BEFORE INSERT ON {table} BEGIN SELECT RAISE(ABORT, '測試注入的寫入失敗'); END;"
        ));
    }

    h.engine().post(EngineCommand::SetWatched { run_id: 9001, watched: true });
    h.engine().post(EngineCommand::SetOverride { repo_id: REPO_ID, value: MUTED });
    // 抓一輪清單，每個 repo 重新分類一次：記憶體裡沒有留下那個設定。
    h.engine().post(EngineCommand::RepoManagerOpened);
    h.drain().await;

    assert!(h.error_log_text().contains("處理指令 SetWatched"));
    assert!(h.error_log_text().contains("處理指令 SetOverride"));
    assert!(h.last().watched_run_ids.is_empty());
    assert_eq!(h.repo_row(REPO_ID).override_, RepoOverride::NONE);
    assert!(h.repo_row(REPO_ID).monitored);
}

/// 標記不接受已經完成的 run，取消標記則不看：留在資料庫裡的舊標記清得掉。
#[tokio::test]
async fn 已完成的run仍可取消完成時通知我的標記() {
    let h = quiet().await;
    h.cache.set_watched(9001, true).unwrap();
    h.restart().await;
    h.drain().await;
    assert!(h.cache.get_watched().unwrap().contains(&9001));

    h.post_and_drain(EngineCommand::SetWatched { run_id: 9001, watched: false }).await;

    assert!(!h.cache.get_watched().unwrap().contains(&9001));
    assert!(h.last().watched_run_ids.is_empty());
}

/// 靜音中的 repo 不送任何請求，標記它的 run 也一樣。
#[tokio::test]
async fn 標記靜音中repo的run不排E6() {
    let h = with_stuck_run_off_first_page().await;
    h.post_and_drain(EngineCommand::SetOverride { repo_id: REPO_ID, value: MUTED }).await;
    let detail = h.github.count(STUCK_DETAIL_PATH);

    h.post_and_drain(EngineCommand::SetWatched { run_id: 9100, watched: true }).await;
    h.advance_in_steps(tuning::QUIET_MAX * 2.0, STEP).await;

    assert!(h.last().watched_run_ids.contains(&9100));
    assert_eq!(h.github.count(STUCK_DETAIL_PATH), detail);
}

// ── 設定 ──────────────────────────────────────────────────────────

/// 引擎還沒處理就又存了一次：兩個指令看到的都是最後的值（C# 版和 App 共用同一個設定物件），改掉又改回等於沒有改。
/// 認證方式不會多取一次 token、多驗證一次；協作 repo 的時間界線也不會往後移。
#[tokio::test]
async fn 引擎處理之前改掉又改回的設定等於沒有改() {
    let h = with_collaborator(|h| h.change_settings(|settings| settings.include_collaborator_repos = true));
    h.drain().await;
    h.advance(TICK).await;
    let baseline = || h.cache.get_repo_states().unwrap()[&COLLABORATOR_REPO_ID].baseline_t0;
    let (tokens, before) = (h.tokens.calls(), baseline());

    for (collaborators, auth_mode) in [(false, AuthMode::Pat), (true, AuthMode::GhCli)] {
        h.save_settings(|settings| {
            settings.include_collaborator_repos = collaborators;
            settings.auth_mode = auth_mode;
        });
    }

    assert_eq!(h.drain().await, 0);
    assert_eq!(h.tokens.calls(), tokens);
    assert_eq!(baseline(), before);
}

// ── 協作 repo ─────────────────────────────────────────────────────

/// 強制納入協作 repo 之後才需要探測 B：立即送一次。探測 B 已經排好時，別的設定不會讓它提前。
#[tokio::test]
async fn 強制納入協作repo時立即送探測B而之後的設定不提前它() {
    let h = with_collaborator(|_| {});
    h.drain().await;
    h.post_and_drain(EngineCommand::RepoManagerOpened).await;
    assert_eq!(h.github.count(PROBE_B_PATH), 0);

    let forced = RepoOverride { muted: false, force_included: true };
    h.post_and_drain(EngineCommand::SetOverride { repo_id: COLLABORATOR_REPO_ID, value: forced }).await;
    assert_eq!(h.github.count(PROBE_B_PATH), 1);

    h.advance(TimeSpan::from_secs(10)).await;
    h.post_and_drain(EngineCommand::SetOverride { repo_id: REPO_ID, value: MUTED }).await;
    assert_eq!(h.github.count(PROBE_B_PATH), 1);
}

/// 離線時開啟 repo 管理頁：不排完整重抓，要求留著，由下一輪帶上清單 B。
#[tokio::test]
async fn 離線時開啟repo管理頁由下一輪完整重抓帶上清單B() {
    let h = with_collaborator(|_| {});
    h.drain().await;
    go_offline(&h).await;
    h.post_and_drain(EngineCommand::RepoManagerOpened).await;

    h.github.set_network_down(false);
    h.advance(tuning::OFFLINE_PROBE_INITIAL).await;
    assert!(!h.last().offline);
    assert_eq!((h.github.count(LIST_A_PATH), h.github.count(LIST_B_PATH)), (1, 0));

    h.advance_in_steps(tuning::REPO_LIST_REFRESH, FIVE_MINUTES).await;
    assert_eq!((h.github.count(LIST_A_PATH), h.github.count(LIST_B_PATH)), (2, 1));
}

/// 「包含協作 repo」關掉再打開：時間界線是最後一次打開的時間，不是第一次。
#[tokio::test]
async fn 關掉再打開包含協作repo時以最後一次打開為界線() {
    let h = with_collaborator(|_| {});
    h.drain().await;
    // 第一次打開之後兩個請求都失敗，還沒看到協作 repo 就關掉了。
    deny(&h, LIST_A_PATH, 1, BAD_GATEWAY, "Server Error", &[]);
    deny(&h, PROBE_B_PATH, 1, BAD_GATEWAY, "Server Error", &[]);
    h.save_settings(|settings| settings.include_collaborator_repos = true);
    h.drain().await;
    assert!(h.last().repos.iter().all(|row| row.repo.id != COLLABORATOR_REPO_ID));
    h.save_settings(|settings| settings.include_collaborator_repos = false);
    h.drain().await;
    h.advance(FIVE_MINUTES).await;

    let opened_at = h.clock.utc_now();
    h.save_settings(|settings| settings.include_collaborator_repos = true);
    h.drain().await;

    assert!(h.repo_row(COLLABORATOR_REPO_ID).monitored);
    let states = h.cache.get_repo_states().unwrap();
    assert_eq!(states[&COLLABORATOR_REPO_ID].baseline_t0, Some(opened_at));
}

// ── 全量刷新與等錯誤重試的目標 ────────────────────────────────────

/// 兩個探測收到權限不足後，一小時內全量刷新不提前；暫停模式下滿一小時由全量刷新送。
#[tokio::test]
async fn 探測等權限重試時全量刷新不提前而暫停模式下到期就送() {
    for path in [PROBE_A_PATH, PROBE_B_PATH] {
        let h = with_collaborator(|h| h.change_settings(|settings| settings.include_collaborator_repos = true));
        h.drain().await;
        deny(&h, path, 1, FORBIDDEN, NOT_ACCESSIBLE, &[]);
        h.post_and_drain(EngineCommand::RefreshAll).await;
        let probes = h.github.count(path);

        h.post_and_drain(EngineCommand::RefreshAll).await;
        assert_eq!(h.github.count(path), probes, "{path}");

        h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
        h.advance(tuning::PERMISSION_RETRY_INTERVAL).await;
        assert_eq!(h.github.count(path), probes, "{path}");
        h.post_and_drain(EngineCommand::RefreshAll).await;
        assert_eq!(h.github.count(path), probes + 1, "{path}");
    }
}

/// 長時間暫停後送出紀錄已經清掉：當成已經到了重試的時間。
#[tokio::test]
async fn 送出紀錄被清掉的重試目標在全量刷新時送出() {
    let h = quiet().await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    deny(&h, RUNS_PATH, 1, FORBIDDEN, NOT_ACCESSIBLE, &[]);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    let runs = h.github.count(RUNS_PATH);

    h.advance(tuning::CLEANUP_INTERVAL).await;
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.count(RUNS_PATH), runs + 1);
}

/// 以暫停模式啟動後第一次全量刷新：補做的完整重抓是維護工作，排在 E4 與 PR 清單之後。
#[tokio::test]
async fn 暫停模式下補做的完整重抓排在E4與PR清單之後() {
    let h = quiet().await;
    h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused);
    h.restart().await;
    h.drain().await;
    let before = h.github.api_requests().len();

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.github.api_requests()[before..], [RUNS_PATH, PULLS_PATH, LIST_A_PATH]);
}

/// 補做的完整重抓抓到一半又按 F5：進行中的那一輪就是這一輪，不改送探測。之前的權限錯誤要等整輪抓完才清掉。
#[tokio::test]
async fn 補做的完整重抓進行中再刷新時不改送探測() {
    let second_page = format!("{LIST_A_PATH}&page=2");
    let next = format!("<{API_BASE}{second_page}>; rel=\"next\"");
    let h = quiet().await;
    h.change_settings(|settings| settings.refresh_mode = RefreshMode::Paused);
    h.restart().await;
    h.drain().await;
    deny(&h, LIST_A_PATH, 1, FORBIDDEN, NOT_ACCESSIBLE, &[]);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    h.advance(tuning::PERMISSION_RETRY_INTERVAL).await;
    let body = json!([h.main.repo.to_value()]);
    h.github.override_times(LIST_A_PATH, 1, move |github, _| Ok(github.json(200, &body, &[("Link", &next)])));
    let (lists, probes) = (h.github.count(LIST_A_PATH), h.github.count(PROBE_A_PATH));

    h.engine().post(EngineCommand::RefreshAll);
    h.step_until(|h| h.github.count(LIST_A_PATH) == lists + 1).await;
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!((h.github.count(LIST_A_PATH), h.github.count(&second_page)), (lists + 1, 1));
    assert_eq!(h.github.count(PROBE_A_PATH), probes);
    assert!(h.last().repo_list_fetched);
}

// ── 鎖定與暫停 ────────────────────────────────────────────────────

/// 離線探測不受鎖定下限與暫停模式影響，恢復連線的時間一樣。
#[tokio::test]
async fn 離線時鎖定或暫停不影響離線探測() {
    for command in [EngineCommand::SetLocked(true), EngineCommand::SetRefreshMode(RefreshMode::Paused)] {
        let h = quiet().await;
        go_offline(&h).await;
        let probes = h.github.count(RATE_LIMIT_PATH);
        let name = command.name();
        h.post_and_drain(command).await;

        h.advance(tuning::OFFLINE_PROBE_INITIAL).await;

        assert_eq!(h.github.count(RATE_LIMIT_PATH), probes + 1, "{name}");
    }
}

/// 鎖定只把太快到期的往後延，不會讓一小時一次的清單、半小時一次的 PR 清單提前。
#[tokio::test]
async fn 鎖定不會讓較晚的目標提前() {
    let h = quiet().await;
    let sent = |h: &EngineHarness| (h.github.count(LIST_A_PATH), h.github.count(PULLS_PATH));
    let before = sent(&h);

    h.post_and_drain(EngineCommand::SetLocked(true)).await;
    h.advance_in_steps(tuning::LOCKED_MIN_INTERVAL * 2.0, STEP).await;

    assert_eq!(sent(&h), before);
}

/// 從暫停恢復時立即全量刷新，不等各目標自己的間隔（spec §6.2）。
#[tokio::test]
async fn 從暫停恢復時立即全量刷新() {
    let h = quiet().await;
    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;
    let before = h.github.api_requests().len();

    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Auto)).await;

    assert_eq!(h.github.api_requests()[before..], [PROBE_A_PATH, RUNS_PATH, PULLS_PATH]);
}

// ── 認證 ──────────────────────────────────────────────────────────

/// 「忽略 GH_TOKEN」會改變 token 的來源：重新取得 token，並用 E1 驗證一次。
#[tokio::test]
async fn 改變忽略環境變數的設定時重新取得token並驗證() {
    let h = quiet().await;
    h.tokens.returns(&other_fake_token());
    let verified = h.github.count(USER_PATH);

    h.save_settings(|settings| settings.ignore_gh_token_env = !settings.ignore_gh_token_env);
    h.drain().await;

    assert_eq!(h.tokens.calls(), 2);
    assert_eq!(h.github.count(USER_PATH), verified + 1);
    assert_eq!(h.last().auth, AuthStatus::Ok);
}

/// 未登入期間每 5 分鐘重新取得 token：拿到不同的值就驗證並恢復輪詢；手動重新檢查過的從那時重新起算。
#[tokio::test]
async fn 未登入時定期重新取得token而拿到新的值就恢復() {
    let h = EngineHarness::create_without_token(|h| {
        h.tokens.returns_none();
        h.main.runs.lock().push(yesterday_success());
    });
    h.drain().await;
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    h.tokens.returns_none();
    h.advance(TimeSpan::from_secs(200)).await;
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    assert_eq!(h.tokens.calls(), 2);

    h.tokens.returns_none().returns(FAKE_TOKEN);
    h.advance_in_steps(tuning::AUTH_RECHECK_INTERVAL - TICK, STEP).await;
    assert_eq!(h.tokens.calls(), 2);
    h.advance(TICK).await;
    assert_eq!(h.tokens.calls(), 3);
    assert_eq!(h.github.api_requests(), [] as [String; 0]);

    h.advance_in_steps(tuning::AUTH_RECHECK_INTERVAL - TICK, STEP).await;
    assert_eq!(h.tokens.calls(), 3);
    h.advance(TICK).await;
    assert_eq!(h.tokens.calls(), 4);
    assert_eq!(h.last().auth, AuthStatus::Ok);
    assert!(h.github.count(RUNS_PATH) > 0);
}

/// 定期重新檢查失敗：寫 error.log，仍是未登入，不用被拒的 token 送出 E1。
#[tokio::test]
async fn 定期重新取得token失敗時仍是未登入且不送請求() {
    let h = rejected().await;
    let before = h.github.api_requests().len();
    h.tokens.fails(CoreError::InvalidOperation("模擬的 gh 執行失敗".to_owned()));

    h.advance(tuning::AUTH_RECHECK_INTERVAL).await;

    assert_eq!(h.tokens.calls(), 3);
    assert!(h.error_log_text().contains("模擬的 gh 執行失敗"));
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(h.github.api_requests().len(), before);
}

/// 換到的新 token 還在驗證（E1 一直 5xx）：驗證到有結果為止，期間不再定期重新取得 token。
#[tokio::test]
async fn 驗證新token期間不定期重新取得token() {
    let h = rejected().await;
    h.tokens.returns(&other_fake_token());
    deny(&h, USER_PATH, ALWAYS, BAD_GATEWAY, "Server Error", &[]);
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    assert_eq!(h.tokens.calls(), 3);

    h.advance_in_steps(tuning::AUTH_RECHECK_INTERVAL * 2.0, STEP).await;

    assert_eq!(h.tokens.calls(), 3);
}

/// 已登入時換到新 token、E1 還在退避：再按一次「重新檢查」立即再驗證，不等退避。
#[tokio::test]
async fn 驗證退避中再按重新檢查時立即再驗證() {
    let h = quiet().await;
    h.tokens.returns(&other_fake_token()).returns(&other_fake_token());
    deny(&h, USER_PATH, 1, BAD_GATEWAY, "Server Error", &[]);
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    let verified = h.github.count(USER_PATH);

    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_eq!(h.github.count(USER_PATH), verified + 1);
    assert_eq!(h.last().auth, AuthStatus::Ok);
}

/// 已登入時拿回以前被拒過的那一把：不算換到新的值，但是目前的 token 確實換了，要驗證到有結果為止。
#[tokio::test]
async fn 已登入時拿回被拒過的token也重試到驗證成功() {
    let h = quiet().await;
    h.tokens.returns(&other_fake_token()).returns(FAKE_TOKEN);
    deny(&h, PROBE_A_PATH, 1, UNAUTHORIZED, "Bad credentials", &[]);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!((h.tokens.calls(), h.last().auth), (2, AuthStatus::Ok));

    let verified = h.github.count(USER_PATH);
    deny(&h, USER_PATH, 1, BAD_GATEWAY, "Server Error", &[]);
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    assert_eq!(h.github.count(USER_PATH), verified + 1);
    h.advance_in_steps(tuning::AUTH_RECHECK_INTERVAL, STEP).await;

    assert_eq!(h.github.count(USER_PATH), verified + 2);
    assert_eq!((h.tokens.calls(), h.last().auth), (3, AuthStatus::Ok));
}

/// 等驗證期間 token 不見了：放棄驗證，不送沒有憑證的 E1；從那時起每 5 分鐘重新取得 token，拿到就恢復。
#[tokio::test]
async fn 等驗證時token不見了就改由定期重新檢查恢復() {
    let h = EngineHarness::create(|h| h.main.runs.lock().push(recent_failure()));
    h.drain().await;
    h.tokens.returns(&other_fake_token());
    deny(&h, USER_PATH, ALWAYS, BAD_GATEWAY, "Server Error", &[]);
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    h.advance_in_steps(tuning::AUTH_RECHECK_INTERVAL * 1.5, STEP).await;
    assert_eq!(h.tokens.calls(), 2);

    // E1 還在退避，使用者操作收到 401，重新取得 token 卻拿不到。
    deny(&h, JOBS_PATH, 1, UNAUTHORIZED, "Bad credentials", &[]);
    h.tokens.returns_none().returns(&third_fake_token());
    let copied = h.engine().copy_failed_log(REPO_ID, 9001, &Cancel::none()).await.unwrap();
    assert!(!copied.success);
    h.drain().await;
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    let verified = h.github.count(USER_PATH);
    h.github.remove_overrides(USER_PATH);

    h.advance_in_steps(tuning::AUTH_RECHECK_INTERVAL - TICK, STEP).await;
    assert_eq!((h.tokens.calls(), h.github.count(USER_PATH)), (3, verified));
    h.advance(TICK).await;

    assert_eq!((h.tokens.calls(), h.github.count(USER_PATH)), (4, verified + 1));
    assert_eq!(h.last().auth, AuthStatus::Ok);
}

/// 手動重新檢查被拒的 token 只驗證一次，放棄那次驗證之後不留著：之後換到的新 token 照樣驗證到成功為止。
#[tokio::test]
async fn 放棄驗證之後換到的新token仍重試到驗證成功() {
    let h = rejected().await;
    // 同一步裡連按兩次：第一次拿回被拒的那一把，第二次拿不到。
    h.tokens.returns(FAKE_TOKEN).returns_none();
    let verified = h.github.count(USER_PATH);
    h.engine().post(EngineCommand::RecheckAuth);
    h.post_and_drain(EngineCommand::RecheckAuth).await;
    assert_eq!((h.tokens.calls(), h.github.count(USER_PATH)), (4, verified));

    h.tokens.returns(&other_fake_token());
    deny(&h, USER_PATH, 1, BAD_GATEWAY, "Server Error", &[]);
    h.advance(tuning::AUTH_RECHECK_INTERVAL).await;
    assert_eq!((h.tokens.calls(), h.github.count(USER_PATH)), (5, verified + 1));
    h.advance_in_steps(tuning::AUTH_RECHECK_INTERVAL - TICK, STEP).await;

    assert_eq!(h.last().auth, AuthStatus::Ok);
}

// ── 輔助 ───────────────────────────────────────────────────────────

/// 冷啟動之後 token 被拒、重新取得又拿回同一把：未登入。
async fn rejected() -> EngineHarness {
    let h = quiet().await;
    h.tokens.returns(FAKE_TOKEN);
    deny(&h, PROBE_A_PATH, 1, UNAUTHORIZED, "Bad credentials", &[]);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.last().auth, AuthStatus::Unauthorized);
    assert_eq!(h.tokens.calls(), 2);
    h
}

/// 預設的 repo 之外，還有一個看得到的協作 repo。
fn with_collaborator(arrange: impl FnOnce(&EngineHarness)) -> EngineHarness {
    EngineHarness::create(|h| {
        h.main.runs.lock().push(yesterday_success());
        h.github.add_collaborated_repo(shared_tool());
        arrange(h);
    })
}

fn shared_tool() -> Item {
    fake_data::repo(COLLABORATOR_REPO_ID, COLLABORATOR, Some(start() - TimeSpan::from_days(1))).owner(4001, "User")
}
