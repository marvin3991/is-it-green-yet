//! 系統匣說明文字的截短和 C# 版逐行比對。會換語言的一連串操作在 `tests/shell_language.rs`。

use iigy_core::localization::AppLanguage;
use iigy_core::models::ConnectionIssue;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_presenter::tray::{MAX_TOOLTIP_LENGTH, fit_tooltip_in};
use iigy_test_support::TAIPEI;

use crate::shell_support::{assert_no_differences, golden_lines};
use crate::snapshots::summary;

#[test]
fn 說明文字的截短相同() {
    let updated = DateTimeOffset::new((2026, 10, 24), (9, 5, 59), TAIPEI);
    let mut differences = Vec::new();
    let mut shortened = 0;
    for line in golden_lines("tray_tooltip") {
        let language = match line["language"].as_str().unwrap() {
            "English" => AppLanguage::English,
            _ => AppLanguage::TraditionalChinese,
        };
        let count = |key: &str| usize::try_from(line[key].as_u64().unwrap()).unwrap();
        let summary = summary(count("pending"), count("failing"), ConnectionIssue::NONE);
        let updated = line["minute"].as_bool().unwrap().then_some(updated);

        let actual = fit_tooltip_in(&summary, updated, line["issue"].as_str(), language);

        if line["text"].as_str().unwrap() != actual {
            differences.push(format!("{line} / Rust {actual:?}"));
        }
        assert!(actual.encode_utf16().count() <= MAX_TOOLTIP_LENGTH);
        shortened += usize::from(actual.ends_with('…'));
    }
    assert!(shortened > 100, "只有 {shortened} 筆真的截短");
    assert_no_differences(&differences);
    assert_eq!(updated.offset(), TimeSpan::from_hours(8));
}
