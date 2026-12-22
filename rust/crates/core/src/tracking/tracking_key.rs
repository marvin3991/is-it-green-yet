//! Tracking/TrackingKey.cs.

use std::collections::HashMap;
use std::sync::Arc;

use crate::models::{PullRequestInfo, RepoInfo, RunAttemptRecord, RunCategory, RunInfo, WorkflowInfo};
use crate::time::DateTimeOffset;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeyKind {
    DefaultBranch,
    PullRequestBranch,
}

/// Runs of the same workflow, source repo and branch share one key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TrackingKey {
    pub repo_id: i64,
    pub workflow_id: i64,
    pub head_repo_id: i64,
    pub head_branch: String,
}

/// `last_decisive` is only ever Success, Failure or None.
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

/// `open_pull_requests` is None when PR tracking is off (no permission).
#[derive(Clone, Debug)]
pub struct RepoTrackingInput {
    pub repo: RepoInfo,
    pub workflows: Vec<WorkflowInfo>,
    pub runs: Vec<Arc<RunInfo>>,
    pub attempts_by_run: HashMap<i64, Vec<RunAttemptRecord>>,
    pub open_pull_requests: Option<Vec<PullRequestInfo>>,
}
