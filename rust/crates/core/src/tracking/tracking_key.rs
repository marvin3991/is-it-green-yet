//! 追蹤鍵與判定的輸入、結果（Tracking/TrackingKey.cs）。

use std::collections::HashMap;
use std::sync::Arc;

use crate::models::{PullRequestInfo, RepoInfo, RunAttemptRecord, RunCategory, RunInfo, WorkflowInfo};
use crate::time::DateTimeOffset;

/// 追蹤鍵的來源（spec §7.2 規則 1、2）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeyKind {
    DefaultBranch,
    PullRequestBranch,
}

/// 同一個 workflow、同一個來源 repo、同一個分支上的 run 共用一個鍵。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TrackingKey {
    pub repo_id: i64,
    pub workflow_id: i64,
    pub head_repo_id: i64,
    pub head_branch: String,
}

/// 一個追蹤鍵的判定結果。
/// `pending` 是 spec 的 keyPending；`last_decisive` 只會是 `Success`、`Failure` 或 `None`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyEvaluation {
    pub key: TrackingKey,
    pub kind: KeyKind,
    pub latest: Arc<RunInfo>,
    pub pending: bool,
    pub last_decisive: Option<RunCategory>,
    pub last_decisive_group_run_ids: Vec<i64>,
    pub last_decisive_at: Option<DateTimeOffset>,
    pub failing: bool,
}

/// 判定一個 repo 的追蹤鍵所需的全部資料。
/// `open_pull_requests` 是 `None` 代表 PR 追蹤停用（例如沒有 Pull requests 權限），只產生預設分支鍵。
#[derive(Clone, Debug)]
pub struct RepoTrackingInput {
    pub repo: RepoInfo,
    pub workflows: Vec<WorkflowInfo>,
    pub runs: Vec<Arc<RunInfo>>,
    pub attempts_by_run: HashMap<i64, Vec<RunAttemptRecord>>,
    pub open_pull_requests: Option<Vec<PullRequestInfo>>,
}
