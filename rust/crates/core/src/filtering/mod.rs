//! 主清單的篩選（Filtering/RunFilter.cs；spec §10.4）。這裡是共用的型別，篩選在 [`run_filter`]。

pub mod ordinal_ignore_case;
pub mod run_filter;

use std::collections::HashSet;
use std::sync::Arc;

use crate::models::{DisplayState, RepoInfo, RunInfo, RunState};

pub use run_filter::apply;

/// 主清單的一列。`is_tracked_failure`：屬於某追蹤鍵最後結論那一組、而且是失敗。
/// run 與 repo 用 `Arc` 共用：快照每秒可能發布一次，不逐份複製。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRow {
    pub run: Arc<RunInfo>,
    pub repo: Arc<RepoInfo>,
    pub state: RunState,
    pub workflow_name: String,
    pub is_tracked_failure: bool,
}

/// 篩選條件（spec §10.4）：同一欄位 OR、不同欄位 AND；空集合代表不篩這一欄。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunFilterCriteria {
    pub repos: HashSet<String>,
    pub workflows: HashSet<String>,
    pub events: HashSet<String>,
    pub statuses: HashSet<DisplayState>,
    pub branches: HashSet<String>,
    pub actors: HashSet<String>,
    pub search_text: Option<String>,
    pub attention_only: bool,
}

impl RunFilterCriteria {
    /// 沒有任何條件。
    pub fn empty() -> Self {
        Self::default()
    }
}
