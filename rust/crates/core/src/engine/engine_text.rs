//! 引擎產生的畫面文字（EngineText.cs）。spec 有原文的照原文（§10.2 橫幅、§7.4 tooltip、§5.4、§4.2 E7、§10.9）；
//! spec 沒有給文字的（例如 job 清單拿不到）用最短的說明，並在註解標明。
//!
//! 畫面文字一律明確傳入語言（引擎用自己設定裡的語言），字串在 `localization::TextTable`。
//! 只寫進 error.log 的除錯文字（名稱以 `_log` 結尾）維持中文、不翻。

use super::PollTarget;
use crate::github::WriteAction;
use crate::is_blank;
use crate::localization::{self, AppLanguage, format, of, plural};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tuning;

/// tooltip 原因行的分隔，同 tooltip 第二行（spec §7.4）。
pub const SEPARATOR: &str = " · ";

/// 連線層錯誤沒有狀態碼（`GitHubClient` 記 0）。
const NO_STATUS_CODE: i32 = 0;

/// 橫幅與 tooltip 裡的時間（spec §10.2 範例 `10:45`）；`local` 已經換成本地時區。
pub fn short_time(local: DateTimeOffset) -> String {
    local.hour_minute()
}

/// 離線橫幅的「最後更新」（spec §10.2 範例 `10:07:33`）；`local` 已經換成本地時區。
pub fn long_time(local: DateTimeOffset) -> String {
    let at = local.civil();
    std::format!("{:02}:{:02}:{:02}", at.hour, at.minute, at.second)
}

// ── 橫幅（spec §10.2）─────────────────────────────────────────────
pub fn unauthorized(language: AppLanguage) -> &'static str {
    of(language).banner_unauthorized
}

pub fn unauthorized_from_environment(language: AppLanguage) -> &'static str {
    of(language).common_unauthorized_from_environment
}

pub fn version_error(language: AppLanguage) -> &'static str {
    of(language).banner_version_error
}

pub fn deprecated(language: AppLanguage) -> &'static str {
    of(language).banner_deprecated
}

pub fn unexpected_error(language: AppLanguage) -> &'static str {
    of(language).common_unexpected_error
}

// ── tooltip 原因行（spec §7.4）────────────────────────────────────
pub fn tray_unauthorized(language: AppLanguage) -> &'static str {
    of(language).tray_issue_unauthorized
}

pub fn tray_offline(language: AppLanguage) -> &'static str {
    of(language).tray_issue_offline
}

/// spec §7.4 沒有列這兩種的原因文字，沿用橫幅的說法（英文的 5xx 縮短成 GitHub errors，見英文的字串表）。
pub fn tray_server_errors(language: AppLanguage) -> &'static str {
    of(language).tray_issue_server_errors
}

pub fn tray_version_error(language: AppLanguage) -> &'static str {
    of(language).tray_issue_version_error
}

// ── repo 的問題標示 ────────────────────────────────────────────────
/// 同一個 repo 有多個問題時，problem_note 的分隔。
pub fn problem_separator(language: AppLanguage) -> &'static str {
    of(language).problem_separator
}

/// spec §5.4 表格最後一列。
pub fn actions_not_found(language: AppLanguage) -> &'static str {
    of(language).problem_actions_not_found
}

/// spec §4.2 E7。
pub fn pull_requests_unavailable(language: AppLanguage) -> &'static str {
    of(language).problem_pull_requests_unavailable
}

// ── 使用者操作 ────────────────────────────────────────────────────
/// spec §10.9 第 4 點。
pub fn no_failed_jobs(language: AppLanguage) -> &'static str {
    of(language).action_no_failed_jobs
}

/// spec 沒有給文字：未登入時不送任何 API（spec §13.2）。
pub fn not_logged_in(language: AppLanguage) -> &'static str {
    of(language).action_not_logged_in
}

/// spec 沒有給文字。
pub fn repo_unknown(language: AppLanguage) -> &'static str {
    of(language).action_repo_unknown
}

/// spec §4.4：X-OAuth-Scopes 有值但不含 repo。
pub fn scopes_without_repo(language: AppLanguage) -> &'static str {
    of(language).action_scopes_without_repo
}

pub fn primary_limit(time: &str, language: AppLanguage) -> String {
    format(of(language).banner_primary_limit, &[time])
}

pub fn secondary_limit_with_retry_after(time: &str, language: AppLanguage) -> String {
    format(of(language).banner_secondary_retry_after, &[time])
}

/// 第 SecondaryBackoffPersistentLevel 次起主畫面顯示「持續被限流」（spec §6.4）。
pub fn secondary_limit_without_retry_after(level: i32, persistent: bool, time: &str, language: AppLanguage) -> String {
    let text = of(language);
    format(
        if persistent { text.banner_secondary_persistent } else { text.banner_secondary },
        &[&level.to_string(), time],
    )
}

