use iigy_core::github::error_classifier::{ErrorClassification, classify, classify_write};
use iigy_core::github::{ApiOutcome, RateLimitKind, WriteRejectReason};
use iigy_core::time::TimeSpan;
use iigy_core::tuning;

use super::DATE;

/// [`DATE`] 的 epoch 秒。
const DATE_EPOCH: i64 = 1_792_807_653;

type Pairs<'a> = [(&'a str, Option<&'a str>)];

fn headers<'a>(pairs: &'a Pairs<'a>) -> impl Fn(&str) -> Option<&'a str> {
    move |name| pairs.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).and_then(|(_, value)| *value)
}

fn classification(outcome: ApiOutcome) -> ErrorClassification {
    ErrorClassification {
        outcome,
        limit_kind: None,
        wait: None,
        has_retry_after: false,
        insufficient_permission: false,
        write_rejected: None,
    }
}

fn limited(kind: RateLimitKind, wait: Option<TimeSpan>, has_retry_after: bool) -> ErrorClassification {
    ErrorClassification { limit_kind: Some(kind), wait, has_retry_after, ..classification(ApiOutcome::RateLimited) }
}

fn seconds(value: i64) -> Option<TimeSpan> {
    Some(TimeSpan::from_secs(value))
}

#[test]
fn retry_after與remaining為0取較晚() {
    for (status, retry_after, reset_after_date, expected) in
        [(403, "30", 120, 125), (403, "300", 120, 300), (429, "30", 120, 125), (429, "125", 120, 125)]
    {
        let reset = (DATE_EPOCH + reset_after_date).to_string();
        let pairs = [
            ("retry-after", Some(retry_after)),
            ("x-ratelimit-remaining", Some("0")),
            ("x-ratelimit-reset", Some(reset.as_str())),
            ("date", Some(DATE)),
        ];

        // 有 retry-after 就算次級限流；等待取 max(retry-after, reset − Date + 5 秒)。
        assert_eq!(limited(RateLimitKind::Secondary, seconds(expected), true), classify(status, headers(&pairs), None));
    }
}

/// remaining=0，reset 是 Date 之後 `reset_after_date` 秒。
fn exhausted(status: i32, reset_after_date: i64, message: Option<&str>) -> ErrorClassification {
    let reset = (DATE_EPOCH + reset_after_date).to_string();
    let pairs =
        [("x-ratelimit-remaining", Some("0")), ("x-ratelimit-reset", Some(reset.as_str())), ("date", Some(DATE))];
    classify(status, headers(&pairs), message)
}

#[test]
fn 只有remaining為0算主額度且等到reset減Date加5秒() {
    for status in [403, 429] {
        assert_eq!(
            limited(RateLimitKind::Primary, seconds(105), false),
            exhausted(status, 100, Some("API rate limit exceeded for user ID 1001."))
        );
    }
}

#[test]
fn reset已過去時等60秒() {
    for reset_after_date in [-30, -5] {
        assert_eq!(
            limited(RateLimitKind::Primary, Some(tuning::MIN_RATE_LIMIT_WAIT), false),
            exhausted(403, reset_after_date, None)
        );
    }
}

#[test]
fn reset剛過去但加上緩衝仍為正時照公式算() {
    // reset − Date = −4 秒，加上 5 秒緩衝後是 1 秒，> 0 所以不改用 60 秒（spec §6.4 第 1 列字面）。
    assert_eq!(seconds(1), exhausted(403, -4, None).wait);
}

#[test]
fn 主額度缺少Date或reset時等60秒() {
    for (date, reset) in [
        (None, Some("0")),
        (Some("not a date"), Some("0")),
        (Some(DATE), None),
        (Some(DATE), Some("soon")),
        (Some(DATE), Some("99999999999999")),
    ] {
        let pairs = [("x-ratelimit-remaining", Some("0")), ("x-ratelimit-reset", reset), ("date", date)];

        assert_eq!(
            limited(RateLimitKind::Primary, Some(tuning::MIN_RATE_LIMIT_WAIT), false),
            classify(403, headers(&pairs), None)
        );
    }
}

#[test]
fn 只有retry_after算次級並依秒數等待() {
    for (retry_after, expected) in [("30", 30), ("0", 60)] {
        let pairs = [("retry-after", Some(retry_after)), ("x-ratelimit-remaining", Some("4000")), ("date", Some(DATE))];

        assert_eq!(limited(RateLimitKind::Secondary, seconds(expected), true), classify(403, headers(&pairs), None));
    }
}

#[test]
fn 無法解析的retry_after當成沒有() {
    for retry_after in ["soon", "-5", ""] {
        let pairs = [("retry-after", Some(retry_after)), ("x-ratelimit-remaining", Some("10"))];

        assert_eq!(classification(ApiOutcome::Forbidden), classify(403, headers(&pairs), None), "{retry_after}");
    }
}

