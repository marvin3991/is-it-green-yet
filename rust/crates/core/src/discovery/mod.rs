//! 哪些 repo 要監看（Discovery/RepoDiscovery.cs；spec §5）。這裡是共用的型別，規則在 [`repo_discovery`]。

pub mod repo_discovery;

pub use repo_discovery::{
    ListingRoundResult, classify, evaluate_listing, merge, needs_collaborator_list, skip_reason_text,
    skip_reason_text_in,
};

/// spec §5.2 的略過原因，順序即判斷順序。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SkipReason {
    #[default]
    None,
    Muted,
    Archived,
    Disabled,
    Fork,
    Collaborator,
    Stale,
    NoWorkflows,
    AllWorkflowsDisabled,
}

impl SkipReason {
    pub const ALL: [Self; 9] = [
        Self::None,
        Self::Muted,
        Self::Archived,
        Self::Disabled,
        Self::Fork,
        Self::Collaborator,
        Self::Stale,
        Self::NoWorkflows,
        Self::AllWorkflowsDisabled,
    ];

    /// 存進 cache.db 的名稱（C# 列舉的名稱）。
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Muted => "Muted",
            Self::Archived => "Archived",
            Self::Disabled => "Disabled",
            Self::Fork => "Fork",
            Self::Collaborator => "Collaborator",
            Self::Stale => "Stale",
            Self::NoWorkflows => "NoWorkflows",
            Self::AllWorkflowsDisabled => "AllWorkflowsDisabled",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiscoveryOptions {
    pub include_forks: bool,
    pub include_collaborators: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkflowCounts {
    pub total: i32,
    pub active: i32,
}

/// `can_force_include`：強制納入對這個 repo 有作用：命中第 4～6 條而略過，或靠強制納入才監看中（管理頁要能取消）。
/// 其他情況（靜音、封存、停用、沒有 workflow、workflow 都已停用、本來就監看中）為 `false`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RepoClassification {
    pub repo_id: i64,
    pub monitored: bool,
    pub reason: SkipReason,
    pub can_force_include: bool,
}
