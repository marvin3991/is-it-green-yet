//! 和 C# 版逐行比對。資料由 `rust/tools/golden` 產生（`rust/ARCHITECTURE.md`「和 C# 版比對」）。

mod auth_manager;
mod describe_redirect;
mod error_classifier;
mod github_api;
mod link_header;
mod log_files;
mod log_tail;
mod repo_path;
mod secret_redactor;
mod token_providers;
mod token_text;

use std::path::Path;

use serde_json::Value;

/// 一個比對檔的每一行。
fn lines(name: &str) -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let lines: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).expect(line)).collect();
    assert!(!lines.is_empty(), "{name} is empty");
    lines
}

/// 所有不同的地方一次列出來，方便看出是哪一類的差異。
fn assert_same(name: &str, differences: &[String]) {
    const SHOWN: usize = 200;
    assert!(
        differences.is_empty(),
        "{name}: {} 筆不同\n{}",
        differences.len(),
        differences[..differences.len().min(SHOWN)].join("\n")
    );
}

fn decode_base64(text: &str) -> Vec<u8> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::new();
    let mut bits = 0u32;
    let mut count = 0;
    for byte in text.bytes().filter(|byte| *byte != b'=') {
        bits = bits << 6 | ALPHABET.iter().position(|known| *known == byte).unwrap() as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    bytes
}
