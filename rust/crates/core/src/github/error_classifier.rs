//! 依狀態碼、標頭與回應內容的 message 分類錯誤（ErrorClassifier.cs；spec §6.4 錯誤分類表第 1～4 列）。
//! 只用在 api.github.com 的回應；第 5 列（多個 repo 同時 403）由引擎處理。

use super::numbers::{parse_digits, parse_integer};
use super::{ApiOutcome, RateLimitKind, WriteRejectReason};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tuning;

/// 錯誤分類的結果。`wait` 只在限流且算得出等待時間時有值；
/// 次級限流沒有 retry-after 時是 `None`，由引擎的退避等級決定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorClassification {
    pub outcome: ApiOutcome,
    pub limit_kind: Option<RateLimitKind>,
    pub wait: Option<TimeSpan>,
    pub has_retry_after: bool,
    /// 403 屬於 spec §6.4 第 3 列「權限不足」（message 以 Resource not accessible by 開頭）。
    /// 是 `false` 的 Forbidden 是第 4 列「存取被拒」，引擎用它判斷第 5 列（多個 repo 同時 403）。
    pub insufficient_permission: bool,
    /// 寫入被拒的原因；只有 [`classify_write`] 會填，2xx 與 5xx（不是被拒，引擎回結果不確定）是 `None`。
    pub write_rejected: Option<WriteRejectReason>,
}

/// spec §6.4 第 2 列：不分大小寫比對。
const SECONDARY_RATE_LIMIT_TEXT: &str = "secondary rate limit";

/// spec §6.4 第 3 列：以這段文字開頭（spec 沒寫不分大小寫，照字面區分）。
const NOT_ACCESSIBLE_PREFIX: &str = "Resource not accessible by";

const UNAUTHORIZED: i32 = 401;
const FORBIDDEN: i32 = 403;
const NOT_FOUND: i32 = 404;
/// 第二階段 spec §3.3 第 7 列：取消的端點另列 409（spec §3.1）。
const CONFLICT: i32 = 409;
const UNPROCESSABLE: i32 = 422;
const TOO_MANY_REQUESTS: i32 = 429;
const NOT_MODIFIED: i32 = 304;
/// spec §4.1：不存在的版本回 400、已停止支援的版本回 410。
const BAD_REQUEST: i32 = 400;
const GONE: i32 = 410;

const SUCCESS_MIN: i32 = 200;
const SUCCESS_MAX: i32 = 299;
const REDIRECTION_MIN: i32 = 300;
const REDIRECTION_MAX: i32 = 399;
const SERVER_ERROR_MIN: i32 = 500;
const SERVER_ERROR_MAX: i32 = 599;

/// `header`：依名稱（不分大小寫）取標頭的值，沒有回 `None`。
pub fn classify<'a>(
    status_code: i32,
    header: impl Fn(&str) -> Option<&'a str>,
    body_message: Option<&str>,
) -> ErrorClassification {
    match status_code {
        SUCCESS_MIN..=SUCCESS_MAX => simple(ApiOutcome::Ok),
        NOT_MODIFIED => simple(ApiOutcome::NotModified),
        FORBIDDEN | TOO_MANY_REQUESTS => classify_limited_or_forbidden(status_code, header, body_message),
        UNAUTHORIZED => simple(ApiOutcome::Unauthorized),
        NOT_FOUND => simple(ApiOutcome::NotFound),
        UNPROCESSABLE => simple(ApiOutcome::Unprocessable),
        BAD_REQUEST | GONE => simple(ApiOutcome::VersionError),
        SERVER_ERROR_MIN..=SERVER_ERROR_MAX => simple(ApiOutcome::ServerError),
        _ => simple(ApiOutcome::OtherError),
    }
}

/// 寫入回應的分類（第二階段 spec §3.3），依表的順序判斷。限流沿用 [`classify`] 的判斷（spec §6.4 第 1、2 列）；
/// 400／410 不當成 API 版本錯誤、任何 3xx 都是「位置改變」，這兩點和輪詢不同。
pub fn classify_write<'a>(
    status_code: i32,
    header: impl Fn(&str) -> Option<&'a str>,
    body_message: Option<&str>,
) -> ErrorClassification {
    match status_code {
        SUCCESS_MIN..=SUCCESS_MAX => simple(ApiOutcome::Ok),
        FORBIDDEN | TOO_MANY_REQUESTS => {
            // 第 2、4、5 列：先判斷限流，再分權限不足與其他 403（同 spec §6.4 第 1～4 列的順序）。
            let polling = classify_limited_or_forbidden(status_code, header, body_message);
            let reason = if polling.outcome == ApiOutcome::RateLimited {
                WriteRejectReason::RateLimited
            } else if polling.insufficient_permission {
                WriteRejectReason::InsufficientPermission
            } else {
                WriteRejectReason::Forbidden
            };
            ErrorClassification { write_rejected: Some(reason), ..polling }
        }
        UNAUTHORIZED => rejected(ApiOutcome::Unauthorized, WriteRejectReason::Unauthorized),
        NOT_FOUND => rejected(ApiOutcome::NotFound, WriteRejectReason::NotFound),
        CONFLICT => rejected(ApiOutcome::OtherError, WriteRejectReason::Conflict),
        UNPROCESSABLE => rejected(ApiOutcome::Unprocessable, WriteRejectReason::Unprocessable),
        // 第 9 列：寫入回 400／410 不代表版本錯誤，不停止輪詢。
        BAD_REQUEST | GONE => rejected(ApiOutcome::OtherError, WriteRejectReason::Other),
        REDIRECTION_MIN..=REDIRECTION_MAX => rejected(ApiOutcome::OtherError, WriteRejectReason::Moved),
        // 第 11 列：5xx 不是被拒，請求可能已經生效（§3.2），引擎回結果不確定。
        SERVER_ERROR_MIN..=SERVER_ERROR_MAX => simple(ApiOutcome::ServerError),
        _ => rejected(ApiOutcome::OtherError, WriteRejectReason::Other),
    }
}

