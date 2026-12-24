use std::collections::HashSet;
use std::sync::Arc;

use iigy_core::localization::AppLanguage::{English, TraditionalChinese};
use iigy_core::models::{ConnectionIssue, RunCategory};
use iigy_core::time::TimeSpan;
use iigy_core::tracking::{KeyEvaluation, KeyKind, TrackingKey, aggregate, tray_tooltip_in};
use serde_json::{Value, json};

use super::logic_samples::{at, compare, flag, int, list, maybe_text, run, text};

fn read_key(value: &Value) -> KeyEvaluation {
    KeyEvaluation {
        key: TrackingKey {
            repo_id: int(&value[0]),
            workflow_id: int(&value[1]),
            head_repo_id: int(&value[2]),
            head_branch: text(&value[3]).into(),
        },
        kind: KeyKind::DefaultBranch,
        latest: Arc::new(run()),
        pending: flag(&value[4]),
        last_decisive: maybe_text(&value[5]).map(|name| match name {
            "Success" => RunCategory::Success,
            "Failure" => RunCategory::Failure,
            other => panic!("{other}"),
        }),
        last_decisive_group_run_ids: vec![],
        last_decisive_at: None,
        failing: flag(&value[6]),
    }
}

#[test]
fn 彙總與tooltip相同() {
    let mut differences = Vec::new();
    for line in super::lines("tracking_summary") {
        let keys: Vec<_> = list(&line["keys"]).iter().map(read_key).collect();
        let stale: HashSet<i64> = list(&line["stale"]).iter().map(int).collect();
        let issues = ConnectionIssue(int(&line["issues"]).try_into().unwrap());
        let local = (!line["local"].is_null())
            .then(|| at(&line["local"][0]).to_offset(TimeSpan::from_mins(int(&line["local"][1]))));
        let issue_line = maybe_text(&line["issueLine"]);

        let summary = aggregate(&keys, &stale, issues);

        let written = json!([
            format!("{:?}", summary.state),
            summary.pending_count,
            summary.failing_count,
            summary.stale_repo_count,
            summary.issues.0,
        ]);
        let tooltips = [TraditionalChinese, English].map(|lang| tray_tooltip_in(&summary, local, issue_line, lang));
        compare(&mut differences, &line, "summary", &line["summary"], &written);
        compare(&mut differences, &line, "tooltips", &line["tooltips"], &json!(tooltips));
    }
    super::assert_same("tracking_summary", &differences);
}
