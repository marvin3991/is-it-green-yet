//! 每一列的可操作性與寫入權限（MonitorEngineActionTests.cs；第二階段 spec §4、§7）：快照的 `actions` 與 `writes_enabled`。
//! `TokenIdentity不含token原文` 在 engine_text.rs。

use iigy_core::cancel::Cancel;
use iigy_core::engine::{ActionBlock, EngineCommand, RunActions};
use iigy_core::models::RefreshMode;
use iigy_core::time::TimeSpan;
use iigy_core::tuning;
use iigy_test_support::engine_harness::{LIST_A_PATH, other_fake_token, start};
use iigy_test_support::{EngineHarness, FAKE_TOKEN, fake_data};
use serde_json::{Value, json};

use crate::write_support::{FAILED_RUN_ID, create, failed_run, one_day_ago};

/// classic token 的 scope，不含 repo。
const SCOPES_WITHOUT_REPO: &str = "read:org, workflow";

const BOB_ID: i64 = 1002;
const BOB_LOGIN: &str = "bob";

const OTHER_REPO_ID: i64 = 2002;
const OTHER_REPO_NAME: &str = "octo-org/sample-api";

const fn actions(
    run_attempt: i32,
    rerun_failed_jobs: ActionBlock,
    rerun_all: ActionBlock,
    cancel: ActionBlock,
) -> RunActions {
    RunActions {
        repo_id: fake_data::REPO_ID,
        run_attempt,
        rerun_failed_jobs,
        rerun_all,
        cancel,
        show_force_cancel: false,
        force_cancel: ActionBlock::ForceNotYet,
    }
}

/// 沒有任何條件擋住時，一天前失敗的 run 的可操作性。
const fn allowed(attempt: i32) -> RunActions {
    actions(attempt, ActionBlock::None, ActionBlock::None, ActionBlock::Completed)
}

/// 預設的那一筆失敗的 run 在最後一份快照裡的可操作性。
fn failed_actions(h: &EngineHarness) -> RunActions {
    h.last().actions[&FAILED_RUN_ID]
}

fn set_push(h: &EngineHarness, push: bool) {
    h.main.repo.set("permissions", json!({ "admin": false, "push": push, "pull": true }));
}

/// 清單回應不再帶 `permissions`（null 和沒有這個欄位一樣，都是不確定）。
fn remove_permissions(h: &EngineHarness) {
    h.main.repo.set("permissions", Value::Null);
}

#[track_caller]
fn assert_all_blocked(actions: RunActions, block: ActionBlock) {
    assert_eq!(actions.rerun_failed_jobs, block);
    assert_eq!(actions.rerun_all, block);
    assert_eq!(actions.cancel, block);
    assert_eq!(actions.force_cancel, block);
    assert!(!actions.show_force_cancel);
}

#[tokio::test]
async fn 寫入功能關閉時快照的writes_enabled是false() {
    let h = EngineHarness::create(|h| h.main.runs.lock().push(failed_run()));
    h.drain().await;

    let snapshots = h.snapshots();
    assert!(snapshots.iter().all(|snapshot| !snapshot.writes_enabled));

    // 啟動時讀 DB 發布的第一份快照還沒有任何一列：可操作性是空的。
    assert!(snapshots[0].rows.is_empty());
    assert!(snapshots[0].actions.is_empty());

    h.save_settings(|settings| settings.allow_write_actions = true);
    h.step().await;

    assert!(h.last().writes_enabled);
}

