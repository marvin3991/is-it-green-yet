//! SettingsFooterTests.cs 裡和畫面無關的部分：拿掉 GitHub 圖示之後，第三方聲明與 README 的非官方聲明還在。
//! 其他測試檢查 WPF 的 XAML，Rust 版的畫面不是 XAML，由畫面自己的測試處理。

use super::repo_file;

const MARK_NAME: &str = "GitHub mark";
const MARK_NICKNAME: &str = "Invertocat";
const MARK_RESOURCE_WORD: &str = "GitHubMark";

#[test]
fn 第三方聲明拿掉圖示但保留非官方聲明() {
    // 顯示在設定頁的授權對話框裡。
    let notices = repo_file("rust/THIRD-PARTY-NOTICES.md");

    assert!(notices.contains("不是 GitHub 的官方產品，也和 GitHub, Inc. 沒有關聯"));
    for mark in [MARK_NAME, MARK_NICKNAME, MARK_RESOURCE_WORD] {
        assert!(!notices.contains(mark), "{mark}");
    }
}

#[test]
fn README拿掉圖示但保留非官方聲明() {
    for (readme, notice) in [
        ("README.md", "This project isn't an official GitHub product and isn't affiliated with GitHub, Inc."),
        ("README.zh-TW.md", "本專案不是 GitHub 官方產品，與 GitHub, Inc. 無關"),
    ] {
        let text = repo_file(readme);

        assert!(text.contains(notice), "{readme}");
        assert!(!text.contains(MARK_NAME), "{readme}");
    }
}
