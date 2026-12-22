//! Tracking/StatusAggregatorTests.cs。

use std::collections::HashSet;
use std::sync::Arc;

use super::samples::{hours, now, template_run};
use iigy_core::models::{ConnectionIssue, OverallState, RunCategory, RunInfo};
use iigy_core::time::DateTimeOffset;
use iigy_core::tracking::{KeyEvaluation, KeyKind, StatusSummary, TrackingKey, aggregate, tray_tooltip};
use iigy_test_support::TAIPEI;

const REPO_A: i64 = 100;
const REPO_B: i64 = 101;
const FAILURE: Option<RunCategory> = Some(RunCategory::Failure);
const SUCCESS: Option<RunCategory> = Some(RunCategory::Success);

struct K {
    workflow_id: i64,
    repo_id: i64,
    pending: bool,
    failing: bool,
    last_decisive: Option<RunCategory>,
}

const KEY: K = K { workflow_id: 1, repo_id: REPO_A, pending: false, failing: false, last_decisive: None };

fn key(k: K) -> KeyEvaluation {
    let run = RunInfo { id: k.workflow_id * 1000, repo_id: k.repo_id, workflow_id: k.workflow_id, ..template_run() };
    KeyEvaluation {
        key: TrackingKey {
            repo_id: k.repo_id,
            workflow_id: k.workflow_id,
            head_repo_id: k.repo_id,
            head_branch: "main".into(),
        },
        kind: KeyKind::DefaultBranch,
        pending: k.pending,
        last_decisive: k.last_decisive,
        last_decisive_group_run_ids: k.last_decisive.map(|_| run.id).into_iter().collect(),
        last_decisive_at: k.last_decisive.map(|_| now()),
        failing: k.failing,
        latest: Arc::new(run),
    }
}

fn aggregate_all<const N: usize>(keys: [K; N], stale: &[i64]) -> StatusSummary {
    let keys = keys.map(key);
    let stale: HashSet<i64> = stale.iter().copied().collect();
    aggregate(&keys, &stale, ConnectionIssue::NONE)
}

fn summary(state: OverallState, pending_count: usize, failing_count: usize, stale_repo_count: usize) -> StatusSummary {
    StatusSummary { state, pending_count, failing_count, stale_repo_count, issues: ConnectionIssue::NONE }
}

// ── spec §7.3 整體狀態 ──

#[test]
fn 失敗優先於進行中() {
    let actual = aggregate_all(
        [
            K { workflow_id: 1, failing: true, last_decisive: FAILURE, ..KEY },
            K { workflow_id: 2, pending: true, last_decisive: SUCCESS, ..KEY },
            K { workflow_id: 3, last_decisive: SUCCESS, ..KEY },
        ],
        &[],
    );

    assert_eq!(summary(OverallState::Failure, 1, 1, 0), actual);
}

#[test]
fn 只有灰色或未知的鍵算無資料() {
    let actual = aggregate_all([K { workflow_id: 1, ..KEY }, K { workflow_id: 2, ..KEY }], &[]);

    assert_eq!(summary(OverallState::NoData, 0, 0, 0), actual);
}

#[test]
fn 一個成功其餘灰色算綠() {
    let actual = aggregate_all(
        [K { workflow_id: 1, last_decisive: SUCCESS, ..KEY }, K { workflow_id: 2, ..KEY }, K { workflow_id: 3, ..KEY }],
        &[],
    );

    assert_eq!(OverallState::Success, actual.state);
}

#[test]
fn 沒有任何鍵算無資料() {
    assert_eq!(summary(OverallState::NoData, 0, 0, 0), aggregate_all([], &[]));
}

#[test]
fn 無法更新的repo不計進行中但失敗仍計() {
    let actual = aggregate_all(
        [
            K { workflow_id: 1, pending: true, failing: true, last_decisive: FAILURE, ..KEY },
            K { workflow_id: 2, pending: true, last_decisive: SUCCESS, ..KEY },
            K { workflow_id: 3, repo_id: REPO_B, pending: true, last_decisive: SUCCESS, ..KEY },
        ],
        &[REPO_A],
    );

    assert_eq!(summary(OverallState::Failure, 1, 1, 1), actual);
}

