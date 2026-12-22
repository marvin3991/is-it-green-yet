//! `token_text::normalize`：空白的種類、控制字元與非 ASCII 字元。

use iigy_core::auth::token_text::normalize;

use super::{assert_same, lines};

#[test]
fn 和dotnet版的結果相同() {
    let mut differences = Vec::new();
    for line in lines("token_text") {
        let (raw, expected) = (line["raw"].as_str(), line["token"].as_str());
        let actual = normalize(raw);
        if actual != expected {
            differences.push(format!("{raw:?}: .NET {expected:?}, Rust {actual:?}"));
        }
    }
    assert_same("token_text", &differences);
}