#[test]
fn _429沒有header算次級() {
    // 沒有 retry-after：等待時間交給引擎的次級退避等級決定。
    assert_eq!(limited(RateLimitKind::Secondary, None, false), classify(429, headers(&[]), None));
}

#[test]
fn 訊息含secondary_rate_limit算次級() {
    for message in [
        "You have exceeded a secondary rate limit. Please wait a few minutes before you try again.",
        "SECONDARY RATE LIMIT triggered",
        "You have exceeded a Secondary Rate Limit for this test fixture.",
    ] {
        let pairs = [("x-ratelimit-remaining", Some("4000"))];

        assert_eq!(
            limited(RateLimitKind::Secondary, None, false),
            classify(403, headers(&pairs), Some(message)),
            "{message}"
        );
    }
}

#[test]
fn Resource_not_accessible算權限不足() {
    for message in ["Resource not accessible by personal access token", "Resource not accessible by integration"] {
        let pairs = [("x-accepted-github-permissions", Some("pull_requests=read"))];

        assert_eq!(
            ErrorClassification { insufficient_permission: true, ..classification(ApiOutcome::Forbidden) },
            classify(403, headers(&pairs), Some(message))
        );
    }
}

#[test]
fn 其他403算存取被拒() {
    for message in [
        Some(
            "Although you appear to have the correct authorization credentials, the organization has enabled OAuth App access restrictions.",
        ),
        Some(""),
        None,
    ] {
        let pairs = [("x-ratelimit-remaining", Some("4000"))];

        assert_eq!(classification(ApiOutcome::Forbidden), classify(403, headers(&pairs), message));
    }
}

#[test]
fn 權限不足的訊息比對開頭且區分大小寫() {
    // spec §6.4 第 3 列寫「以 Resource not accessible by 開頭」，只有第 2 列註明不分大小寫。
    for message in ["resource not accessible by integration", " Resource not accessible by integration"] {
        assert_eq!(classification(ApiOutcome::Forbidden), classify(403, headers(&[]), Some(message)), "{message}");
    }
}

#[test]
fn 限流header優先於訊息判斷() {
    assert_eq!(
        limited(RateLimitKind::Secondary, seconds(45), true),
        classify(403, headers(&[("retry-after", Some("45"))]), Some("Resource not accessible by integration"))
    );
}

#[test]
fn _401() {
    assert_eq!(
        classification(ApiOutcome::Unauthorized),
        classify(401, headers(&[("x-ratelimit-remaining", Some("0"))]), Some("Bad credentials"))
    );
}

#[test]
fn _404() {
    assert_eq!(classification(ApiOutcome::NotFound), classify(404, headers(&[]), Some("Not Found")));
}

#[test]
fn _422() {
    assert_eq!(classification(ApiOutcome::Unprocessable), classify(422, headers(&[]), Some("Validation Failed")));
}

#[test]
fn _5xx() {
    for status in [500, 502, 503, 504, 599] {
        assert_eq!(
            classification(ApiOutcome::ServerError),
            classify(status, headers(&[("retry-after", Some("30"))]), None)
        );
    }
}

#[test]
fn _400與410算版本錯誤() {
    for status in [400, 410] {
        assert_eq!(
            classification(ApiOutcome::VersionError),
            classify(status, headers(&[]), Some("Unsupported 'X-GitHub-Api-Version'"))
        );
    }
}

#[test]
fn 其他狀態碼算其他錯誤() {
    for status in [405, 409, 451, 302, 100] {
        assert_eq!(
            classification(ApiOutcome::OtherError),
            classify(status, headers(&[("retry-after", Some("30"))]), None)
        );
    }
}

#[test]
fn 成功與304不算錯誤() {
    for (status, expected) in [(200, ApiOutcome::Ok), (204, ApiOutcome::Ok), (304, ApiOutcome::NotModified)] {
        assert_eq!(classification(expected), classify(status, headers(&[("x-ratelimit-remaining", Some("0"))]), None));
    }
}

