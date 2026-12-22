//! Updates/UpdateCheckRulesTests.cs。

use iigy_core::github::ApiOutcome;
use iigy_core::models::ReleaseInfo;
use iigy_core::notifications::UpdateNotice;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::updates::update_check_rules::{decide, evaluate, is_completed, should_send_etag};
use iigy_core::updates::{SemVersion, UpdateDecision, UpdateDecisionKind, UpdateDue};
use iigy_core::uri::Uri;

const RELEASE_URL: &str = "https://github.com/marvin3991/is-it-green-yet/releases/tag/v0.3.0";

// 刻意寫字面值，不用 tuning：這兩個數字是需求。
const THREE_DAYS: TimeSpan = TimeSpan::from_days(3);
const ONE_HOUR: TimeSpan = TimeSpan::from_hours(1);
const ONE_SECOND: TimeSpan = TimeSpan::from_secs(1);

fn now() -> DateTimeOffset {
    DateTimeOffset::new((2026, 11, 4), (12, 0, 0), TimeSpan::ZERO)
}

fn decide_with(current: &str, tag: Option<&str>, html_url: Option<&str>, notified: Option<&str>) -> UpdateDecision {
    let current = SemVersion::try_parse(current).expect("valid version");
    let release = ReleaseInfo { tag_name: tag.map(str::to_owned), html_url: html_url.map(str::to_owned) };
    decide(&current, &release, notified)
}

fn no_notice(kind: UpdateDecisionKind) -> UpdateDecision {
    UpdateDecision { kind, notice: None }
}

// ── 到期 ──

#[test]
fn 從沒檢查過就到期() {
    assert_eq!(UpdateDue { due: true, last_failed_utc: None }, evaluate(now(), None, None));
}

#[test]
fn 未滿3天不到期() {
    assert!(!evaluate(now(), Some(now() - THREE_DAYS + ONE_SECOND), None).due);
}

#[test]
fn 剛好滿3天到期() {
    assert!(evaluate(now(), Some(now() - THREE_DAYS), None).due);
}

#[test]
fn 上次檢查在未來視為到期() {
    assert!(evaluate(now(), Some(now() + ONE_SECOND), None).due);
}

#[test]
fn 失敗未滿1小時不到期() {
    let failed = Some(now() - ONE_HOUR + ONE_SECOND);

    assert_eq!(UpdateDue { due: false, last_failed_utc: failed }, evaluate(now(), None, failed));
}

#[test]
fn 失敗剛好滿1小時到期() {
    let failed = Some(now() - ONE_HOUR);

    assert_eq!(UpdateDue { due: true, last_failed_utc: failed }, evaluate(now(), None, failed));
}

#[test]
fn 失敗滿1小時但上次檢查未滿3天仍不到期() {
    assert!(!evaluate(now(), Some(now() - THREE_DAYS + ONE_SECOND), Some(now() - ONE_HOUR)).due);
}

#[test]
fn 失敗冷卻優先於未來的上次檢查() {
    assert!(!evaluate(now(), Some(now() + ONE_HOUR), Some(now() - ONE_SECOND)).due);
}

#[test]
fn 失敗時間在未來時不到期並夾到現在() {
    let due = evaluate(now(), None, Some(now() + ONE_SECOND));

    assert_eq!(UpdateDue { due: false, last_failed_utc: Some(now()) }, due);
}

// ── 完成分類與 ETag ──

#[test]
fn 只有200與304與404算完成() {
    for (outcome, completed) in [
        (ApiOutcome::Ok, true),
        (ApiOutcome::NotModified, true),
        (ApiOutcome::Unauthorized, false),
        (ApiOutcome::RateLimited, false),
        (ApiOutcome::Forbidden, false),
        (ApiOutcome::NotFound, true),
        (ApiOutcome::Unprocessable, false),
        (ApiOutcome::ServerError, false),
        (ApiOutcome::NetworkError, false),
        (ApiOutcome::RedirectError, false),
        (ApiOutcome::ParseError, false),
        (ApiOutcome::VersionError, false),
        (ApiOutcome::OtherError, false),
    ] {
        assert_eq!(completed, is_completed(outcome), "{outcome:?}");
    }
}

#[test]
fn 沒有上次檢查時間不送ETag() {
    assert!(!should_send_etag(None));
    assert!(should_send_etag(Some(now())));
}

// ── 是否通知 ──

