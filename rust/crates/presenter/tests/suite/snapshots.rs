//! 手工組的快照：系統匣與提示的測試不需要引擎。

use std::sync::Arc;

use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::engine::{LoadingProgress, MonitorSnapshot};
use iigy_core::models::{ConnectionIssue, OverallState, RefreshMode};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::StatusSummary;

/// 台北是 2026-10-24 10:07。
pub fn updated_at() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 7, 0), TimeSpan::ZERO)
}

pub fn summary(pending: usize, failing: usize, issues: ConnectionIssue) -> StatusSummary {
    StatusSummary {
        state: OverallState::NoData,
        pending_count: pending,
        failing_count: failing,
        stale_repo_count: 0,
        issues,
    }
}

pub fn snapshot(summary: StatusSummary, issue_line: Option<&str>) -> MonitorSnapshot {
    MonitorSnapshot {
        rows: Arc::default(),
        summary,
        last_updated_utc: Some(updated_at()),
        rate_limit: None,
        repos: Arc::default(),
        banner: None,
        loading: LoadingProgress::default(),
        auth: AuthStatus::Ok,
        token_source: TokenSource::GhStored,
        tray_issue_line: issue_line.map(str::to_owned),
        offline: false,
        refresh_mode: RefreshMode::Auto,
        watched_run_ids: Arc::default(),
        eta: Arc::default(),
        completed_durations: Arc::default(),
        pull_request_numbers: Arc::default(),
        repo_list_fetched: true,
        actions: Arc::default(),
        cancelling: Arc::default(),
        writes_enabled: false,
        sequence: 1,
    }
}
