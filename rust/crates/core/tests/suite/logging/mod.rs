//! Logging/*Tests.cs。
#![allow(non_snake_case)]

use std::sync::Arc;

use iigy_core::logging::{ApiLog, ErrorLog, SecretRedactor};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_test_support::{ManualClock, TAIPEI, TempWorkspace};

mod api_log;
mod error_log;
mod secret_redactor;

const NEW_LINE: &str = "\r\n";

const BYTE_ORDER_MARK: &str = "\u{FEFF}";

/// 2026-10-24T02:07:33.123Z。
fn now() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 7, 33), TimeSpan::ZERO) + TimeSpan::from_millis(123)
}

fn api_log(workspace: &TempWorkspace) -> ApiLog {
    let clock = ManualClock::with_offset(now(), TAIPEI);
    ApiLog::new(workspace.paths().logs_directory(), Arc::new(SecretRedactor::new()), clock)
}

fn error_log(workspace: &TempWorkspace, clock: Arc<ManualClock>) -> ErrorLog {
    ErrorLog::new(workspace.root(), Arc::new(SecretRedactor::new()), clock)
}

/// 讀 log；開頭一定有 BOM（同 C# 版），回傳的內容不含它。
fn read_log(path: impl AsRef<std::path::Path>) -> String {
    let text = std::fs::read_to_string(path).expect("log file");
    text.strip_prefix(BYTE_ORDER_MARK).expect("BOM").to_owned()
}
