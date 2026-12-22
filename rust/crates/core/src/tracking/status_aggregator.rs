//! Tracking/StatusAggregator.cs (spec §7.3, §7.4).

use std::collections::{HashMap, HashSet};

use super::tracking_key::{KeyEvaluation, TrackingKey};
use crate::is_blank;
use crate::localization::{self, AppLanguage};
use crate::models::{ConnectionIssue, OverallState, RunCategory};
use crate::time::DateTimeOffset;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusSummary {
    pub state: OverallState,
    pub pending_count: usize,
    pub failing_count: usize,
    pub stale_repo_count: usize,
    pub issues: ConnectionIssue,
}

const TOOLTIP_TITLE: &str = "IsItGreenYet";

#[derive(Default)]
struct KeyFlags {
    failing: bool,
    pending: bool,
}

/// Keys of stale repos no longer count as pending, but still count as failing.
pub fn aggregate(keys: &[KeyEvaluation], stale_repo_ids: &HashSet<i64>, issues: ConnectionIssue) -> StatusSummary {
    // Counts are per tracking key; a repeated key counts once.
    let mut by_key: HashMap<&TrackingKey, KeyFlags> = HashMap::new();
    let mut any_success = false;
    for key in keys {
        let flags = by_key.entry(&key.key).or_default();
        flags.failing |= key.failing;
        flags.pending |= key.pending;
        any_success |= key.last_decisive == Some(RunCategory::Success);
    }

    let failing_count = by_key.values().filter(|flags| flags.failing).count();
    let pending_count =
        by_key.iter().filter(|(key, flags)| flags.pending && !stale_repo_ids.contains(&key.repo_id)).count();

    let state = if failing_count > 0 {
        OverallState::Failure
    } else if pending_count > 0 {
        OverallState::Pending
    } else if any_success {
        OverallState::Success
    } else {
        OverallState::NoData
    };

    StatusSummary { state, pending_count, failing_count, stale_repo_count: stale_repo_ids.len(), issues }
}

pub fn tray_tooltip(
    summary: &StatusSummary,
    last_updated_local: Option<DateTimeOffset>,
    issue_line: Option<&str>,
) -> String {
    tray_tooltip_in(summary, last_updated_local, issue_line, localization::current())
}

/// `last_updated_local` is already in local time and is shown as it is.
pub fn tray_tooltip_in(
    summary: &StatusSummary,
    last_updated_local: Option<DateTimeOffset>,
    issue_line: Option<&str>,
    language: AppLanguage,
) -> String {
    let table = localization::of(language);
    let updated = match last_updated_local {
        Some(local) => localization::format(table.tray_updated_at, &[&local.hour_minute()]),
        None => table.common_never_updated.to_owned(),
    };
    let counts = localization::format(
        table.tray_counts,
        &[&summary.pending_count.to_string(), &summary.failing_count.to_string(), &updated],
    );

    match issue_line.filter(|line| !is_blank(line)) {
        Some(line) => format!("{TOOLTIP_TITLE}\n{counts}\n{line}"),
        None => format!("{TOOLTIP_TITLE}\n{counts}"),
    }
}
