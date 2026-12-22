//! 檢查新版本（Updates/*.cs）。C# 的靜態類別 `UpdateCheckRules` 是 [`update_check_rules`]。

mod sem_version;
pub mod update_check_rules;

pub use sem_version::SemVersion;
pub use update_check_rules::{UpdateDecision, UpdateDecisionKind, UpdateDue};
