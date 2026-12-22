use iigy_core::display::web_links::{branch, commit, is_allowed, pull_request, repo_actions};
use iigy_core::models::{RepoInfo, RunInfo};
use iigy_core::uri::Uri;
use serde_json::json;

use super::logic_samples::{compare, flag, int, maybe_owned, repo, run, text};

/// `uri.rs` 刻意比 `System.Uri` 嚴格（`rust/ARCHITECTURE.md`），也不還原多餘的百分號編碼：這些網址的結果不同，右邊是 Rust 的。
/// GitHub 的 API 不會給這種 html_url；分支名與 sha 是自己編碼的，沒有差異。
const STRICTER: [(&str, Option<&str>); 19] = [
    ("https://github.com/o/%7Euser", Some("https://github.com/o/%7Euser")),
    ("https://github.com/o/%2e%2e/x", Some("https://github.com/o/%2e%2e/x")),
    ("https://github.com/o/r%", Some("https://github.com/o/r%")),
    ("https://github.com/o/r ", Some("https://github.com/o/r%20")),
    ("https://github.com./o/r", None),
    ("//github.com/o/r", None),
    ("https://github.com:/o/r", None),
    ("https://-x.com/o", None),
    ("https://a_b.com/o", None),
    ("ftp://github.com/o/r", None),
    ("file:///C:/Windows", None),
    ("javascript:alert(1)", None),
    ("https://user@github.com/o/r", None),
    ("https://github.com@evil.example/o", None),
    (" https://github.com/o/r", None),
    ("https://ｇithub.com/o/r", None),
    ("https://例え.jp/o", None),
    ("https://github.com/o\tr", None),
    ("https://github.com/o\nr", None),
];

#[test]
fn 網頁連結相同() {
    let written = |uri: Option<Uri>| json!(uri.map(|uri| uri.to_string()));
    let allowed = |uri: Option<Uri>| json!(uri.is_some_and(|uri| is_allowed(&uri)));
    let mut differences = Vec::new();
    for line in super::lines("display_web_links") {
        if !line["url"].is_null() {
            let url = text(&line["url"]);
            // 不管哪一種差異，都不可以放行 C# 版不放行的網址。
            assert!(flag(&line["parsedAllowed"]) || !Uri::parse(url).is_some_and(|uri| is_allowed(&uri)), "{url}");
            if let Some((_, expected)) = STRICTER.iter().find(|(stricter, _)| *stricter == url) {
                assert_ne!(line["parsed"], json!(expected), "{url} 已經沒有差異");
                assert_eq!(json!(expected), written(Uri::parse(url)));
                continue;
            }

            let repo = RepoInfo { html_url: url.into(), ..repo() };
            for (what, actual) in [
                ("parsed", written(Uri::parse(url))),
                ("parsedAllowed", allowed(Uri::parse(url))),
                ("actions", written(repo_actions(&repo))),
                ("pull", written(pull_request(&repo, 17))),
                ("allowed", allowed(repo_actions(&repo))),
            ] {
                compare(&mut differences, &line, what, &line[what], &actual);
            }
        } else if line["headRepoId"].is_null() {
            let name = text(&line["name"]);
            let run = RunInfo { head_branch: Some(name.into()), head_repo_html_url: Some(repo().html_url), ..run() };
            compare(&mut differences, &line, "branch", &line["branch"], &written(branch(&run, &repo())));
            compare(&mut differences, &line, "commit", &line["commit"], &written(commit(&repo(), name)));
        } else {
            let run = RunInfo {
                head_branch: maybe_owned(&line["name"]),
                head_repo_html_url: maybe_owned(&line["head"]),
                head_repo_id: int(&line["headRepoId"]),
                ..run()
            };
            compare(&mut differences, &line, "from", &line["from"], &written(branch(&run, &repo())));
        }
    }
    super::assert_same("display_web_links", &differences);
}