/// 第二階段 spec §3.3 的每一列；retry-after／remaining 為 `None` 表示沒有這個標頭。
#[test]
fn ClassifyWrite的每一列() {
    use ApiOutcome as O;
    use WriteRejectReason as R;
    const PAT: &str = "Resource not accessible by personal access token";
    const APP: &str = "Resource not accessible by integration";
    const VERSION: &str = "Unsupported 'X-GitHub-Api-Version'";

    for (status, retry_after, remaining, message, outcome, reason) in [
        // 第 1 列：2xx。
        (200, None, None, None, O::Ok, None),
        (201, None, Some("0"), None, O::Ok, None),
        (202, None, None, None, O::Ok, None),
        (204, None, None, None, O::Ok, None),
        // 第 2 列：限流，同 P1 §6.4 第 1、2 列。
        (403, Some("30"), None, None, O::RateLimited, Some(R::RateLimited)),
        (403, None, Some("0"), None, O::RateLimited, Some(R::RateLimited)),
        (429, None, None, None, O::RateLimited, Some(R::RateLimited)),
        (
            403,
            None,
            Some("4000"),
            Some("You have exceeded a secondary rate limit."),
            O::RateLimited,
            Some(R::RateLimited),
        ),
        (403, Some("45"), None, Some(APP), O::RateLimited, Some(R::RateLimited)),
        // 第 3 列：401（remaining=0 也不算限流，同 classify）。
        (401, None, Some("0"), Some("Bad credentials"), O::Unauthorized, Some(R::Unauthorized)),
        // 第 4、5 列：403 權限不足／其他 403。
        (403, None, Some("4000"), Some(PAT), O::Forbidden, Some(R::InsufficientPermission)),
        (403, None, Some("4000"), Some(APP), O::Forbidden, Some(R::InsufficientPermission)),
        (403, None, Some("4000"), Some("resource not accessible by integration"), O::Forbidden, Some(R::Forbidden)),
        (403, None, Some("4000"), Some("Must have admin rights to Repository."), O::Forbidden, Some(R::Forbidden)),
        (403, None, None, None, O::Forbidden, Some(R::Forbidden)),
        // 第 6～8 列。
        (404, None, None, Some("Not Found"), O::NotFound, Some(R::NotFound)),
        (
            409,
            Some("30"),
            None,
            Some("Cannot cancel a workflow run that is completed."),
            O::OtherError,
            Some(R::Conflict),
        ),
        (422, None, None, Some("Unable to retry this workflow run."), O::Unprocessable, Some(R::Unprocessable)),
        // 第 9 列：400、410 不當成 API 版本錯誤。
        (400, None, None, Some(VERSION), O::OtherError, Some(R::Other)),
        (410, None, None, Some(VERSION), O::OtherError, Some(R::Other)),
        // 第 10 列：任何 3xx。
        (300, None, None, None, O::OtherError, Some(R::Moved)),
        (301, None, None, None, O::OtherError, Some(R::Moved)),
        (302, None, None, None, O::OtherError, Some(R::Moved)),
        (304, None, None, None, O::OtherError, Some(R::Moved)),
        (307, None, None, None, O::OtherError, Some(R::Moved)),
        (308, None, None, None, O::OtherError, Some(R::Moved)),
        // 第 11 列：5xx 可能已經生效，不是被拒（引擎回結果不確定）；其他狀態碼是被拒：其他。
        (500, Some("30"), None, None, O::ServerError, None),
        (502, None, None, None, O::ServerError, None),
        (503, None, None, None, O::ServerError, None),
        (504, None, None, None, O::ServerError, None),
        (599, None, None, None, O::ServerError, None),
        (405, None, None, None, O::OtherError, Some(R::Other)),
        (451, None, None, None, O::OtherError, Some(R::Other)),
        (100, None, None, None, O::OtherError, Some(R::Other)),
        (600, None, None, None, O::OtherError, Some(R::Other)),
    ] {
        let pairs = [("retry-after", retry_after), ("x-ratelimit-remaining", remaining)];

        let result = classify_write(status, headers(&pairs), message);

        assert_eq!(outcome, result.outcome, "{status} {message:?}");
        assert_eq!(reason, result.write_rejected, "{status} {message:?}");
        assert_eq!(reason == Some(R::InsufficientPermission), result.insufficient_permission, "{status} {message:?}");
    }
}

#[test]
fn ClassifyWrite的限流等待時間同Classify() {
    let reset = (DATE_EPOCH + 120).to_string();
    let pairs = [
        ("retry-after", Some("30")),
        ("x-ratelimit-remaining", Some("0")),
        ("x-ratelimit-reset", Some(reset.as_str())),
        ("date", Some(DATE)),
    ];

    let write = classify_write(403, headers(&pairs), None);

    assert_eq!(
        ErrorClassification {
            write_rejected: Some(WriteRejectReason::RateLimited),
            ..classify(403, headers(&pairs), None)
        },
        write
    );
    assert_eq!(seconds(125), write.wait);
}

#[test]
fn Classify本身不帶WriteRejected() {
    for (status, message) in
        [(403, Some("Resource not accessible by integration")), (404, None), (400, None), (409, None)]
    {
        assert_eq!(None, classify(status, headers(&[]), message).write_rejected);
    }
}
