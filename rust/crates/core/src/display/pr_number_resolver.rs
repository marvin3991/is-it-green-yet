//! 決定 run 要顯示哪個 PR 編號（Display/PrNumberResolver.cs；spec §10.6，Q18）。

use std::collections::{BTreeSet, HashSet};

use crate::is_blank;
use crate::models::{PullRequestInfo, RunInfo};

const PULL_REQUEST_EVENT: &str = "pull_request";

/// 依序：同 head_sha 且同來源 repo 的開啟中 PR → run.pull_requests → 本地保存的編號；都沒有回空清單。
///
/// 第 1 步只在 event 是 `pull_request` 時做，`open_pull_requests` 是 `None`（PR 追蹤停用或還沒抓到）時略過。
/// 不合理的編號（≤ 0）與重複的編號會被去掉；從來沒觀察到就回空清單，不推測（§10.6 第 4 點）。
pub fn resolve(run: &RunInfo, open_pull_requests: Option<&[PullRequestInfo]>, stored_numbers: &[i32]) -> Vec<i32> {
    if run.event == PULL_REQUEST_EVENT
        && let Some(open_pull_requests) = open_pull_requests
    {
        let matched = match_open_pull_requests(run, open_pull_requests);
        if !matched.is_empty() {
            return matched;
        }
    }

    // pull_requests 只含 head 相符且仍開啟的 PR，不一定是觸發這次 run 的那個；順序照 API，第一個是主要編號。
    let from_run = valid_distinct(&run.pull_request_numbers);
    if !from_run.is_empty() {
        return from_run;
    }

    // PR 關閉後 API 不再回傳，改用第一次觀察到時存下的 runs.pr_numbers。
    valid_distinct(stored_numbers)
}

/// 同一個 repo、head.sha 相同、而且 head.repo.id 等於 run 的來源 repo id 的開啟中 PR，依編號由小到大。
fn match_open_pull_requests(run: &RunInfo, open_pull_requests: &[PullRequestInfo]) -> Vec<i32> {
    if is_blank(&run.head_sha) {
        return Vec::new();
    }

    let numbers: BTreeSet<i32> = open_pull_requests
        .iter()
        .filter(|pr| {
            pr.repo_id == run.repo_id
                && pr.head_repo_id == Some(run.head_repo_id)
                && pr.head_sha == run.head_sha
                && pr.number > 0
        })
        .map(|pr| pr.number)
        .collect();
    numbers.into_iter().collect()
}

/// 去掉 ≤ 0 與重複的編號，保留第一次出現的順序。
fn valid_distinct(numbers: &[i32]) -> Vec<i32> {
    let mut seen = HashSet::new();
    numbers.iter().copied().filter(|number| *number > 0 && seen.insert(*number)).collect()
}
