use iigy_core::localization::AppLanguage::{English, TraditionalChinese};
use iigy_core::tracking::{in_language, map_in};
use serde_json::json;

use super::logic_samples::{compare, maybe_text};

#[test]
fn 顯示狀態與文字相同() {
    let mut differences = Vec::new();
    for line in super::lines("tracking_state") {
        let (status, conclusion) = (maybe_text(&line["status"]), maybe_text(&line["conclusion"]));

        let chinese = map_in(status, conclusion, TraditionalChinese);
        let english = map_in(status, conclusion, English);

        let actual = json!({
            "status": status,
            "conclusion": conclusion,
            "display": chinese.display.name(),
            "category": format!("{:?}", chinese.category),
            "raw": chinese.raw_value,
            "completed": chinese.is_completed(),
            "labels": [chinese.label, english.label, in_language(&chinese, English).label],
        });
        compare(&mut differences, &line, "state", &line, &actual);
    }
    super::assert_same("tracking_state", &differences);
}
