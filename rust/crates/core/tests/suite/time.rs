//! 不是移植來的：評估時的原型把這些時間文字當成合法或 panic，.NET 則是回報格式錯誤。
#![allow(non_snake_case)]

use iigy_core::time::DateTimeOffset;

#[test]
fn 超出範圍的時間文字是錯誤而不是panic() {
    for text in [
        "0001-01-01T00:00:00+08:00",
        "9999-12-31T23:59:59.9999999-01:00",
        "0000-01-01T00:00:00Z",
        "2026-10-24T02:00:60Z",
        "2026-10-24T02:00:00.0000000+15:00",
    ] {
        assert_eq!(None, DateTimeOffset::parse(text), "{text}");
    }
}
