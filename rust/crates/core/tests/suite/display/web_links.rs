//! Display/WebLinksTests.cs。

use iigy_core::display::web_links::{branch, commit, is_allowed, project_repo, pull_request, repo_actions};
use iigy_core::models::{RepoInfo, RunInfo};
use iigy_core::uri::Uri;

use super::samples::{FORK_HTML_URL, FORK_REPO_ID, REPO_HTML_URL, SHA, repo, run};
use crate::tracking::samples::some;

fn on_branch(name: &str) -> RunInfo {
    RunInfo { head_branch: some(name), ..run() }
}

/// 沒有連結、或連結解析不了時是 `None`。
fn text(uri: Option<Uri>) -> Option<String> {
    uri.map(|uri| uri.to_string())
}

fn allowed(uri: Option<Uri>) -> bool {
    uri.is_some_and(|uri| is_allowed(&uri))
}

#[test]
fn repo與PR與commit連結以repo的html_url為基底() {
    assert_eq!(some(&format!("{REPO_HTML_URL}/actions")), text(repo_actions(&repo())));
    assert_eq!(some(&format!("{REPO_HTML_URL}/pull/17")), text(pull_request(&repo(), 17)));
    assert_eq!(some(&format!("{REPO_HTML_URL}/commit/{SHA}")), text(commit(&repo(), SHA)));
}

#[test]
fn html_url結尾有斜線時不重複() {
    let with_slash = format!("{REPO_HTML_URL}/");
    let repo = RepoInfo { html_url: with_slash.clone(), ..repo() };
    let run = RunInfo { head_repo_html_url: Some(with_slash), ..run() };

    assert_eq!(some(&format!("{REPO_HTML_URL}/actions")), text(repo_actions(&repo)));
    assert_eq!(some(&format!("{REPO_HTML_URL}/tree/main")), text(branch(&run, &repo)));
}

#[test]
fn 分支含斜線與井號要逐段編碼() {
    let uri = branch(&on_branch("feature/a#1"), &repo()).unwrap();

    // # 被編碼後不會被當成片段，整個分支名都留在路徑裡。
    assert_eq!(format!("{REPO_HTML_URL}/tree/feature/a%231"), uri.to_string());
    assert!(is_allowed(&uri));
}

#[test]
fn 分支名稱的特殊字元逐段編碼() {
    for (name, encoded) in [
        ("100%", "100%25"),
        ("fix login", "fix%20login"),
        ("功能/登入", "%E5%8A%9F%E8%83%BD/%E7%99%BB%E5%85%A5"),
        ("a?b", "a%3Fb"),
        ("a+b", "a%2Bb"),
        ("a&b=c", "a%26b%3Dc"),
        ("release/v1.2", "release/v1.2"),
        ("user/feature/%20 #中", "user/feature/%2520%20%23%E4%B8%AD"),
    ] {
        let uri = branch(&on_branch(name), &repo()).unwrap();

        assert_eq!(format!("{REPO_HTML_URL}/tree/{encoded}"), uri.to_string());
        assert_eq!("", uri.query());
    }
}

#[test]
fn fork的分支用來源repo的html_url() {
    let run = RunInfo {
        head_repo_id: FORK_REPO_ID,
        head_repo_full_name: some("fork-user/sample-app"),
        head_repo_html_url: some(FORK_HTML_URL),
        ..on_branch("main")
    };

    assert_eq!(some(&format!("{FORK_HTML_URL}/tree/main")), text(branch(&run, &repo())));
}

#[test]
fn head_branch為null回null() {
    assert_eq!(None, branch(&RunInfo { head_branch: None, ..run() }, &repo()));
    assert_eq!(None, branch(&on_branch(""), &repo()));
}

#[test]
fn 來源repo網址缺值時同一個repo退回repo網址() {
    let run = RunInfo { head_repo_html_url: None, ..run() };

    assert_eq!(some(&format!("{REPO_HTML_URL}/tree/main")), text(branch(&run, &repo())));
}

#[test]
fn fork的來源repo網址缺值時不給連結() {
    // 退回本 repo 會開到同名的另一個分支，所以寧可不給（§10.5 避免和本 repo 的同名分支混淆）。
    for url in [None, some("  ")] {
        let run = RunInfo { head_repo_id: FORK_REPO_ID, head_repo_html_url: url, ..run() };

        assert_eq!(None, branch(&run, &repo()));
    }
}

#[test]
fn 只允許https的github_com() {
    for (url, expected) in [
        ("https://github.com/octo-org/sample-app", true),
        ("https://github.com/octo-org/sample-app/tree/feature/a%231", true),
        ("HTTPS://GITHUB.COM/octo-org/sample-app", true),
        ("https://github.com:443/octo-org/sample-app", true),
        ("http://github.com/octo-org/sample-app", false),
        ("https://api.github.com/repos/octo-org/sample-app", false),
        ("https://gist.github.com/octo-org", false),
        ("https://github.com.evil.example/octo-org", false),
        ("https://evil.example/github.com", false),
        ("https://github.com@evil.example/octo-org", false),
        ("https://user@github.com/octo-org", false),
        ("https://github.com:8443/octo-org", false),
        ("file:///C:/Windows/notepad.exe", false),
        ("javascript:alert(1)", false),
        ("ftp://github.com/octo-org", false),
        // C# 的「相對網址與null不允許」：相對網址在 Rust 解析時就被拒絕。
        ("/octo-org/sample-app", false),
    ] {
        assert_eq!(expected, allowed(Uri::parse(url)), "{url}");
    }
}

#[test]
fn 專案網址符合需求而且允許開啟() {
    assert_eq!("https://github.com/marvin3991/is-it-green-yet", project_repo().to_string());
    assert!(is_allowed(&project_repo()));
}

#[test]
fn html_url不合法時不丟例外且連結不被允許() {
    for html_url in [
        "",
        "not a url",
        "http://github.com/octo-org/sample-app",
        "javascript:alert(1)",
        "https://evil.example/octo-org/sample-app",
    ] {
        let repo = RepoInfo { html_url: html_url.into(), ..repo() };
        let run = RunInfo { head_repo_html_url: some(html_url), ..run() };

        assert!(!allowed(repo_actions(&repo)), "{html_url}");
        assert!(!allowed(pull_request(&repo, 17)), "{html_url}");
        assert!(!allowed(commit(&repo, SHA)), "{html_url}");
        assert!(!allowed(branch(&run, &repo)), "{html_url}");
    }
}

#[test]
fn commit的sha也會編碼() {
    // sha 正常只有十六進位字元；萬一不是，也不能讓它跳出路徑。
    assert_eq!(some(&format!("{REPO_HTML_URL}/commit/a%2F..%3Fb")), text(commit(&repo(), "a/..?b")));
}
