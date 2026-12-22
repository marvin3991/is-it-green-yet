use iigy_core::display::DisplayFormatter;
use iigy_core::localization::AppLanguage::{English, TraditionalChinese};
use iigy_core::tracking::EtaInfo;
use serde_json::{Value, json};

use super::logic_samples::{compare, span};

#[test]
fn 耗時與預估的文字相同() {
    let mut differences = Vec::new();
    for line in super::lines("display_duration") {
        let languages = [TraditionalChinese, English];
        if line["running"].is_null() {
            let time = span(&line["ticks"]);
            for (what, actual) in [
                ("duration", json!(DisplayFormatter::duration(time))),
                ("approx", json!(languages.map(|language| DisplayFormatter::approx_in(time, language)))),
                ("queued", json!(languages.map(|language| DisplayFormatter::queued_in(time, language)))),
            ] {
                compare(&mut differences, &line, what, &line[what], &actual);
            }
            continue;
        }

        let maybe = |value: &Value| (!value.is_null()).then(|| span(value));
        let eta = EtaInfo {
            elapsed: span(&line["elapsed"]),
            median: None,
            remaining: maybe(&line["remaining"]),
            overrun: maybe(&line["overrun"]),
            progress: None,
        };
        let running = languages.map(|language| DisplayFormatter::running_in(&eta, language));
        compare(&mut differences, &line, "running", &line["running"], &json!(running));
    }
    super::assert_same("display_duration", &differences);
}
