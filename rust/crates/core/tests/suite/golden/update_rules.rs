use iigy_core::github::ApiOutcome;
use iigy_core::models::ReleaseInfo;
use iigy_core::time::TimeSpan;
use iigy_core::updates::SemVersion;
use iigy_core::updates::update_check_rules::{decide, evaluate, is_completed, should_send_etag};
use serde_json::json;

use super::logic_samples::{compare, maybe_int, maybe_owned, maybe_text, now};

const OUTCOMES: [ApiOutcome; 13] = [
    ApiOutcome::Ok,
    ApiOutcome::NotModified,
    ApiOutcome::Unauthorized,
    ApiOutcome::RateLimited,
    ApiOutcome::Forbidden,
    ApiOutcome::NotFound,
    ApiOutcome::Unprocessable,
    ApiOutcome::ServerError,
    ApiOutcome::NetworkError,
    ApiOutcome::RedirectError,
    ApiOutcome::ParseError,
    ApiOutcome::VersionError,
    ApiOutcome::OtherError,
];

#[test]
fn 檢查新版本的判斷相同() {
    let current = SemVersion::try_parse("0.2.0").unwrap();
    let mut differences = Vec::new();
    for line in super::lines("update_rules") {
        if !line["completed"].is_null() {
            let completed: Vec<_> =
                OUTCOMES.into_iter().filter(|o| is_completed(*o)).map(|o| format!("{o:?}")).collect();
            compare(&mut differences, &line, "completed", &line["completed"], &json!(completed));
        } else if !line["due"].is_null() {
            let ago = |name: &str| maybe_int(&line[name]).map(|ticks| now() - TimeSpan::from_ticks(ticks));
            let (last_completed, last_failed) = (ago("lastCompleted"), ago("lastFailed"));
            let due = evaluate(now(), last_completed, last_failed);
            for (what, actual) in [
                ("due", json!(due.due)),
                ("fixedFailed", json!(due.last_failed_utc.map(|at| at.utc_ticks()))),
                ("etag", json!(should_send_etag(last_completed))),
            ] {
                compare(&mut differences, &line, what, &line[what], &actual);
            }
        } else {
            let release = ReleaseInfo { tag_name: maybe_owned(&line["tag"]), html_url: maybe_owned(&line["url"]) };
            let decision = decide(&current, &release, maybe_text(&line["notified"]));
            for (what, actual) in [
                ("kind", json!(format!("{:?}", decision.kind))),
                ("version", json!(decision.notice.as_ref().map(|notice| &notice.version))),
                ("opens", json!(decision.notice.as_ref().map(|notice| notice.url.to_string()))),
            ] {
                compare(&mut differences, &line, what, &line[what], &actual);
            }
        }
    }
    super::assert_same("update_rules", &differences);
}
