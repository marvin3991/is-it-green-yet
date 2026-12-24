//! LogicSamples.cs 的假資料，以及把 JSON 讀回來的小工具。

use iigy_core::models::{RepoCategory, RepoInfo, RunInfo};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use serde_json::{Value, json};

use crate::tracking::samples::{some, template_run};

pub use crate::tracking::samples::now;

pub fn int(value: &Value) -> i64 {
    value.as_i64().unwrap_or_else(|| panic!("integer: {value}"))
}

pub fn small(value: &Value) -> i32 {
    int(value).try_into().expect("i32")
}

pub fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("text: {value}"))
}

pub fn flag(value: &Value) -> bool {
    value.as_bool().unwrap_or_else(|| panic!("bool: {value}"))
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().unwrap_or_else(|| panic!("array: {value}"))
}

pub fn maybe_text(value: &Value) -> Option<&str> {
    (!value.is_null()).then(|| text(value))
}

pub fn maybe_owned(value: &Value) -> Option<String> {
    maybe_text(value).map(str::to_owned)
}

pub fn maybe_int(value: &Value) -> Option<i64> {
    (!value.is_null()).then(|| int(value))
}

pub fn maybe_list(value: &Value) -> Option<&[Value]> {
    (!value.is_null()).then(|| list(value))
}

pub fn at(value: &Value) -> DateTimeOffset {
    DateTimeOffset::from_utc_ticks(int(value))
}

pub fn maybe_at(value: &Value) -> Option<DateTimeOffset> {
    (!value.is_null()).then(|| at(value))
}

/// 相對於 [`now`] 的 tick。
pub fn from_now(value: &Value) -> DateTimeOffset {
    now() + span(value)
}

pub fn since_now(at: DateTimeOffset) -> i64 {
    (at - now()).ticks()
}

pub fn span(value: &Value) -> TimeSpan {
    TimeSpan::from_ticks(int(value))
}

pub fn ticks(value: Option<TimeSpan>) -> Value {
    json!(value.map(TimeSpan::ticks))
}

/// C# 的 `LogicSamples.Bits`：浮點數以位元比較。
pub fn bits(value: f64) -> String {
    if value.is_nan() { "nan".to_owned() } else { format!("{:016x}", value.to_bits()) }
}

pub fn from_bits(value: &Value) -> f64 {
    match text(value) {
        "nan" => f64::NAN,
        bits => f64::from_bits(u64::from_str_radix(bits, 16).expect("hex")),
    }
}

/// C# 丟例外的地方，Rust 是 panic。
pub fn or_throws(work: impl FnOnce() -> Value + std::panic::UnwindSafe) -> Value {
    std::panic::catch_unwind(work).unwrap_or_else(|_| json!("throws"))
}

/// 同一個輸入的結果不同時，記下輸入、預期與實際。
pub fn compare(differences: &mut Vec<String>, input: &Value, what: &str, expected: &Value, actual: &Value) {
    if expected != actual {
        differences.push(format!("{what}: C# {expected}\n  Rust {actual}\n  輸入 {input}"));
    }
}

pub fn repo() -> RepoInfo {
    RepoInfo {
        id: 100,
        full_name: "octo-org/sample-app".into(),
        name: "sample-app".into(),
        owner_id: 10,
        owner_login: "octo-org".into(),
        owner_type: "Organization".into(),
        is_private: false,
        is_fork: false,
        is_archived: false,
        is_disabled: false,
        default_branch: "main".into(),
        html_url: "https://github.com/octo-org/sample-app".into(),
        pushed_at: None,
        category: RepoCategory::Own,
    }
}

pub fn run() -> RunInfo {
    RunInfo {
        id: 1,
        repo_id: 100,
        workflow_id: 1,
        run_number: 1,
        status: some("completed"),
        conclusion: some("success"),
        head_sha: "dcf27ad4e5f60718293a4b5c6d7e8f9012345678".into(),
        head_repo_id: 100,
        head_repo_full_name: None,
        head_repo_html_url: None,
        run_started_at: None,
        created_at: now(),
        updated_at: now(),
        html_url: "https://github.com/octo-org/sample-app/actions/runs/1".into(),
        ..template_run()
    }
}