/// §6.4 第 5 列的全域暫停：沒有退避等級，沿用次級限流沒有 retry-after 時的說法。
pub fn forbidden_burst(time: &str, language: AppLanguage) -> String {
    format(of(language).banner_forbidden_burst, &[time])
}

/// 寫進 error.log 的除錯文字（不翻）。
pub fn forbidden_burst_log() -> String {
    std::format!(
        "{} 秒內有 {} 個以上不同 repo 回傳無法分類的 403，可能是沒寫明的次級限流，全域暫停 {} 秒（Q23）。",
        whole_seconds(tuning::FORBIDDEN_BURST_WINDOW),
        tuning::FORBIDDEN_BURST_REPOS,
        whole_seconds(tuning::MIN_RATE_LIMIT_WAIT)
    )
}

/// 寫進 error.log 的除錯文字（不翻）：回應要求的暫停超過上限，留下原本的秒數方便查 header 為什麼異常。
pub fn rate_limit_wait_capped_log(requested: TimeSpan, reason: &str) -> String {
    std::format!(
        "回應要求暫停 {} 秒（{reason}），超過上限 {} 秒，改用上限；到期後會再送一個請求。",
        whole_seconds(requested),
        whole_seconds(tuning::MAX_RATE_LIMIT_WAIT)
    )
}

/// 寫進 error.log 的除錯文字（不翻）：刪掉持續損毀的資料庫之前留下大小與備份份數，不寫檔案內容。
pub fn database_discarded_log(size_bytes: u64, numbered_backups: usize) -> String {
    std::format!(
        "持續損毀的重試：這份是這次執行自己建的、之後沒有設過靜音或強制納入，也讀不到 repo_overrides 的資料列，直接刪除不留檔。\
         大小 {size_bytes} bytes，磁碟上有 {numbered_backups} 份編號備份。"
    )
}

pub fn offline(last_updated: Option<&str>, language: AppLanguage) -> String {
    format(of(language).banner_offline, &[&updated_text(last_updated, language)])
}

pub fn server_errors(last_updated: Option<&str>, language: AppLanguage) -> String {
    format(of(language).banner_server_errors, &[&updated_text(last_updated, language)])
}

pub fn tray_rate_limited(time: &str, language: AppLanguage) -> String {
    format(of(language).tray_issue_rate_limited, &[time])
}

pub fn stale_repos(count: i32, language: AppLanguage) -> String {
    let text = of(language);
    plural(count.into(), text.stale_repos_one, text.stale_repos_other, &[])
}

/// §6.4 第 3、4 列：權限不足標示缺的權限，存取被拒附上 message 原文。
pub fn forbidden(
    insufficient_permission: bool,
    accepted_permissions: Option<&str>,
    accepted_oauth_scopes: Option<&str>,
    message: Option<&str>,
    language: AppLanguage,
) -> String {
    let text = of(language);
    let given = |value: Option<&str>| value.filter(|value| !is_blank(value)).map(str::to_owned);
    if insufficient_permission {
        return match given(accepted_permissions).or_else(|| given(accepted_oauth_scopes)) {
            Some(needed) => format(text.problem_insufficient_permission_needs, &[&needed]),
            None => text.problem_insufficient_permission.to_owned(),
        };
    }

    match given(message) {
        Some(message) => format(text.problem_access_denied_message, &[&message]),
        None => text.problem_access_denied.to_owned(),
    }
}

/// spec §10.9 第 3 點：「=== job 名稱（結論）===」。
pub fn job_header(name: &str, conclusion: &str, language: AppLanguage) -> String {
    format(of(language).action_job_header, &[name, conclusion])
}

/// spec §4.2 E9；連線失敗沒有狀態碼，改寫「連線失敗」。
pub fn log_unavailable(status_code: i32, language: AppLanguage) -> String {
    format(of(language).action_log_unavailable, &[&status_text(status_code, language)])
}

/// spec 沒有給文字（E8 失敗）。
pub fn jobs_unavailable(status_code: i32, language: AppLanguage) -> String {
    format(of(language).action_jobs_unavailable, &[&status_text(status_code, language)])
}

/// spec 沒有給文字。
pub fn copied(copied: i32, failed: i32, language: AppLanguage) -> String {
    let text = of(language);
    let done = plural(copied.into(), text.action_copied_one, text.action_copied_other, &[]);
    if failed == 0 { done } else { done + &format(text.action_copied_missing, &[&failed.to_string()]) }
}

/// spec 沒有給文字：限流期間不送使用者操作的請求。
pub fn paused(time: &str, language: AppLanguage) -> String {
    format(of(language).action_paused, &[time])
}