/// 從 retry-after 標頭取出秒數；不是非負整數就當成沒有（GitHub 文件寫的是秒數）。
pub fn parse_retry_after(value: Option<&str>) -> Option<TimeSpan> {
    parse_digits(value?).map(|seconds| TimeSpan::from_secs(seconds.into()))
}

/// HTTP 的 Date 標頭（RFC 9110 的 IMF-fixdate，例如 `Sat, 24 Oct 2026 02:07:33 GMT`）。
/// 星期與月份的名稱不分大小寫；星期和日期對不上時當成沒有。
pub fn parse_http_date(value: Option<&str>) -> Option<DateTimeOffset> {
    /// 0001-01-01 是星期一。
    const DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTH_NAMES: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

    // 每一欄的寬度固定，之間剛好一個空白。
    let text = value?.trim();
    let [day_name, day, month_name, year, time, "GMT"] = text.split(' ').collect::<Vec<_>>()[..] else { return None };
    let day_name = day_name.strip_suffix(',')?;
    let month = 1 + MONTH_NAMES.iter().position(|name| name.eq_ignore_ascii_case(month_name))?;
    if day.len() != 2 || year.len() != 4 {
        return None;
    }

    let date = DateTimeOffset::parse(&format!("{year}-{month:02}-{day}T{time}Z"))?;
    let days = date.utc_ticks() / TimeSpan::TICKS_PER_DAY;
    let expected = DAY_NAMES[(days % DAY_NAMES.len() as i64) as usize];
    (time.len() == "HH:mm:ss".len() && day_name.eq_ignore_ascii_case(expected)).then_some(date)
}

/// x-ratelimit-reset 的 epoch 秒；超出 `DateTimeOffset` 範圍的值當成沒有。
fn parse_epoch(value: Option<&str>) -> Option<DateTimeOffset> {
    DateTimeOffset::from_unix_seconds(parse_integer(value?)?)
}

fn classify_limited_or_forbidden<'a>(
    status_code: i32,
    header: impl Fn(&str) -> Option<&'a str>,
    body_message: Option<&str>,
) -> ErrorClassification {
    // 第 1 列：有 retry-after 或 x-ratelimit-remaining == 0。
    let retry_after = parse_retry_after(header("retry-after"));
    let exhausted = header("x-ratelimit-remaining").and_then(parse_integer::<i32>) == Some(0);

    if retry_after.is_some() || exhausted {
        return ErrorClassification {
            // 有 retry-after 算次級；只有 remaining=0 算主額度。
            limit_kind: Some(if retry_after.is_some() { RateLimitKind::Secondary } else { RateLimitKind::Primary }),
            wait: Some(limit_wait(retry_after, exhausted, header)),
            has_retry_after: retry_after.is_some(),
            ..simple(ApiOutcome::RateLimited)
        };
    }

    // 第 2 列：429（沒有上述標頭），或 403 的訊息含 secondary rate limit。
    if status_code == TOO_MANY_REQUESTS || body_message.is_some_and(mentions_secondary_limit) {
        return ErrorClassification { limit_kind: Some(RateLimitKind::Secondary), ..simple(ApiOutcome::RateLimited) };
    }

    // 第 3 列在第 4 列之前，否則權限錯誤永遠走不到（spec §6.4）。
    ErrorClassification {
        insufficient_permission: body_message.is_some_and(|message| message.starts_with(NOT_ACCESSIBLE_PREFIX)),
        ..simple(ApiOutcome::Forbidden)
    }
}

fn mentions_secondary_limit(message: &str) -> bool {
    message
        .as_bytes()
        .windows(SECONDARY_RATE_LIMIT_TEXT.len())
        .any(|window| window.eq_ignore_ascii_case(SECONDARY_RATE_LIMIT_TEXT.as_bytes()))
}

/// 兩個標頭都有時取較晚者：max(retry-after, reset − Date + `RATE_LIMIT_RESET_MARGIN`)；
/// 算不出來或 ≤ 0 時用 `MIN_RATE_LIMIT_WAIT`（spec §6.4 第 1 列）。用回應的 Date，不用本機牆鐘（spec §3.1）。
fn limit_wait<'a>(
    retry_after: Option<TimeSpan>,
    exhausted: bool,
    header: impl Fn(&str) -> Option<&'a str>,
) -> TimeSpan {
    let primary = || {
        let reset = parse_epoch(header("x-ratelimit-reset"))?;
        let date = parse_http_date(header("date"))?;
        Some(reset - date + tuning::RATE_LIMIT_RESET_MARGIN)
    };
    let primary = if exhausted { primary() } else { None };
    let wait = retry_after.max(primary).unwrap_or(TimeSpan::ZERO);
    if wait > TimeSpan::ZERO { wait } else { tuning::MIN_RATE_LIMIT_WAIT }
}

fn simple(outcome: ApiOutcome) -> ErrorClassification {
    ErrorClassification {
        outcome,
        limit_kind: None,
        wait: None,
        has_retry_after: false,
        insufficient_permission: false,
        write_rejected: None,
    }
}

fn rejected(outcome: ApiOutcome, reason: WriteRejectReason) -> ErrorClassification {
    ErrorClassification { write_rejected: Some(reason), ..simple(outcome) }
}
