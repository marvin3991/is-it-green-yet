use iigy_core::display::DisplayFormatter;
use iigy_core::localization::AppLanguage::{English, TraditionalChinese};
use iigy_core::time::TimeSpan;
use iigy_test_support::ManualClock;
use serde_json::json;

use super::logic_samples::{at, compare, int};

#[test]
fn 開始時間的文字相同() {
    let mut differences = Vec::new();
    for line in super::lines("display_start_time") {
        let offset = TimeSpan::from_mins(int(&line["minutes"]));
        let formatter = DisplayFormatter::new(ManualClock::with_offset(at(&line["now"]), offset));
        let start = at(&line["start"]);

        let texts = [
            formatter.start_time_in(start, TraditionalChinese),
            formatter.start_time_in(start, English),
            formatter.full_local(start),
        ];

        compare(&mut differences, &line, "texts", &line["texts"], &json!(texts));
    }
    super::assert_same("display_start_time", &differences);
}
