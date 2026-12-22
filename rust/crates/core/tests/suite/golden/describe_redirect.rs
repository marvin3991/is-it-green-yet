use iigy_core::logging::SecretRedactor;
use iigy_core::uri::Uri;

use super::{assert_same, lines};

const NAME: &str = "describe_redirect";

/// `uri.rs` 刻意比 `System.Uri` 嚴格，這些 Location 一律不解析，寫成 `***`；C# 版有的寫出主機與路徑，有的（`null`）連箭頭都不寫。
const REJECTED_BY_URI: &[&str] = &[
    "a:b",
    "x:y/z?a",
    "https:x?sig=1",
    "https:/x?sig=1",
    "https://",
    "https:///x?sig=1",
    r"/\evil.example/x?sig=1",
    r"https:\\evil.example\x?sig=1",
    r"https://api.github.com\@evil.example/x?sig=1",
    "https://user:pw@evil.example/x?sig=1",
    "https://api.github.com@evil.example/x?sig=1",
    "https://user@api.github.com/x?a=1",
    "https://evil.example:99999/x?sig=1",
    "//evil_host.example/x?sig=1",
    "//[::1]/x?sig=1",
    "//evil.example./x?sig=1",
];

/// `System.Uri` 會還原不必編碼的字元、改寫 IPv4 的簡寫，`uri.rs` 照原樣。後面是 Rust 版寫出的路徑。
const NOT_NORMALIZED: &[(&str, &str)] = &[
    ("/%2e%2e/w", "/%2e%2e/w"),
    ("/x%zz?a=%zz", "/x%zz?"),
    ("/~a/%7Eb?c=~%7E", "/~a/%7Eb?"),
    ("//127.1/x?sig=1", "127.1/x?***"),
];

#[test]
fn 和dotnet版的結果相同() {
    let mut differences = Vec::new();
    for case in lines(NAME) {
        let request = case["request"].as_str().unwrap();
        let location = case["location"].as_str().unwrap();
        let actual = SecretRedactor::describe_redirect(&Uri::parse(request).unwrap(), location);
        let expected = case["described"].as_str();
        let accepted = if REJECTED_BY_URI.contains(&location) {
            actual == "***"
        } else if let Some((_, path)) = NOT_NORMALIZED.iter().find(|(text, _)| *text == location) {
            actual.contains(path)
        } else {
            Some(actual.as_str()) == expected
        };
        if !accepted {
            differences.push(format!("{request} {location:?}\n   C#   {expected:?}\n   Rust {actual:?}"));
        }
    }
    assert_same(NAME, &differences);
}