#[tokio::test]
async fn 快照帶出每一列的可操作性() {
    const RUNNING_ID: i64 = 9002;
    const NIGHTLY_RUN_ID: i64 = 9003;
    const NIGHTLY_WORKFLOW_ID: i64 = 161336;
    let h = create(|h| {
        h.main.workflows.lock().push(
            fake_data::workflow_of(
                NIGHTLY_WORKFLOW_ID,
                "Nightly",
                ".github/workflows/nightly.yml",
                fake_data::REPO_NAME,
            )
            .with("state", "disabled_manually"),
        );
        let two_days_ago = start() - TimeSpan::from_days(2);
        *h.main.runs.lock() = vec![
            fake_data::run(RUNNING_ID, 43, "in_progress", None, start() - TimeSpan::from_mins(5)),
            failed_run().attempt(2),
            fake_data::run(NIGHTLY_RUN_ID, 7, "completed", Some("success"), two_days_ago)
                .updated(two_days_ago + TimeSpan::from_mins(5))
                .workflow_id(NIGHTLY_WORKFLOW_ID)
                .name(Some("Nightly")),
        ];
    });
    h.drain().await;

    let snapshot = h.last();
    assert!(snapshot.writes_enabled);
    let mut rows: Vec<i64> = snapshot.rows.iter().map(|row| row.run.id).collect();
    let mut keys: Vec<i64> = snapshot.actions.keys().copied().collect();
    rows.sort_unstable();
    keys.sort_unstable();
    assert_eq!(rows, keys);
    assert_eq!(snapshot.actions[&FAILED_RUN_ID], allowed(2));
    assert_eq!(
        snapshot.actions[&RUNNING_ID],
        actions(1, ActionBlock::NotCompleted, ActionBlock::NotCompleted, ActionBlock::None)
    );

    // workflow 的狀態取自本地的 workflow 清單（E3）。
    assert_eq!(
        snapshot.actions[&NIGHTLY_RUN_ID],
        actions(1, ActionBlock::NoFailedJobs, ActionBlock::WorkflowDisabled, ActionBlock::Completed)
    );
}

// ── scope（第二階段 spec §4.1）────────────────────────────────────

#[tokio::test]
async fn scope不含repo時停用寫入() {
    let h = create(|h| h.github.set_oauth_scopes(FAKE_TOKEN, SCOPES_WITHOUT_REPO));
    h.drain().await;

    assert_all_blocked(failed_actions(&h), ActionBlock::MissingPermission);
}

#[tokio::test]
async fn scope以逗號分隔去掉空白不分大小寫找repo() {
    // 只有 public_repo 也當成不夠（spec §4.1 推測）；值是空的（fine-grained token）是不確定，不停用。
    for (scopes, expected) in [
        ("read:org, repo, workflow", ActionBlock::None),
        (" REPO ,workflow", ActionBlock::None),
        ("", ActionBlock::None),
        (",", ActionBlock::None),
        ("public_repo", ActionBlock::MissingPermission),
        ("repo:status, read:org", ActionBlock::MissingPermission),
    ] {
        let h = create(|h| h.github.set_oauth_scopes(FAKE_TOKEN, scopes));
        h.drain().await;

        assert_eq!(failed_actions(&h).rerun_all, expected, "{scopes:?}");
    }
}

#[tokio::test]
async fn 換成沒有scope_header的token後不再停用寫入() {
    let h = create(|h| h.github.set_oauth_scopes(FAKE_TOKEN, SCOPES_WITHOUT_REPO));
    h.drain().await;
    assert_eq!(failed_actions(&h).rerun_all, ActionBlock::MissingPermission);

    // 換到另一把 token，它的 E1 遇到連線失敗（沒有回應）：新 token 的回應出現之前是不確定，舊 token 記下的 scope 不算。
    h.github.set_network_down(true);
    h.tokens.returns(&other_fake_token());
    h.engine().post(EngineCommand::RecheckAuth);
    assert_eq!(h.step().await, 1);
    assert!(!h.last().offline);
    assert_eq!(failed_actions(&h), allowed(1));

    // 新 token 的回應沒有 X-OAuth-Scopes（例如 fine-grained token）：仍是不確定。
    h.github.set_network_down(false);
    h.advance(tuning::OFFLINE_PROBE_MAX).await;
    let bearer = format!("Bearer {}", other_fake_token());
    assert!(h.github.requests().iter().any(|request| request.header("Authorization") == Some(&bearer)));
    assert_eq!(failed_actions(&h), allowed(1));
}

/// 離線的那幾個請求沒有回應，不會把之前讀到的 scope 換成「不確定」：仍是缺少權限，不是離線。
/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 連線失敗不改變scope的判讀() {
    let h = create(|h| h.github.set_oauth_scopes(FAKE_TOKEN, SCOPES_WITHOUT_REPO));
    h.drain().await;
    h.github.set_network_down(true);
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert!(h.last().offline);
    assert_all_blocked(failed_actions(&h), ActionBlock::MissingPermission);
}

