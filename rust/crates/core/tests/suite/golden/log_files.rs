use std::sync::Arc;

use iigy_core::http::Method;
use iigy_core::logging::{ApiLog, ApiLogEntry, ErrorLog, SecretRedactor};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::uri::Uri;
use iigy_test_support::{ManualClock, TempWorkspace};
use serde_json::Value;

use super::{assert_same, lines};

const NAME: &str = "log_files";

#[test]
fn 和dotnet版的結果相同() {
    let mut differences = Vec::new();
    for case in lines(NAME) {
        let actual = written(&case);
        let expected = case["file"].as_str().unwrap();
        if actual != expected {
            differences.push(format!("{case}\n   C#   {expected:?}\n   Rust {actual:?}"));
        }
    }
    assert_same(NAME, &differences);
}

fn written(case: &Value) -> String {
    let workspace = TempWorkspace::new();
    let text = |name: &str| case[name].as_str().map(str::to_owned);
    let number = |name: &str| case[name].as_i64().map(|value| i32::try_from(value).unwrap());
    let now = DateTimeOffset::parse(&text("time").unwrap()).unwrap();
    let clock = ManualClock::with_offset(now, TimeSpan::from_mins(case["offset"].as_i64().unwrap()));
    let redactor = Arc::new(SecretRedactor::new());
    let file = match case["kind"].as_str().unwrap() {
        "entry" => {
            ApiLog::new(workspace.root(), redactor, clock).write(&ApiLogEntry {
                method: Method::Get,
                url: Uri::parse("https://api.github.com/user").unwrap(),
                status_code: number("status").unwrap(),
                resource: text("resource"),
                remaining: number("remaining"),
                limit: number("limit"),
                elapsed: TimeSpan::from_ticks(case["elapsedTicks"].as_i64().unwrap()),
                redirect_to: None,
                retry_after_seconds: number("retryAfter"),
            });
            "api.log"
        }
        "note" => {
            ApiLog::new(workspace.root(), redactor, clock).note(&text("text").unwrap());
            "api.log"
        }
        _ => {
            let log = ErrorLog::new(workspace.root(), redactor, clock);
            log.write_message(&text("context").unwrap(), &text("text").unwrap());
            "error.log"
        }
    };
    std::fs::read_to_string(workspace.file(file)).unwrap()
}
