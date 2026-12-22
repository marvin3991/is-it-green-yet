//! 檢查新版本的純函式（Updates/UpdateCheckRules.cs）：到期判斷、結果分類、要不要帶 ETag、要不要通知。
//! 不連網，時間由呼叫端傳入。

use super::SemVersion;
use crate::display::web_links;
use crate::github::ApiOutcome;
use crate::models::ReleaseInfo;
use crate::notifications::UpdateNotice;
use crate::time::DateTimeOffset;
use crate::tuning;
use crate::uri::Uri;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateDecisionKind {
    NoUpdate,
    AlreadyNotified,
    BadTag,
    BadUrl,
    Notify,
}

/// `notice` 只有 `Notify` 時有值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateDecision {
    pub kind: UpdateDecisionKind,
    pub notice: Option<UpdateNotice>,
}

/// `last_failed_utc`：修正後的上次失敗時間，呼叫端存回去。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpdateDue {
    pub due: bool,
    pub last_failed_utc: Option<DateTimeOffset>,
}

/// 到期判斷，只看 UTC 牆上時間（電腦會睡眠，不用計時器累計）。
/// 失敗後 `UPDATE_CHECK_RETRY_FLOOR` 內一律不到期，優先於其他條件；
/// 否則從沒檢查過、上次檢查在未來（時鐘被調回）、或距離上次完成滿 `UPDATE_CHECK_INTERVAL` 就到期。
///
/// 失敗時間在未來時夾到現在：時鐘被調回之後，要從現在起再等滿下限，不會無限期等下去。
pub fn evaluate(
    now_utc: DateTimeOffset,
    last_completed_utc: Option<DateTimeOffset>,
    last_failed_utc: Option<DateTimeOffset>,
) -> UpdateDue {
    if let Some(failed) = last_failed_utc {
        if failed > now_utc {
            return UpdateDue { due: false, last_failed_utc: Some(now_utc) };
        }
        if now_utc - failed < tuning::UPDATE_CHECK_RETRY_FLOOR {
            return UpdateDue { due: false, last_failed_utc };
        }
    }

    let due = last_completed_utc.is_none_or(|last| last > now_utc || now_utc - last >= tuning::UPDATE_CHECK_INTERVAL);
    UpdateDue { due, last_failed_utc }
}

/// 只有 200、304、404 算完成，會更新上次檢查時間；其他結果都算失敗。
pub fn is_completed(outcome: ApiOutcome) -> bool {
    matches!(outcome, ApiOutcome::Ok | ApiOutcome::NotModified | ApiOutcome::NotFound)
}

/// 沒有上次檢查時間就不帶 ETag：settings.json 重置而 cache.db 還在時，304 沒有內容，新版本會被蓋住。
pub fn should_send_etag(last_completed_utc: Option<DateTimeOffset>) -> bool {
    last_completed_utc.is_some()
}

/// 200 的內容要不要通知。依序判斷：tag 解析不了或缺少、不比目前版本新、不比已通知版本新、網址不允許或缺少，都不通知。
///
/// 不比已通知版本新：最新的 release 被撤下時，/releases/latest 會回到較舊的版本，而同一個版本只通知一次。
/// 設定檔只記一個版本，分不出那個較舊的版本通知過沒有，所以沒通知過的也不通知（使用者已經知道有更新的版本）。
///
/// `last_notified_version`：已通知版本（[`SemVersion`] 的 `Display`）；解析不了時當成沒通知過。
pub fn decide(current: &SemVersion, release: &ReleaseInfo, last_notified_version: Option<&str>) -> UpdateDecision {
    let no_notice = |kind| UpdateDecision { kind, notice: None };

    let Some(latest) = release.tag_name.as_deref().and_then(SemVersion::try_parse_tag) else {
        return no_notice(UpdateDecisionKind::BadTag);
    };
    if latest <= *current {
        return no_notice(UpdateDecisionKind::NoUpdate);
    }
    if last_notified_version.and_then(SemVersion::try_parse).is_some_and(|notified| notified >= latest) {
        return no_notice(UpdateDecisionKind::AlreadyNotified);
    }

    match release.html_url.as_deref().and_then(Uri::parse).filter(web_links::is_allowed) {
        Some(url) => UpdateDecision {
            kind: UpdateDecisionKind::Notify,
            notice: Some(UpdateNotice { version: latest.to_string(), url }),
        },
        None => no_notice(UpdateDecisionKind::BadUrl),
    }
}
