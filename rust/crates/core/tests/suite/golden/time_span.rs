//! 時間運算的捨入與溢位（`time.rs`）：輪詢間隔的每一步都靠它。

use iigy_core::time::TimeSpan;
use serde_json::json;

use super::logic_samples::{bits, compare, from_bits, int, or_throws, span};

#[test]
fn 時間運算相同() {
    let lines = super::lines("time_span");
    let all: Vec<TimeSpan> = lines.iter().filter(|line| !line["with"].is_null()).map(|line| span(&line["a"])).collect();
    let mut differences = Vec::new();
    for line in &lines {
        let a = span(&line["a"]);
        if line["with"].is_null() {
            let factor = from_bits(&line["factor"]);
            for (what, actual) in [
                ("times", or_throws(|| json!((a * factor).ticks()))),
                ("dividedBy", or_throws(|| json!((a / factor).ticks()))),
                ("fromSeconds", or_throws(|| json!(TimeSpan::from_secs_f64(int(&line["a"]) as f64 * factor).ticks()))),
            ] {
                compare(&mut differences, line, what, &line[what], &actual);
            }
        } else {
            let with: Vec<_> = all
                .iter()
                .map(|b| [or_throws(|| json!((a + *b).ticks())), or_throws(|| json!((a - *b).ticks()))])
                .collect();
            compare(&mut differences, line, "with", &line["with"], &json!(with));
            compare(&mut differences, line, "seconds", &line["seconds"], &json!(bits(a.total_seconds())));
        }
    }
    super::assert_same("time_span", &differences);
}
