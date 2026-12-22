use iigy_core::status::status_json;

use super::{assert_same, lines};

#[test]
fn 狀態JSON的嚴格讀取和csharp版相同() {
    let lines = lines("status_read");
    // 第一筆是範本本身，之後每一筆把範本裡的一段換掉。
    let template = lines[0]["from"].as_str().expect("template").to_owned();
    let differences: Vec<String> = lines
        .iter()
        .filter_map(|line| {
            let text = template.replace(line["from"].as_str().expect("from"), line["to"].as_str().expect("to"));
            let actual = status_json::deserialize(&text).map(|payload| match payload {
                Some(payload) => status_json::serialize(&payload),
                None => "null".to_owned(),
            });
            let same = match (&actual, line["same"].as_bool(), line["json"].as_str(), line["error"].as_str()) {
                (Ok(json), Some(true), None, None) => *json == text,
                (Ok(json), None, Some(expected), None) => json == expected,
                // runs 裡的 null 在 C# 版由命令列擋下來，這裡讀的時候就是錯誤。
                (Err(error), None, None, Some("JsonException" | "null run")) => error.type_name() == "JsonException",
                _ => false,
            };
            (!same).then(|| format!("{actual:?} != {line}"))
        })
        .collect();

    assert_same("status_read", &differences);
}
