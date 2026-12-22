use iigy_core::logging::SecretRedactor;

use super::{assert_same, lines};

const NAME: &str = "secret_redactor";

const MASK: &str = "***";

/// `uri.rs` 刻意比 `System.Uri` 嚴格：這些主機（或含反斜線的路徑）它不解析，整個網址遮掉，C# 版則寫出主機與路徑。
const REJECTED_BY_URI: &[&str] = &[
    "://api.github.com.",
    "://api.github.com:/",
    "://api.github.com:?",
    "://-",
    "://evil_host.",
    "://evil-.",
    "://evil.example.",
    "://[::1]",
    "://https://",
    r"/a\b",
    // 超過 253 個字元的主機。
    "://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.",
];

/// `System.Uri` 會改寫這些寫法（還原不必編碼的字元、IPv4 的簡寫），`uri.rs` 照原樣；只影響 log 裡主機與路徑的文字。
const NOT_NORMALIZED: &[&str] =
    &["://127.1", "://0x7f000001", "://2130706433", "/%2e%2e/b", "/a/%2E%2e/b", "/%7Eu", "/%zz", "/%", "/%4"];

#[test]
fn 和dotnet版的結果相同() {
    let mut differences = Vec::new();
    for case in lines(NAME) {
        let redactor = SecretRedactor::new();
        redactor.set_active_token(case["token"].as_str());
        let text = case["text"].as_str().unwrap();
        let actual = redactor.redact(text);
        let expected = case["redacted"].as_str().unwrap();
        let mentions = |markers: &[&str]| markers.iter().any(|marker| text.contains(marker));
        let accepted = actual == expected
            || (mentions(REJECTED_BY_URI) && only_hides_more(&actual, expected))
            || (mentions(NOT_NORMALIZED) && same_except_url(&actual, expected));
        if !accepted {
            differences.push(format!("{text:?}\n   C#   {expected:?}\n   Rust {actual:?}"));
        }
    }
    assert_same(NAME, &differences);
}

/// 把 `actual` 的 `***` 當成萬用字元時對得上 `expected`：Rust 版只是多遮，沒有多露出任何文字。
fn only_hides_more(actual: &str, expected: &str) -> bool {
    let mut pieces = actual.split(MASK);
    let Some(mut rest) = expected.strip_prefix(pieces.next().unwrap_or_default()) else { return false };
    let mut last = "";
    for piece in pieces {
        let Some(at) = rest.find(piece) else { return false };
        rest = &rest[at + piece.len()..];
        last = piece;
    }
    rest.is_empty() || last.is_empty()
}

/// 只有主機與路徑的寫法不同：有沒有遮掉查詢字串、後面的文字都一樣。
fn same_except_url(actual: &str, expected: &str) -> bool {
    let tail = |text: &str| text.rfind(['?', ' ']).map(|at| text[at..].to_owned());
    tail(actual) == tail(expected)
}
