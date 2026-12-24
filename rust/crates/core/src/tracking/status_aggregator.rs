//! 系統匣與摘要列使用的彙總（Tracking/StatusAggregator.cs；spec §7.3、§7.4）。

use std::collections::{HashMap, HashSet};

use super::tracking_key::{KeyEvaluation, TrackingKey};
use crate::is_blank;
use crate::localization::{self, AppLanguage};
use crate::models::{ConnectionIssue, OverallState, RunCategory};
use crate::time::DateTimeOffset;

/// 系統匣與摘要列使用的彙總結果（spec §7.3、§7.4）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusSummary {
    pub state: OverallState,
    pub pending_count: usize,
    pub failing_count: usize,
    pub stale_repo_count: usize,
    pub issues: ConnectionIssue,
}

/// 系統匣 tooltip 的第一行（spec §7.4）。
const TOOLTIP_TITLE: &str = "IsItGreenYet";

#[derive(Default)]
struct KeyFlags {
    failing: bool,
    pending: bool,
}

/// `stale_repo_ids`：超過 `STALE_DATA_THRESHOLD` 沒有成功更新的 repo：它的鍵不計入進行中，失敗仍計入。
pub fn aggregate(keys: &[KeyEvaluation], stale_repo_ids: &HashSet<i64>, issues: ConnectionIssue) -> StatusSummary {
    // 計數以追蹤鍵為單位（Q12）；同一個鍵重複出現時只算一次。
    let mut by_key: HashMap<&TrackingKey, KeyFlags> = HashMap::new();
    let mut any_success = false;
    for key in keys {
        let flags = by_key.entry(&key.key).or_default();
        flags.failing |= key.failing;
        flags.pending |= key.pending;
        any_success |= key.last_decisive == Some(RunCategory::Success);
    }

    let failing_count = by_key.values().filter(|flags| flags.failing).count();
    // 無法更新的 repo 已經不知道 run 有沒有結束，不再計入進行中（Q24）。
    let pending_count =
        by_key.iter().filter(|(key, flags)| flags.pending && !stale_repo_ids.contains(&key.repo_id)).count();

    // 優先序：失敗 > 進行中或排隊 > 至少一個成功（Q4）> 無資料。連線問題只疊角標，不改顏色。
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

/// 用共用的目前語言（[`localization::current`]）。
pub fn tray_tooltip(
    summary: &StatusSummary,
    last_updated_local: Option<DateTimeOffset>,
    issue_line: Option<&str>,
) -> String {
    tray_tooltip_in(summary, last_updated_local, issue_line, localization::current())
}

/// 系統匣 tooltip：第一行 `IsItGreenYet`，第二行 `2 進行中 · 0 失敗 · 更新於 10:07`
/// （英文是 `2 in progress · 0 failed · Updated 10:07`），有 `issue_line` 時再加一行。
///
/// - `last_updated_local`：呼叫端已轉成本地時區的最後更新時間；這裡照原樣顯示，不再轉換。`None` 時寫「尚未更新」。
/// - `issue_line`：原因行（例如「離線」「2 個 repo 無法更新」）；`None` 或空白時不加。長度截短交給 App。
pub fn tray_tooltip_in(
    summary: &StatusSummary,
    last_updated_local: Option<DateTimeOffset>,
    issue_line: Option<&str>,
    language: AppLanguage,
) -> String {
    let table = localization::of(language);
    let updated = match last_updated_local {
        // 更新時間只顯示到分（spec §7.4 範例 `更新於 10:07`）。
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
