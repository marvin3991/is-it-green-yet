//! 輪詢間隔、節流與連線狀況的偵測（Polling/*.cs；spec §6）。C# 的靜態類別在這裡是同名模組，函式也直接從這裡取用。

mod detectors;
pub mod interval_policy;
mod request_throttle;

pub use detectors::{ForbiddenBurstDetector, OfflineDetector, SecondaryBackoff, ServerErrorDetector};
pub use interval_policy::{
    error_backoff, fixed_mode_interval, last_activity, periodic, repo_runs_interval, stretch_factor,
};
pub use request_throttle::{RequestPriority, RequestThrottle};
