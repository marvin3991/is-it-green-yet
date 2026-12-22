//! 和 C# 版逐行比對。資料由 `rust/tools/golden` 產生（`rust/ARCHITECTURE.md`「和 C# 版比對」）。
#![allow(non_snake_case)]

mod data_backups;
mod data_odd_rows;
mod data_operations;
mod data_schema;
mod data_show;
mod data_status_reader;
mod data_times;
mod describe_redirect;
mod error_classifier;
mod github_api;
mod json_escape;
mod json_number;
mod link_header;
mod log_files;
mod log_tail;
mod repo_path;
mod secret_redactor;
mod settings_encoding;
mod settings_read;
mod settings_write;
mod status_read;
mod status_write;
mod text_table;
mod ui_text;
mod write_text;

use std::path::{Path, PathBuf};

use serde_json::Value;

fn golden_directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

/// 一個比對檔的每一行。
fn lines(name: &str) -> Vec<Value> {
    let path = golden_directory().join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let lines: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).expect(line)).collect();
    assert!(!lines.is_empty(), "{name} is empty");
    lines
}

/// 所有不同的地方一次列出來，方便看出是哪一類的差異。
fn assert_same(name: &str, differences: &[String]) {
    const SHOWN: usize = 20;
    assert!(
        differences.is_empty(),
        "{name}: {} 筆不同\n{}",
        differences.len(),
        differences[..differences.len().min(SHOWN)].join("\n")
    );
}