#[test]
fn 連線問題不改變狀態色() {
    let issues = ConnectionIssue::OFFLINE | ConnectionIssue::UNAUTHORIZED;
    let scenarios = [
        (vec![K { failing: true, last_decisive: FAILURE, ..KEY }], OverallState::Failure),
        (vec![K { pending: true, ..KEY }], OverallState::Pending),
        (vec![K { last_decisive: SUCCESS, ..KEY }], OverallState::Success),
        (vec![], OverallState::NoData),
    ];

    for (keys, expected) in scenarios {
        let keys: Vec<_> = keys.into_iter().map(key).collect();
        let with_issues = aggregate(&keys, &HashSet::new(), issues);
        let without_issues = aggregate(&keys, &HashSet::new(), ConnectionIssue::NONE);

        assert_eq!(expected, with_issues.state);
        assert_eq!(without_issues.state, with_issues.state);
        assert_eq!(issues, with_issues.issues);
    }
}

#[test]
fn tooltip文字格式() {
    let local = DateTimeOffset::new((2026, 10, 24), (10, 7, 30), TAIPEI);

    let text = tray_tooltip(&summary(OverallState::Pending, 2, 0, 0), Some(local), None);

    assert_eq!("IsItGreenYet\n2 進行中 · 0 失敗 · 更新於 10:07", text);
}

// ── 補充：邊界與例外 ──

#[test]
fn 只有進行中算黃燈() {
    let actual = aggregate_all(
        [K { workflow_id: 1, pending: true, ..KEY }, K { workflow_id: 2, last_decisive: SUCCESS, ..KEY }],
        &[],
    );

    assert_eq!(summary(OverallState::Pending, 1, 0, 0), actual);
}

#[test]
fn 失敗與進行中同時成立時兩者都計() {
    // 例如 #10 失敗、#11 正在跑：同一個鍵既 pending 又 failing。
    let actual = aggregate_all([K { pending: true, failing: true, last_decisive: FAILURE, ..KEY }], &[]);

    assert_eq!(summary(OverallState::Failure, 1, 1, 0), actual);
}

#[test]
fn 超過90天的舊失敗不亮紅也不亮綠() {
    let actual = aggregate_all([K { last_decisive: FAILURE, ..KEY }], &[]);

    assert_eq!(summary(OverallState::NoData, 0, 0, 0), actual);
}

#[test]
fn 無法更新的repo只剩進行中時不算黃燈() {
    let actual = aggregate_all(
        [
            K { workflow_id: 1, pending: true, last_decisive: SUCCESS, ..KEY },
            K { workflow_id: 2, repo_id: REPO_B, ..KEY },
        ],
        &[REPO_A],
    );

    assert_eq!(summary(OverallState::Success, 0, 0, 1), actual);
}

#[test]
fn 無法更新的repo數以集合大小計() {
    // 沒有鍵的 repo（例如整個 repo 都抓不到資料）也算進「N 個 repo 無法更新」。
    let actual = aggregate_all([], &[REPO_A, REPO_B]);

    assert_eq!(summary(OverallState::NoData, 0, 0, 2), actual);
}

#[test]
fn 重複的鍵只算一次() {
    const REPEATED: K = K { pending: true, failing: true, last_decisive: FAILURE, ..KEY };

    let actual = aggregate_all([REPEATED, REPEATED], &[]);

    assert_eq!(summary(OverallState::Failure, 1, 1, 0), actual);
}

#[test]
fn tooltip沒有更新時間時寫尚未更新() {
    let text = tray_tooltip(&summary(OverallState::NoData, 0, 0, 0), None, None);

    assert_eq!("IsItGreenYet\n0 進行中 · 0 失敗 · 尚未更新", text);
}

#[test]
fn tooltip有原因時再加一行() {
    let local = DateTimeOffset::new((2026, 10, 24), (23, 59, 0), TAIPEI);

    let text = tray_tooltip(&summary(OverallState::Failure, 1, 3, 2), Some(local), Some("離線"));

    assert_eq!("IsItGreenYet\n1 進行中 · 3 失敗 · 更新於 23:59\n離線", text);
}

#[test]
fn tooltip原因空白時不加行() {
    for issue_line in ["", "   "] {
        let text = tray_tooltip(&summary(OverallState::Success, 0, 0, 0), None, Some(issue_line));

        assert_eq!("IsItGreenYet\n0 進行中 · 0 失敗 · 尚未更新", text);
    }
}

/// Rust 沒有「目前文化」，只剩不轉時區的那一半。
#[test]
fn tooltip的時間不轉時區也不受文化設定影響() {
    // 呼叫端已轉成本地時間（-05:00）；這裡照原樣顯示，不再轉換。
    let local = DateTimeOffset::new((2026, 10, 23), (21, 7, 0), -hours(5));

    let text = tray_tooltip(&summary(OverallState::Pending, 2, 0, 0), Some(local), None);

    assert_eq!("IsItGreenYet\n2 進行中 · 0 失敗 · 更新於 21:07", text);
}
