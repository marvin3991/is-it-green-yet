use iigy_core::github::error_classifier::{ErrorClassification, classify, classify_write};
use serde_json::{Value, json};

use super::{assert_same, lines};

const NAME: &str = "error_classifier";

#[test]
fn 和dotnet版的結果相同() {
    let mut differences = Vec::new();
    for case in lines(NAME) {
        let header = |name: &str| {
            let key = match name.to_ascii_lowercase().as_str() {
                "retry-after" => "retryAfter",
                "x-ratelimit-remaining" => "remaining",
                "x-ratelimit-reset" => "reset",
                "date" => "date",
                _ => return None,
            };
            case[key].as_str()
        };
        let status = case["status"].as_i64().unwrap() as i32;
        let message = case["message"].as_str();
        let read = describe(classify(status, header, message));
        let write = describe(classify_write(status, header, message));
        if read != case["read"] || write != case["write"] {
            differences.push(format!("{case}\n   Rust read  {read}\n   Rust write {write}"));
        }
    }
    assert_same(NAME, &differences);
}

fn describe(result: ErrorClassification) -> Value {
    json!({
        "outcome": format!("{:?}", result.outcome),
        "limitKind": result.limit_kind.map(|kind| format!("{kind:?}")),
        "wait": result.wait.map(|wait| wait.ticks()),
        "HasRetryAfter": result.has_retry_after,
        "InsufficientPermission": result.insufficient_permission,
        "writeRejected": result.write_rejected.map(|reason| format!("{reason:?}")),
    })
}
