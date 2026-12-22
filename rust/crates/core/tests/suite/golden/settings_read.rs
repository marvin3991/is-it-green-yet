use iigy_core::CoreError;
use iigy_core::models::AppSettings;
use iigy_core::settings::{from_json, to_json};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_test_support::ManualClock;
use serde_json::Value;

use super::{assert_same, lines};

#[test]
fn 讀設定檔的內容和csharp版相同() {
    let clock = ManualClock::new(DateTimeOffset::new((2026, 12, 23), (0, 0, 0), TimeSpan::ZERO));
    let differences: Vec<String> = lines("settings_read")
        .iter()
        .filter_map(|line| {
            let text = line["text"].as_str().expect("text");
            let actual = match from_json(text, clock.as_ref()) {
                Ok(settings) => Ok(changed_lines(&settings.unwrap_or_default().normalized())),
                Err(error) => Err(error.type_name()),
            };
            (actual != expected(line)).then(|| format!("{text}: {actual:?} != {line}"))
        })
        .collect();

    assert_same("settings_read", &differences);
}

#[test]
fn 錯誤訊息是純ascii而且指出位置() {
    // 狀態 JSON 用同一個解析器，命令列的 stderr 只能有英文。
    let clock = ManualClock::new(DateTimeOffset::new((2026, 12, 23), (0, 0, 0), TimeSpan::ZERO));
    let Err(CoreError::Json(message)) = from_json("{\n  \"功能\": x }", clock.as_ref()) else {
        panic!("not an error")
    };

    assert_eq!(message, "The JSON value is not valid. LineNumber: 1 | BytePositionInLine: 12.");
}

/// 比對資料裡的結果：存回去和預設值不同的行，或例外的型別名稱。
pub(super) fn expected(line: &Value) -> Result<Vec<String>, &str> {
    match line["changed"].as_array() {
        Some(changed) => Ok(changed.iter().map(|text| text.as_str().expect("line").to_owned()).collect()),
        None => Err(line["error"].as_str().expect("error")),
    }
}

/// 同產生比對資料時的 `Except`：保留順序，去掉重複。
pub(super) fn changed_lines(settings: &AppSettings) -> Vec<String> {
    let default = to_json(&AppSettings::default());
    let mut changed: Vec<String> = Vec::new();
    for line in to_json(settings).split("\r\n") {
        if !default.split("\r\n").any(|same| same == line) && !changed.iter().any(|same| same == line) {
            changed.push(line.to_owned());
        }
    }
    changed
}
