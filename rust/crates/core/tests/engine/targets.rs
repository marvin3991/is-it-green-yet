//! 輪詢目標與排程的補充測試，C# 版沒有對應的測試方法：故意放進移植錯誤時，翻譯過來的測試沒有抓到的地方。

use iigy_core::engine::EngineCommand;
use iigy_core::models::RefreshMode;
use iigy_core::time::TimeSpan;
use iigy_core::tuning;
use iigy_test_support::engine_harness::{LIST_A_PATH, PROBE_A_PATH, RUNS_PATH, start};
use iigy_test_support::{EngineHarness, fake_data};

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
