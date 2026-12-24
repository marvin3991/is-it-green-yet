use iigy_core::json::JsonWriter;
use serde_json::Value;

use super::{assert_same, lines};

#[test]
fn 每個字元的跳脫和csharp版相同() {
    let mut differences = Vec::new();
    let mut compare = |text: &str, relaxed: &str, ascii: &str| {
        let text = text.to_owned();
        for (actual, expected) in [(JsonWriter::settings(&text), relaxed), (JsonWriter::status(&text), ascii)] {
            if actual != expected {
                differences.push(format!("{:04X?}: {actual} != {expected}", text.encode_utf16().collect::<Vec<_>>()));
            }
        }
    };

    for line in lines("json_escape") {
        let text = |key: &str| line[key].as_str().expect(key);
        if let Some(code) = line["code"].as_u64() {
            compare(&char::from(code as u8).to_string(), text("relaxed"), text("ascii"));
        } else if line["text"].is_string() {
            compare(text("text"), text("relaxed"), text("ascii"));
        } else {
            let bound = |key: &str| u32::try_from(line[key].as_u64().expect(key)).expect(key);
            // 代理字元（skip）不能單獨放進字串。
            for c in (bound("from")..=bound("to")).filter_map(char::from_u32) {
                compare(&c.to_string(), &one(c, &line["relaxed"]), &one(c, &line["ascii"]));
            }
        }
    }

    assert_same("json_escape", &differences);
}

fn one(c: char, kind: &Value) -> String {
    match kind.as_str() {
        Some("raw") => format!("\"{c}\""),
        Some("escaped") => format!("\"\\u{:04X}\"", u32::from(c)),
        _ => panic!("{kind}"),
    }
}
