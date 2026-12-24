//! 問 git 目前的 commit，編進版本字串。沒有 git、或不是從 repo 建置時是 `unknown`。

use std::path::Path;
use std::process::Command;

const UNKNOWN: &str = "unknown";

fn main() {
    let commit = git(&["rev-parse", "HEAD"]).unwrap_or_else(|| UNKNOWN.to_owned());
    println!("cargo::rustc-env=IIGY_COMMIT={commit}");

    println!("cargo::rerun-if-changed=build.rs");
    // commit、換分支、reset 都會寫 reflog，只看 HEAD 的話在同一個分支上 commit 不會重編。每個工作樹有自己的一份。
    for name in ["HEAD", "logs/HEAD"] {
        // 不存在的檔案會讓 cargo 每次都重編。
        if let Some(path) = git(&["rev-parse", "--git-path", name]).filter(|path| Path::new(path).exists()) {
            println!("cargo::rerun-if-changed={path}");
        }
    }
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim();
    (output.status.success() && !text.is_empty()).then(|| text.to_owned())
}
