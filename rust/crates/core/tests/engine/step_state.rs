//! 步驟的狀態與 DB 之間，翻譯的測試看不出差別的規則（MonitorEngine.State.cs、MonitorEngine.Snapshot.cs；C# 版沒有對應的測試）：
//! 故意改錯程式時沒有任何測試失敗，所以補上。期望值用同樣的情境在 C# 版的引擎上跑過。

use iigy_core::engine::EngineCommand;
use iigy_core::models::{OverallState, RepoOverride};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::EngineHarness;
use iigy_test_support::engine_harness::{PULLS_PATH, RUNS_PATH, SEED_PATH, WORKFLOWS_PATH, start};
use iigy_test_support::fake_data::{self, REPO_ID, run};

const MUTED: RepoOverride = RepoOverride { muted: true, force_included: false };

/// 每個 repo 的狀態（問題標示、最近一次成功等）都寫不進資料庫。
const BLOCK_REPO_WRITES: &str = "
    CREATE TRIGGER block_repo_update BEFORE UPDATE ON repos
    BEGIN SELECT RAISE(ABORT, '測試擋住 repos 的寫入'); END;";

const FORBIDDEN_MESSAGE: &str = "Resource not accessible by integration";

/// 先改記憶體再寫 DB：寫不進去時畫面照樣看得到問題。
#[tokio::test]
async fn 寫不進資料庫的問題標示畫面照樣顯示() {
    let h = EngineHarness::create(success_a_day_ago);
    h.drain().await;
    h.execute(BLOCK_REPO_WRITES);
    h.github.override_error(PULLS_PATH, 403, FORBIDDEN_MESSAGE);

    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert!(problem_note(&h).contains("缺少 Pull requests 權限"));
    assert_eq!(h.cache.get_repo_states().unwrap()[&REPO_ID].problem_note, None);
}

/// 成功的時間先記在記憶體：寫 DB 一直失敗時，這些成功的回應仍算數，不會變成「無法更新」。
#[tokio::test]
async fn 成功時間一直寫不進資料庫時不算無法更新() {
    let h = EngineHarness::create(success_a_day_ago);
    h.drain().await;
    h.execute(BLOCK_REPO_WRITES);

    h.advance_in_steps(tuning::STALE_DATA_THRESHOLD + tuning::QUIET_MAX, tuning::QUIET_MAX).await;

    assert!(h.error_log_text().contains("測試擋住 repos 的寫入"));
    assert_eq!(h.last().summary.stale_repo_count, 0);
}

/// 從開始監看起算：靜音之前的成功時間再舊也不算「無法更新」。
#[tokio::test]
async fn 取消靜音之後不拿靜音之前的成功時間判斷無法更新() {
    let h = EngineHarness::create(success_a_day_ago);
    h.drain().await;
    h.post_and_drain(EngineCommand::SetOverride { repo_id: REPO_ID, value: MUTED }).await;
    h.advance(tuning::STALE_DATA_THRESHOLD * 2.0).await;
    for path in [RUNS_PATH, WORKFLOWS_PATH, PULLS_PATH, SEED_PATH] {
        h.github.override_error(path, 502, "Server Error");
    }
    let muted = h.snapshots().len();

    h.post_and_drain(EngineCommand::SetOverride { repo_id: REPO_ID, value: RepoOverride::NONE }).await;

    let stale: Vec<_> = h.snapshots()[muted..].iter().map(|snapshot| snapshot.summary.stale_repo_count).collect();
    assert!(stale.iter().all(|count| *count == 0), "{stale:?}");
    assert!(h.repo_row(REPO_ID).monitored);
}

