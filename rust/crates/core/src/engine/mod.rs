//! 監看引擎（Engine/*.cs）。App 只透過 `MonitorEngine` 的公開成員與 [`contracts`] 裡的型別互動。

pub mod action_rules;
pub mod contracts;
pub mod engine_text;
pub mod monitor_engine;
pub mod poll_scheduler;
mod state;
pub mod token_identity;
pub mod write_contracts;

pub use contracts::*;
pub use monitor_engine::MonitorEngine;
pub use poll_scheduler::{PollScheduler, PollTarget, TargetKind};
pub use write_contracts::*;
