//! 取畫面文字的入口（UiText.cs、AppLanguage.cs）：[`of`] 依語言給整張字串表，[`current`] 是共用的目前語言。
//!
//! 語言一律明確傳入或讀 [`current`]。App 在 UI 執行緒設定它（啟動時讀設定、設定頁儲存時切換）；
//! 引擎用自己設定裡的語言明確傳入，不讀這裡。數字不加千分位，兩種語言相同。

mod english;
mod text_table;
mod traditional_chinese;
pub mod write_text;

use std::sync::atomic::{AtomicU8, Ordering};

pub use text_table::TextTable;

/// 介面語言。預設是繁體中文：設定檔已經存在、但沒有這個欄位的既有使用者維持原本的中文介面。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AppLanguage {
    #[default]
    TraditionalChinese,
    English,
}

impl AppLanguage {
    /// settings.json 裡繁體中文的值（BCP 47 的書寫系統標記，不綁地區）。
    pub const TRADITIONAL_CHINESE_CODE: &'static str = "zh-Hant";

    /// settings.json 裡英文的值。
    pub const ENGLISH_CODE: &'static str = "en";

    pub const fn code(self) -> &'static str {
        match self {
            Self::TraditionalChinese => Self::TRADITIONAL_CHINESE_CODE,
            Self::English => Self::ENGLISH_CODE,
        }
    }

    /// 第一次執行（沒有 settings.json）時的預設：Windows 顯示語言是任何一種中文（`zh`、`zh-*`）用繁體中文，其他用英文。
    pub fn from_display_culture(name: Option<&str>) -> Self {
        let is_chinese =
            name.and_then(|name| name.split('-').next()).is_some_and(|language| language.eq_ignore_ascii_case("zh"));
        if is_chinese { Self::TraditionalChinese } else { Self::English }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// 共用的目前語言；可以從任何執行緒讀寫。
pub fn current() -> AppLanguage {
    if CURRENT.load(Ordering::Acquire) == AppLanguage::English as u8 {
        AppLanguage::English
    } else {
        AppLanguage::TraditionalChinese
    }
}

pub fn set_current(language: AppLanguage) {
    CURRENT.store(language as u8, Ordering::Release);
}

/// 這個語言的字串表。
pub fn of(language: AppLanguage) -> &'static TextTable {
    match language {
        AppLanguage::English => &english::ENGLISH,
        AppLanguage::TraditionalChinese => &traditional_chinese::TRADITIONAL_CHINESE,
    }
}

/// 把 `{0}`、`{1}`… 換成參數。一次掃過，參數內容裡的大括號原樣保留。參數不夠時 panic（單元測試檢查兩張表的參數個數）。
pub fn format(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + args.iter().map(|arg| arg.len()).sum::<usize>());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let close = open + rest[open..].find('}').expect("closed placeholder");
        let index: usize = rest[open + 1..close].parse().expect("numbered placeholder");
        out.push_str(&rest[..open]);
        out.push_str(args[index]);
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// 依數量選單數或複數的格式字串再填入參數（英文的 1 run／2 runs；中文兩種寫法相同）。`count` 填在 `{0}`，其他接在後面。
pub fn plural(count: i64, one: &str, other: &str, more: &[&str]) -> String {
    let number = count.to_string();
    let args: Vec<&str> = std::iter::once(number.as_str()).chain(more.iter().copied()).collect();
    format(if count == 1 { one } else { other }, &args)
}

/// spec §10.2「快取資料庫損毀已復原」，App 啟動時與監看引擎共用。`backup_file_name` 是改名保留的檔名（不含資料夾）；
/// 這次執行沒有留下任何備份時是 `None`，不能顯示空的檔名。
pub fn database_rebuilt(backup_file_name: Option<&str>, language: AppLanguage) -> String {
    match backup_file_name {
        None => of(language).banner_database_rebuilt_no_backup.to_owned(),
        Some(name) => format(of(language).banner_database_recovered, &[name]),
    }
}
