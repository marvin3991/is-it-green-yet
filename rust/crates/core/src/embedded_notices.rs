//! 編進 exe 的 LICENSE 與第三方聲明（EmbeddedNotices.cs）：只下載或轉傳 exe 的人也看得到。
//! LICENSE 是 repo 根目錄的；聲明是 Rust 版自己的，由 `rust/tools/notices.ps1` 產生。
//! App 的授權對話框與命令列的 `notices` 共用。
//!
//! 換行一律換成目前平台的換行：檔案的換行跟著建置時的工作目錄（Windows 的 git 可能是 CRLF，也可能是 LF）。
//! 檔案不存在或不是合法的 UTF-8 時編譯不過，所以讀取不會失敗；內容是空的由單元測試擋下。

use crate::NEW_LINE;

// 要內嵌哪個檔案只在這裡決定。
const LICENSE: &str = include_str!("../../../../LICENSE");
const THIRD_PARTY_NOTICES: &str = include_str!("../../../THIRD-PARTY-NOTICES.md");

/// [`read_all`] 用來隔開兩份文字的分隔線（純 ASCII）。
pub const DIVIDER: &str = "================================================================";

pub fn read_license() -> String {
    decode(LICENSE)
}

pub fn read_third_party_notices() -> String {
    decode(THIRD_PARTY_NOTICES)
}

/// LICENSE、分隔線、第三方聲明，依序接起來的全文。
pub fn read_all() -> String {
    [&read_license(), NEW_LINE, DIVIDER, NEW_LINE, NEW_LINE, &read_third_party_notices()].concat()
}

/// 開頭的 BOM 不算內容；換行換成目前平台的換行。
fn decode(text: &str) -> String {
    const BYTE_ORDER_MARK: char = '\u{FEFF}';
    text.strip_prefix(BYTE_ORDER_MARK).unwrap_or(text).replace("\r\n", "\n").replace('\n', NEW_LINE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 開頭的bom不算內容() {
        assert_eq!(decode("\u{FEFF}LICENSE"), "LICENSE");
    }

    #[test]
    fn 兩種換行都換成目前平台的換行() {
        assert_eq!(decode("a\r\nb\nc"), ["a", "b", "c"].join(NEW_LINE));
    }
}
