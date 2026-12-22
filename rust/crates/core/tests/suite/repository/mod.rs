//! Repository/*Tests.cs：repo 裡的檔案與編進程式的內容一致。
#![allow(non_snake_case)]

mod embedded_notices;
mod settings_footer;

use std::path::Path;

/// repo 根目錄的檔案，換行一律是 LF（工作目錄的換行跟著 git 的設定）。
fn repo_file(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    with_lf(text.strip_prefix('\u{FEFF}').unwrap_or(&text))
}

fn with_lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}