/// spec §11.2 / §5.4：「看得到 N 個 repo（其中私有 M 個）」。
pub fn visible_repos(visible: i32, private_repos: i32, language: AppLanguage) -> String {
    let text = of(language);
    let private_repos = private_repos.to_string();
    plural(visible.into(), text.action_visible_repos_one, text.action_visible_repos_other, &[&private_repos])
}

/// spec 沒有給文字（檢查連線失敗）。
pub fn connection_failed(status_code: i32, language: AppLanguage) -> String {
    format(of(language).action_connection_failed, &[&status_text(status_code, language)])
}

/// spec 沒有給文字（檢查連線時 repo 清單拿不到）。
pub fn repos_unavailable(status_code: i32, language: AppLanguage) -> String {
    format(of(language).action_repos_unavailable, &[&status_text(status_code, language)])
}

/// 寫進 error.log 的除錯文字（不翻）。
pub fn target_error_log(target: &PollTarget, outcome: &str, status_code: i32, message: Option<&str>) -> String {
    let repo_id = target.repo_id.map(|id| id.to_string()).unwrap_or_default();
    std::format!(
        "{} repo={repo_id}：{outcome}（{}）{}",
        target.kind.name(),
        log_status_text(status_code),
        message.unwrap_or_default()
    )
}

/// 寫入回 5xx 或表上沒列的狀態碼（第二階段 spec §3.3 第 11 列），寫進 error.log 的除錯文字（不翻）。
pub fn write_error_log(action: WriteAction, repo_full_name: &str, status_code: i32, message: Option<&str>) -> String {
    std::format!("{action} {repo_full_name}：{} {}", log_status_text(status_code), message.unwrap_or_default())
}

/// 檢查新版本回應失敗，寫進 error.log 的除錯文字（不翻）。
pub fn update_check_failed_log(outcome: &str, status_code: i32) -> String {
    std::format!("{outcome}（{}）", log_status_text(status_code))
}

/// 寫進 error.log 的除錯文字（不翻）。
pub fn update_check_bad_tag_log(tag: Option<&str>) -> String {
    std::format!("release 的 tag 解析不了，當成沒有新版：{}", tag.unwrap_or("（缺少 tag_name）"))
}

/// 寫進 error.log 的除錯文字（不翻）。
pub fn update_check_bad_url_log(tag: Option<&str>, url: Option<&str>) -> String {
    std::format!(
        "release {} 的網址不允許或缺少，不通知：{}",
        tag.unwrap_or_default(),
        url.unwrap_or("（缺少 html_url）")
    )
}

/// 寫進 error.log 的除錯文字（不翻）。
pub fn update_check_bad_current_log(version: &str) -> String {
    std::format!("目前版本 {version} 解析不了，這次執行不檢查。")
}

fn status_text(status_code: i32, language: AppLanguage) -> String {
    let text = of(language);
    if status_code == NO_STATUS_CODE {
        text.common_connection_failed.to_owned()
    } else {
        format(text.common_status_code, &[&status_code.to_string()])
    }
}

/// error.log 用的狀態碼文字（不翻）。
fn log_status_text(status_code: i32) -> String {
    if status_code == NO_STATUS_CODE { "連線失敗".to_owned() } else { std::format!("狀態碼 {status_code}") }
}

fn updated_text(last_updated: Option<&str>, language: AppLanguage) -> String {
    let text = localization::of(language);
    match last_updated {
        None => text.common_never_updated.to_owned(),
        Some(time) => format(text.common_last_updated, &[time]),
    }
}

/// .NET 自訂格式 `0` 先取這麼多位有效數字，再四捨五入到整數。
const CUSTOM_FORMAT_DIGITS: usize = 15;

/// `{TotalSeconds:0}`：四捨五入（剛好一半時往絕對值大的方向）成整數的秒數。
fn whole_seconds(value: TimeSpan) -> String {
    let seconds = value.total_seconds();
    let scientific = std::format!("{:.*e}", CUSTOM_FORMAT_DIGITS - 1, seconds.abs());
    let (mantissa, exponent) = scientific.split_once('e').expect("scientific notation");
    let digits: i128 = mantissa.replace('.', "").parse().expect("digits");
    // digits × 10^(exponent − 14)；TimeSpan 的秒數不到 10^12，所以一定有小數部分要捨入。
    let fraction_digits = CUSTOM_FORMAT_DIGITS as i32 - 1 - exponent.parse::<i32>().expect("exponent");
    let unit = 10_i128.pow(fraction_digits.unsigned_abs());
    let rounded = (digits + unit / 2) / unit;
    let sign = if seconds < 0.0 { "-" } else { "" };
    std::format!("{sign}{rounded}")
}
