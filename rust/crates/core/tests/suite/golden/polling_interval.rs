use iigy_core::models::{RefreshMode, RunInfo};
use iigy_core::polling::{error_backoff, last_activity, periodic, repo_runs_interval, stretch_factor};
use serde_json::{Value, json};

use super::logic_samples::{
    at, bits, compare, flag, from_bits, list, maybe_at, now, or_throws, run, span, text, ticks,
};

fn read_mode(value: &Value) -> RefreshMode {
    match text(value) {
        "Auto" => RefreshMode::Auto,
        "Seconds30" => RefreshMode::Seconds30,
        "Minute1" => RefreshMode::Minute1,
        "Minutes5" => RefreshMode::Minutes5,
        "Paused" => RefreshMode::Paused,
        other => panic!("{other}"),
    }
}

#[test]
fn 輪詢間隔相同() {
    let mut differences = Vec::new();
    for line in super::lines("polling_interval") {
        if !line["stretch"].is_null() {
            let ratio = (!line["ratio"].is_null()).then(|| from_bits(&line["ratio"]));
            compare(&mut differences, &line, "stretch", &line["stretch"], &json!(bits(stretch_factor(ratio))));
            continue;
        }

        let runs: Vec<RunInfo> = list(&line["runs"])
            .iter()
            .map(|pair| RunInfo { created_at: at(&pair[0]), updated_at: at(&pair[1]), ..run() })
            .collect();
        let (mode, k, locked) = (read_mode(&line["mode"]), from_bits(&line["k"]), flag(&line["locked"]));
        let last = last_activity(&runs, maybe_at(&line["pushedAt"]));

        for (what, actual) in [
            ("last", json!(last.map(|at| at.utc_ticks()))),
            ("interval", ticks(repo_runs_interval(flag(&line["running"]), last, now(), mode, k, locked))),
            ("periodic", or_throws(|| ticks(periodic(span(&line["base"]), mode, k, locked, flag(&line["follows"]))))),
            ("backoff", or_throws(|| ticks(Some(error_backoff(span(&line["normal"]), span(&line["previous"]), k))))),
        ] {
            compare(&mut differences, &line, what, &line[what], &actual);
        }
    }
    super::assert_same("polling_interval", &differences);
}