/// 上一次執行記下的界線比這次啟動早：以這次啟動為準，程式沒開的期間完成的不通知。
#[tokio::test]
async fn 上一次執行的界線不早於這次啟動() {
    let h = EngineHarness::create(|h| h.cache.set_override(REPO_ID, MUTED).unwrap());
    h.drain().await;
    h.advance(TimeSpan::from_mins(10)).await;
    h.post_and_drain(EngineCommand::SetOverride { repo_id: REPO_ID, value: RepoOverride::NONE }).await;
    let unmuted_at = h.clock.utc_now();
    assert_eq!(h.cache.get_repo_states().unwrap()[&REPO_ID].baseline_t0, Some(unmuted_at));

    let failed_at = unmuted_at + TimeSpan::from_mins(5);
    h.main.runs.lock().push(run(9001, 42, "completed", Some("failure"), unmuted_at).updated(failed_at));
    h.clock.advance(TimeSpan::from_mins(20));
    h.restart().await;
    h.drain().await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert!(h.toasts().is_empty());
    assert!(h.cache.contains(9001, 1, "failure").unwrap());
}

/// repo 的欄位變了、run 沒變（回 304）：追蹤的分支照新的預設分支。
#[tokio::test]
async fn 預設分支改變時追蹤的分支跟著換() {
    let h = EngineHarness::create(|h| {
        success_a_day_ago(h);
        let created = start() - TimeSpan::from_days(1);
        h.main.runs.lock().push(run(9002, 43, "completed", Some("failure"), created).branch("develop"));
    });
    h.drain().await;
    assert_eq!(h.last().summary.state, OverallState::Success);

    h.main.repo.set("default_branch", "develop");
    h.advance(tuning::PROBE_INTERVAL).await;

    assert_eq!(h.last().summary.state, OverallState::Failure);
    assert_eq!(h.last().summary.failing_count, 1);
}

/// 同一個 repo 的多個問題依目標種類排列（workflow 清單在 PR 清單之前），和發生的先後無關。
#[tokio::test]
async fn 同一個repo的問題依目標種類排列() {
    let h = EngineHarness::create(success_a_day_ago);
    h.drain().await;
    h.github.override_error(PULLS_PATH, 403, FORBIDDEN_MESSAGE);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    let pulls_only = problem_note(&h);
    assert!(pulls_only.contains("缺少 Pull requests 權限"));

    h.github.override_error(WORKFLOWS_PATH, 403, FORBIDDEN_MESSAGE);
    h.advance(tuning::WORKFLOWS_REFRESH).await;

    assert_eq!(problem_note(&h), format!("權限不足；{pulls_only}"));
}

/// 第一次載入一直查不到的 repo 最多擋 `STALE_DATA_THRESHOLD`：**超過**才放行，剛好相等時還在等。
#[tokio::test]
async fn 第一次載入查不到的repo剛好滿門檻時還在等() {
    let h = EngineHarness::create(|h| {
        h.github.override_error(RUNS_PATH, 500, "Server Error");
        let name = "octo-org/other-app";
        let other = h.github.add_repo(fake_data::repo(2002, name, Some(start() - TimeSpan::from_days(2))));
        let created = start() - TimeSpan::from_days(1);
        other.runs.lock().push(run(9101, 7, "completed", Some("success"), created).in_repo(2002, name));
    });
    h.drain().await;

    h.advance_in_steps(tuning::STALE_DATA_THRESHOLD, tuning::QUIET_MAX).await;
    assert_eq!(h.last().summary.state, OverallState::NoData);

    h.clock.advance(TimeSpan::from_ticks(1));
    h.step().await;
    assert_eq!(h.last().summary.state, OverallState::Success);
}

// ── 輔助 ──────────────────────────────────────────────────────────

/// 預設分支在一天前成功：安靜間隔是上限。
fn success_a_day_ago(h: &EngineHarness) {
    h.main.runs.lock().push(run(9001, 42, "completed", Some("success"), start() - TimeSpan::from_days(1)));
}

fn problem_note(h: &EngineHarness) -> String {
    h.repo_row(REPO_ID).problem_note.unwrap_or_default()
}
