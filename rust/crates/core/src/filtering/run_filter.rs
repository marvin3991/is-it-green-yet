//! 篩選與搜尋（Filtering/RunFilter.cs；spec §10.4）。

use std::collections::HashSet;
use std::hash::Hash;

use super::ordinal_ignore_case::to_upper;
use super::{RunFilterCriteria, RunRow};
use crate::models::RunCategory;

/// 搜尋比對 repo full_name、display_title、workflow 名稱、head_branch，不分大小寫。
/// 只挑出符合的列、保留原順序，不改動傳入的清單（摘要列的計數用原清單，spec §7.4）。
pub fn apply<'a>(rows: &'a [RunRow], criteria: &RunFilterCriteria) -> Vec<&'a RunRow> {
    // 只有空白的搜尋文字視為沒有搜尋；頭尾空白不參與比對。先轉成大寫，不必每一列再轉一次。
    let search = criteria.search_text.as_deref().map(str::trim).filter(|text| !text.is_empty()).map(to_upper);
    rows.iter().filter(|row| matches(row, criteria, search.as_deref())).collect()
}

/// 同一欄位內是 OR（集合內任一值），不同欄位之間是 AND（spec §10.4）。
fn matches(row: &RunRow, criteria: &RunFilterCriteria, search: Option<&str>) -> bool {
    in_set(&criteria.repos, Some(&row.repo.full_name))
        // workflow 以名稱比對，不同 repo 的同名 workflow 會一起選到。
        && in_set(&criteria.workflows, Some(&row.workflow_name))
        && in_set(&criteria.events, Some(&row.run.event))
        && in_set(&criteria.statuses, Some(&row.state.display))
        && in_set(&criteria.branches, row.run.head_branch.as_ref())
        && in_set(&criteria.actors, row.run.actor_login.as_ref())
        && (!criteria.attention_only || needs_attention(row))
        && search.is_none_or(|search| matches_search(row, search))
}

/// 追蹤中的失敗，加上所有未完成與等待核准的 run（Q13）。
fn needs_attention(row: &RunRow) -> bool {
    row.is_tracked_failure || matches!(row.state.category, RunCategory::Pending | RunCategory::Waiting)
}

/// `search` 已經是大寫。
fn matches_search(row: &RunRow, search: &str) -> bool {
    [Some(&row.repo.full_name), Some(&row.run.display_title), Some(&row.workflow_name), row.run.head_branch.as_ref()]
        .into_iter()
        .flatten()
        .any(|text| to_upper(text).contains(search))
}

/// 空集合代表不篩這一欄；值缺席（例如 head_branch 是 `None`）時不符合有條件的欄位。
fn in_set<T: Eq + Hash>(set: &HashSet<T>, value: Option<&T>) -> bool {
    set.is_empty() || value.is_some_and(|value| set.contains(value))
}
