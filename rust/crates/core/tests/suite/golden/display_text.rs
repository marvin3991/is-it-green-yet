use iigy_core::display::DisplayFormatter;
use iigy_core::localization::AppLanguage::{English, TraditionalChinese};
use iigy_core::models::RunInfo;
use serde_json::json;

use super::logic_samples::{compare, maybe_int, run, text};

#[test]
fn 標題與sha與觸發說明相同() {
    let mut differences = Vec::new();
    for line in super::lines("display_text") {
        if !line["text"].is_null() {
            let input = text(&line["text"]);
            let run = RunInfo { actor_login: Some(input.into()), ..run() };
            compare(&mut differences, &line, "line", &line["line"], &json!(DisplayFormatter::single_line(input)));
            compare(&mut differences, &line, "actor", &line["actor"], &json!(DisplayFormatter::actor_text(&run)));
        } else if !line["shortSha"].is_null() {
            let short = DisplayFormatter::short_sha(text(&line["sha"]));
            compare(&mut differences, &line, "shortSha", &line["shortSha"], &json!(short));
        } else {
            let run = RunInfo { event: text(&line["eventName"]).into(), head_sha: text(&line["sha"]).into(), ..run() };
            let number = maybe_int(&line["number"]).map(|number| number as i32);
            let chinese = DisplayFormatter::trigger_in(&run, number, TraditionalChinese);
            let english = DisplayFormatter::trigger_in(&run, number, English);
            let trigger =
                json!([chinese.text, english.text, format!("{:?}", chinese.link_kind), chinese.pull_request_number,]);
            compare(&mut differences, &line, "trigger", &line["trigger"], &trigger);
        }
    }
    super::assert_same("display_text", &differences);
}
