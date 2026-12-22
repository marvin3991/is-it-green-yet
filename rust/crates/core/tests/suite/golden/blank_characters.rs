//! 哪些字元算空白：C# 的 `string.IsNullOrWhiteSpace` 與這裡的 `is_blank`、`str::trim`。

use iigy_core::tracking::classify;
use serde_json::json;

#[test]
fn 空白字元相同() {
    // is_blank 是內部函式：status 只有空白時當成沒有值，從原始值看得出來。
    let is_blank = |c: char| classify(Some(c.encode_utf8(&mut [0; 4])), None).2.is_none();

    let blank: Vec<u32> = ('\0'..='\u{FFFF}').filter(|c| is_blank(*c)).map(u32::from).collect();

    assert_eq!(super::lines("blank_characters")[0]["blank"], json!(blank));
}
