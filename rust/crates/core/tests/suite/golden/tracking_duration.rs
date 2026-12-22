use iigy_core::models::RunInfo;
use iigy_core::tracking::{completed_duration, estimate, median, queued_duration};
use serde_json::json;

use super::logic_samples::{at, bits, compare, list, maybe_at, maybe_owned, now, run, span, ticks};

#[test]
fn 耗時與預估相同() {
    let mut differences = Vec::new();
    for line in super::lines("tracking_duration") {
        let run = RunInfo {
            status: maybe_owned(&line["status"]),
            conclusion: maybe_owned(&line["conclusion"]),
            run_started_at: maybe_at(&line["started"]),
            created_at: at(&line["created"]),
            updated_at: at(&line["updated"]),
            ..run()
        };
        let samples: Vec<_> = list(&line["samples"]).iter().map(span).collect();

        let eta = estimate(&run, &samples, now()).map(|eta| {
            json!([
                eta.elapsed.ticks(),
                ticks(eta.median),
                ticks(eta.remaining),
                ticks(eta.overrun),
                eta.progress.map(bits),
            ])
        });
        for (what, actual) in [
            ("completed", ticks(completed_duration(&run))),
            ("median", ticks(median(&samples))),
            ("queued", json!(queued_duration(&run, now()).ticks())),
            ("eta", json!(eta)),
        ] {
            compare(&mut differences, &line, what, &line[what], &actual);
        }
    }
    super::assert_same("tracking_duration", &differences);
}
