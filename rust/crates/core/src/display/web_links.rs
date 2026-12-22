//! 網頁連結，一律以 API 回傳的 html_url 為基底（Display/WebLinks.cs；spec §10.7）。
//!
//! 開啟前一定要先過 [`is_allowed`]。html_url 無法解析成絕對網址時是 `None`：呼叫端照 §10.7 不開、寫 error.log，不會 panic。

use crate::is_blank;
use crate::models::{RepoInfo, RunInfo};
use crate::tuning;
use crate::uri::{Uri, escape_data_string};

const PATH_SEPARATOR: char = '/';

/// 專案自己的 repo 頁（設定頁底部的連結）。
pub fn project_repo() -> Uri {
    Uri::parse(&format!("https://{}/{}", tuning::WEB_HOST, tuning::PROJECT_REPO_FULL_NAME)).expect("valid project url")
}

pub fn repo_actions(repo: &RepoInfo) -> Option<Uri> {
    build(&repo.html_url, "actions")
}

pub fn pull_request(repo: &RepoInfo, number: i32) -> Option<Uri> {
    build(&repo.html_url, &format!("pull/{number}"))
}

/// sha 正常只有十六進位字元；仍整段編碼，避免異常值跳出 commit 路徑。
pub fn commit(repo: &RepoInfo, sha: &str) -> Option<Uri> {
    build(&repo.html_url, &format!("commit/{}", escape_data_string(sha)))
}

/// 分支頁；分支名依 `/` 切段後各段編碼。head_branch 是 `None` 時回 `None`。
///
/// 基底是來源 repo 的 html_url（fork 的分支要開 fork 那邊）。來源 repo 的 html_url 缺值時，
/// 來源就是本 repo 才退回 repo.html_url；fork 則回 `None`，避免開到本 repo 的同名分支（§10.5）。
pub fn branch(run: &RunInfo, repo: &RepoInfo) -> Option<Uri> {
    let branch = run.head_branch.as_deref().filter(|branch| !branch.is_empty())?;
    let base_url = branch_base(run, repo)?;

    // 整個分支名一起編碼會把 / 變成 %2F，GitHub 認不得；所以逐段編碼，# % ? 空白與中文都在段內處理。
    let segments: Vec<String> = branch.split(PATH_SEPARATOR).map(escape_data_string).collect();
    build(base_url, &format!("tree/{}", segments.join("/")))
}

/// 只允許 https 且 host 為 github.com 的網址被開啟。
///
/// 另外要求預設連接埠；不帶使用者資訊由 [`Uri::parse`] 保證（一律拒絕）：API 給的 github.com 網址不會有這兩者。
pub fn is_allowed(uri: &Uri) -> bool {
    uri.is_https() && uri.host() == tuning::WEB_HOST && uri.is_default_port()
}

fn branch_base<'a>(run: &'a RunInfo, repo: &'a RepoInfo) -> Option<&'a str> {
    match run.head_repo_html_url.as_deref() {
        Some(url) if !is_blank(url) => Some(url),
        _ => (run.head_repo_id == repo.id).then_some(repo.html_url.as_str()),
    }
}

fn build(base_url: &str, relative_path: &str) -> Option<Uri> {
    Uri::parse(&format!("{}{PATH_SEPARATOR}{relative_path}", base_url.trim_end_matches(PATH_SEPARATOR)))
}
