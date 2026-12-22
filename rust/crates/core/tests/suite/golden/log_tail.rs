use iigy_core::github::log_tail::LogTail;
use serde_json::{Value, json};

use super::{assert_same, decode_base64, lines};

const NAME: &str = "log_tail";

/// 超長的行只比長度與前後幾個字元。
const SAMPLE: usize = 4;

#[test]
fn 和dotnet版的結果相同() {
    let mut differences = Vec::new();
    for case in lines(NAME) {
        let chunk = case["chunk"].as_u64().unwrap() as usize;
        let actual = match case["bytes"].as_str() {
            Some(bytes) => {
                let max_lines = case["maxLines"].as_i64().unwrap() as i32;
                json!(read(&decode_base64(bytes), max_lines, chunk))
            }
            None => long_lines(&case, chunk),
        };
        if actual != case["lines"] {
            differences.push(format!("{case}\n   Rust {actual}"));
        }
    }
    assert_same(NAME, &differences);
}

fn read(bytes: &[u8], max_lines: i32, chunk: usize) -> Vec<String> {
    let mut tail = LogTail::new(max_lines).unwrap();
    bytes.chunks(chunk).for_each(|chunk| tail.feed(chunk));
    tail.finish()
}

fn long_lines(case: &Value, chunk: usize) -> Value {
    const MAX_LINES: i32 = 5;
    let repeated = case["repeated"].as_str().unwrap().repeat(case["count"].as_u64().unwrap() as usize);
    let text = format!("head{repeated}{}", case["ending"].as_str().unwrap());
    read(text.as_bytes(), MAX_LINES, chunk)
        .iter()
        .map(|line| {
            let units: Vec<u16> = line.encode_utf16().collect();
            let start = &units[..SAMPLE.min(units.len())];
            let end = &units[units.len() - SAMPLE.min(units.len())..];
            json!({
                "length": units.len(),
                "start": String::from_utf16_lossy(start),
                "end": String::from_utf16_lossy(end),
            })
        })
        .collect()
}
