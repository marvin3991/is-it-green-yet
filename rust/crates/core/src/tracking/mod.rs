//! 追蹤的 run 與整體狀態（Tracking/*.cs；spec §7、§8）。C# 的靜態類別在這裡是同名模組，函式也直接從這裡取用。

pub mod duration_estimator;
pub mod run_state_mapper;
pub mod status_aggregator;
pub mod tracked_run_selector;
mod tracking_key;

pub use duration_estimator::{EtaInfo, completed_duration, estimate, median, queued_duration};
pub use run_state_mapper::{
    category_of, classify, in_language, label, map, map_attempt, map_attempt_in, map_in, map_run, map_run_in,
};
pub use status_aggregator::{StatusSummary, aggregate, tray_tooltip, tray_tooltip_in};
pub use tracked_run_selector::{
    default_branch_seed_candidates, evaluate, is_pull_request_event, pull_request_seed_candidates, unknown_workflow_ids,
};
pub use tracking_key::{KeyEvaluation, KeyKind, RepoTrackingInput, TrackingKey};