#[test]
fn 決定通知的各種情況() {
    for (current, tag, notify) in [
        ("0.2.0", "v0.3.0", true),
        ("1.9.0", "v1.10.0", true),
        ("0.2.0", "v0.2.0", false),
        ("0.2.0", "v0.1.0", false),
        ("1.10.0", "v1.9.0", false),
        ("0.3.0-beta.1", "v0.3.0", true),
        ("0.3.0-beta.1", "v0.3.0-beta.2", true),
        ("0.3.0-beta.2", "v0.3.0-beta.1", false),
        ("0.3.0", "v0.3.0-rc.1", false),
        ("0.3.0-beta.1", "v0.3.0-beta.1+abc", false),
    ] {
        let decision = decide_with(current, Some(tag), Some(RELEASE_URL), None);

        let expected = if notify { UpdateDecisionKind::Notify } else { UpdateDecisionKind::NoUpdate };
        assert_eq!(expected, decision.kind, "{current} {tag}");
        assert_eq!(notify, decision.notice.is_some());
    }
}

#[test]
fn 新版的通知帶html_url與不含v和build的版本() {
    let decision = decide_with("0.2.0", Some("v0.3.0+abc"), Some(RELEASE_URL), None);

    let expected = UpdateNotice { version: "0.3.0".into(), url: Uri::parse(RELEASE_URL).unwrap() };
    assert_eq!(Some(expected), decision.notice);
}

#[test]
fn 已通知過的版本不再通知() {
    let decision = decide_with("0.2.0", Some("v0.3.0"), Some(RELEASE_URL), Some("0.3.0"));

    assert_eq!(no_notice(UpdateDecisionKind::AlreadyNotified), decision);
}

#[test]
fn 已通知但有更新的版本照樣通知() {
    let decision = decide_with("0.2.0", Some("v0.4.0"), Some(RELEASE_URL), Some("0.3.0"));

    assert_eq!(UpdateDecisionKind::Notify, decision.kind);
    assert_eq!("0.4.0", decision.notice.unwrap().version);
}

#[test]
fn 已通知的版本比最新版新時_回退到的較舊版本不再通知() {
    let decision = decide_with("0.2.0", Some("v0.3.0"), Some(RELEASE_URL), Some("0.4.0"));

    assert_eq!(no_notice(UpdateDecisionKind::AlreadyNotified), decision);
}

#[test]
fn 已通知版本解析不了當成沒通知過() {
    for stored in ["", "   ", "garbage", "v0.3.0"] {
        let decision = decide_with("0.2.0", Some("v0.3.0"), Some(RELEASE_URL), Some(stored));

        assert_eq!(UpdateDecisionKind::Notify, decision.kind, "{stored:?}");
    }
}

#[test]
fn tag解析不了或缺少是BadTag() {
    for tag in [None, Some(""), Some("latest"), Some("V0.3.0")] {
        let decision = decide_with("0.2.0", tag, Some(RELEASE_URL), None);

        assert_eq!(no_notice(UpdateDecisionKind::BadTag), decision, "{tag:?}");
    }
}

#[test]
fn html_url不允許不通知() {
    for html_url in [
        None,
        Some(""),
        Some("not a url"),
        Some("http://github.com/marvin3991/is-it-green-yet/releases/tag/v0.3.0"),
        Some("https://github.com.evil.example/marvin3991/is-it-green-yet/releases/tag/v0.3.0"),
        Some("https://evil@github.com/marvin3991/is-it-green-yet/releases/tag/v0.3.0"),
        Some("https://github.com:8443/marvin3991/is-it-green-yet/releases/tag/v0.3.0"),
    ] {
        let decision = decide_with("0.2.0", Some("v0.3.0"), html_url, None);

        assert_eq!(no_notice(UpdateDecisionKind::BadUrl), decision, "{html_url:?}");
    }
}

#[test]
fn 排在網址之前的判斷不看html_url() {
    for (tag, notified, expected) in [
        ("latest", None, UpdateDecisionKind::BadTag),
        ("v0.2.0", None, UpdateDecisionKind::NoUpdate),
        ("v0.3.0", Some("0.3.0"), UpdateDecisionKind::AlreadyNotified),
    ] {
        let decision = decide_with("0.2.0", Some(tag), Some("http://evil.example/"), notified);

        assert_eq!(expected, decision.kind, "{tag}");
    }
}
