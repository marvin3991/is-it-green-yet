use iigy_core::updates::SemVersion;
use serde_json::{Value, json};

use super::logic_samples::{compare, list, text};

#[test]
fn 版本號的解析與順序相同() {
    let mut differences = Vec::new();
    for line in super::lines("sem_version") {
        if !line["text"].is_null() {
            let input = text(&line["text"]);
            let written = |version: Option<SemVersion>| json!(version.map(|version| version.to_string()));
            for (what, actual) in [
                ("strict", written(SemVersion::try_parse(input))),
                ("tag", written(SemVersion::try_parse_tag(input))),
                ("current", written(SemVersion::try_parse_current(input))),
            ] {
                compare(&mut differences, &line, what, &line[what], &actual);
            }
            continue;
        }

        let parse = |value: &Value| SemVersion::try_parse(text(value)).expect("valid version");
        let left = parse(&line["left"]);
        for expected in list(&line["order"]) {
            let right = parse(&expected[0]);
            let actual = json!([expected[0], left.cmp(&right) as i32, left == right]);
            compare(&mut differences, &line["left"], "order", expected, &actual);
        }
    }
    super::assert_same("sem_version", &differences);
}
