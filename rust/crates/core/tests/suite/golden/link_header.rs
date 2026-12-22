use iigy_core::github::link_header;

use super::{assert_same, lines};

const NAME: &str = "link_header";

#[test]
fn 和dotnet版的結果相同() {
    let mut differences = Vec::new();
    for case in lines(NAME) {
        let header = case["header"].as_str();
        let actual = link_header::next(header);
        let expected = case["next"].as_str();
        if actual.as_deref() != expected {
            differences.push(format!("{header:?}\n   C#   {expected:?}\n   Rust {actual:?}"));
        }
    }
    assert_same(NAME, &differences);
}