// ── push（第二階段 spec §4.1）─────────────────────────────────────

#[tokio::test]
async fn push為false的repo停用寫入() {
    const OTHER_RUN_ID: i64 = 9101;
    let h = create(|h| {
        set_push(h, false);
        let other = h.github.add_repo(fake_data::repo(OTHER_REPO_ID, OTHER_REPO_NAME, Some(one_day_ago())).push(true));
        other.runs.lock().push(
            fake_data::run(OTHER_RUN_ID, 5, "completed", Some("failure"), one_day_ago())
                .updated(one_day_ago() + TimeSpan::from_mins(5))
                .in_repo(OTHER_REPO_ID, OTHER_REPO_NAME),
        );
    });
    h.drain().await;

    assert_all_blocked(failed_actions(&h), ActionBlock::MissingPermission);

    // 只停用那個 repo：push 是 true 的 repo 照常可以寫。
    assert_eq!(h.last().actions[&OTHER_RUN_ID].rerun_all, ActionBlock::None);
}

/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 清單裡的push改變時照新的值() {
    let h = create(|h| set_push(h, false));
    h.drain().await;

    for (push, expected) in [(true, ActionBlock::None), (false, ActionBlock::MissingPermission)] {
        set_push(&h, push);
        h.advance(tuning::REPO_LIST_REFRESH).await;
        assert_eq!(failed_actions(&h).rerun_all, expected);
    }
}

#[tokio::test]
async fn 重新啟動後從資料庫讀回push權限() {
    let h = create(|h| set_push(h, false));
    h.drain().await;
    assert_eq!(failed_actions(&h).rerun_all, ActionBlock::MissingPermission);

    // 重新啟動後清單回應不再帶 permissions 物件（不確定）：不蓋掉 DB 讀回來的 false。
    remove_permissions(&h);
    h.restart().await;
    let snapshots = h.snapshots().len();
    let requests = h.github.api_requests().len();
    h.drain().await;

    // 啟動時只讀 DB 發布的第一份快照就已經停用；之後抓到的清單沒有 permissions，仍是 DB 的值。
    assert_eq!(h.snapshots()[snapshots].actions[&FAILED_RUN_ID].rerun_all, ActionBlock::MissingPermission);
    assert!(h.github.api_requests()[requests..].iter().any(|path| path == LIST_A_PATH));
    assert_all_blocked(failed_actions(&h), ActionBlock::MissingPermission);
}

#[tokio::test]
async fn 換帳號後舊帳號的push為false不再停用() {
    let h = create(|h| set_push(h, false));
    h.drain().await;
    assert_eq!(failed_actions(&h).rerun_all, ActionBlock::MissingPermission);

    // 換成 bob 的 token；bob 看到的清單沒有 permissions 物件，DB 裡也沒有 bob 的資料列：不確定。
    remove_permissions(&h);
    h.github.set_user(fake_data::user_of(BOB_ID, BOB_LOGIN));
    h.tokens.returns(&other_fake_token());
    h.engine().post(EngineCommand::RecheckAuth);

    // 驗證 bob 的這一步還沒抓清單：換帳號的當下就不再用 alice 的值。
    assert_eq!(h.step().await, 1);
    assert_eq!(h.github.api_requests().last().unwrap(), "/user");
    assert_eq!(h.cache.get_account().unwrap().map(|account| account.user_id), Some(BOB_ID));
    assert_eq!(failed_actions(&h), allowed(1));

    h.drain().await;
    assert_eq!(failed_actions(&h), allowed(1));

    // 舊帳號的資料列留在 DB（鍵是 (repo_id, user_id)），只是不再適用。
    assert!(!h.cache.get_repo_permissions(fake_data::MY_ID).unwrap()[&fake_data::REPO_ID]);
}

