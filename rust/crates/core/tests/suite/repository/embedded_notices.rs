//! EmbeddedNoticesTests.cs：內嵌的 LICENSE 與第三方聲明要和 repo 的檔案相同。
//!
//! 沒有移植：`資源名稱是固定的`、`找不到資源時丟IOException`、`內容不是UTF8時丟IOException`（`include_str!` 在編譯時就檢查）。
//! `開頭的BOM不算內容` 在 `src/embedded_notices.rs`（測的是私有函式）。

use iigy_core::NEW_LINE;
use iigy_core::embedded_notices::{DIVIDER, read_all, read_license, read_third_party_notices};

use super::{repo_file, with_lf};

#[test]
fn 內嵌的LICENSE等於repo的檔案() {
    assert_eq!(with_lf(&read_license()), repo_file("LICENSE"));
}

#[test]
fn 內嵌的第三方聲明等於repo的檔案() {
    assert_eq!(with_lf(&read_third_party_notices()), repo_file("rust/THIRD-PARTY-NOTICES.md"));
}

/// C# 版在執行時丟 `IOException`；這裡的內容編譯時就固定了，由測試擋下空的檔案。
#[test]
fn 內容不是空的() {
    assert!(!read_license().trim().is_empty());
    assert!(!read_third_party_notices().trim().is_empty());
}

#[test]
fn 全文依序是LICENSE_分隔線_第三方聲明() {
    let all = read_all();

    let rest = all.strip_prefix(&read_license()).expect("LICENSE");
    let between = rest.strip_suffix(&read_third_party_notices()).expect("notices");
    assert_eq!(between.trim(), DIVIDER);
}

#[test]
fn 全文的換行一律是目前平台的換行() {
    let all = read_all();

    assert_eq!(all.split(NEW_LINE).count(), all.split('\n').count());
    assert_eq!(all, with_lf(&all).replace('\n', NEW_LINE));
}
