use iigy_core::github::GitHubClient;

use super::{assert_same, lines};

const NAME: &str = "repo_path";

#[test]
fn 和dotnet版的結果相同() {
    let mut differences = Vec::new();
    for case in lines(NAME) {
        let name = case["name"].as_str().unwrap();
        let actual = GitHubClient::repo_path(name).ok();
        let expected = case["path"].as_str();
        if actual.as_deref() != expected {
            differences.push(format!("{name:?}\n   C#   {expected:?}\n   Rust {actual:?}"));
        }
    }
    assert_same(NAME, &differences);
}
