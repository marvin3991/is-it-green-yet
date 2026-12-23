//! 和 C# 版逐行比對（資料由 `rust/tools/golden` 產生）。

mod action_rules;
mod engine_text;
mod poll_scheduler;
mod snapshot;
mod status_payload;

use serde_json::Value;

/// `tests/golden/<name>.jsonl` 的每一行。
fn lines(name: &str) -> Vec<Value> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let lines: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).expect("golden line")).collect();
    assert!(!lines.is_empty(), "{name} is empty");
    lines
}

/// 列出所有不同的地方再失敗，不在第一筆就停。
fn assert_no_differences(differences: &[String]) {
    assert!(differences.is_empty(), "{} differences:\n{}", differences.len(), differences.join("\n"));
}