/// 檢查連線只換帳號、不重讀 push 的表，所以判斷時要比對表是誰的。C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 檢查連線發現是別的帳號時舊帳號的push不算() {
    let h = create(|h| set_push(h, false));
    h.drain().await;
    assert_eq!(failed_actions(&h).rerun_all, ActionBlock::MissingPermission);

    h.github.set_user(fake_data::user_of(BOB_ID, BOB_LOGIN));
    let check = h.engine().check_connection(&Cancel::none()).await.unwrap();
    assert_eq!(check.login.as_deref(), Some(BOB_LOGIN));
    h.step().await;

    assert_eq!(failed_actions(&h).rerun_all, ActionBlock::None);

    // 之後的清單有新內容（不是 304）：這時才有 bob 自己的 push，記在 bob 的表上。
    h.main.set_pushed_at(start());
    h.advance(tuning::REPO_LIST_REFRESH).await;
    assert!(!h.cache.get_repo_permissions(BOB_ID).unwrap()[&fake_data::REPO_ID]);
    assert_eq!(failed_actions(&h).rerun_all, ActionBlock::MissingPermission);
}

#[tokio::test]
async fn 移除的repo重新出現時不沿用舊的push() {
    let h = create(|h| set_push(h, false));
    h.drain().await;
    assert_eq!(failed_actions(&h).rerun_all, ActionBlock::MissingPermission);

    // 連續兩輪不見：repo 連同 DB 的權限資料列一起刪掉（第二階段實作計畫「和 spec 的差異與補充」第 3 列），記憶體也要一致。
    h.main.set_listed(false);
    h.advance(tuning::REPO_LIST_REFRESH).await;
    h.advance(tuning::REPO_LIST_REFRESH).await;
    assert!(h.cache.get_repos().unwrap().iter().all(|repo| repo.id != fake_data::REPO_ID));
    assert!(!h.cache.get_repo_permissions(fake_data::MY_ID).unwrap().contains_key(&fake_data::REPO_ID));

    // 重新出現時清單沒有 permissions 物件：不確定，不沿用刪掉之前的 false。
    remove_permissions(&h);
    h.main.set_listed(true);
    h.advance(tuning::REPO_LIST_REFRESH).await;

    assert_eq!(failed_actions(&h), allowed(1));
}

// ── 其他共通條件（第二階段 spec §5.4、§7.2）──────────────────────

/// C# 沒有這個測試；期望值是拿同樣的情境問過 C# 版的引擎。
#[tokio::test]
async fn 未登入時所有寫入停用() {
    let h = create(|_| {});
    h.drain().await;

    h.tokens.returns_none();
    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_all_blocked(failed_actions(&h), ActionBlock::NotLoggedIn);
}

#[tokio::test]
async fn 離線時所有寫入停用() {
    let h = create(|_| {});
    h.drain().await;

    h.github.set_network_down(true);
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert!(h.last().offline);
    assert_all_blocked(failed_actions(&h), ActionBlock::Offline);
}

#[tokio::test]
async fn 自動更新暫停時寫入不停用() {
    let h = create(|_| {});
    h.drain().await;

    h.post_and_drain(EngineCommand::SetRefreshMode(RefreshMode::Paused)).await;

    assert_eq!(h.last().refresh_mode, RefreshMode::Paused);
    assert_eq!(failed_actions(&h), allowed(1));
}

// ── 被拒之後的停用（第二階段 spec §4.3）────────────────────────────

#[tokio::test]
async fn 檢查連線清除被拒的停用() {
    let h = create(|_| {});
    h.drain().await;

    h.engine().mark_write_denied(fake_data::REPO_ID, Some(FAKE_TOKEN));
    h.step().await;
    assert_all_blocked(failed_actions(&h), ActionBlock::MissingPermission);

    let check = h.engine().check_connection(&Cancel::none()).await.unwrap();
    assert!(check.ok);
    h.step().await;

    assert_eq!(failed_actions(&h), allowed(1));
}

#[tokio::test]
async fn 換token後被拒的停用不再算() {
    let h = create(|_| {});
    h.drain().await;

    h.engine().mark_write_denied(fake_data::REPO_ID, Some(FAKE_TOKEN));
    h.step().await;
    assert_eq!(failed_actions(&h).rerun_all, ActionBlock::MissingPermission);

    h.tokens.returns(&other_fake_token());
    h.post_and_drain(EngineCommand::RecheckAuth).await;

    assert_eq!(failed_actions(&h), allowed(1));
}
