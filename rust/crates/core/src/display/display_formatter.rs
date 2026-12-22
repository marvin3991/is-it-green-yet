//! 畫面上所有時間、耗時與觸發說明文字（Display/DisplayFormatter.cs；spec §8、§10.6、§10.8）。

use std::sync::Arc;

use super::{TriggerLinkKind, TriggerText};
use crate::is_blank;
use crate::localization::{self, AppLanguage};
use crate::models::RunInfo;
use crate::time::{Civil, DateTimeOffset, TimeProvider, TimeSpan};
use crate::tracking::EtaInfo;
use crate::tuning;

// spec §10.8 的顯示格式（今年、更早的格式依語言，在字串表裡）。月、日不補零，時、分補零；英文的月份縮寫（Oct）固定是英文。
const TODAY_FORMAT: &str = "HH:mm";
const FULL_FORMAT: &str = "yyyy-MM-dd HH:mm:ss";

/// `MMM` 的寫法（.NET 的 `InvariantCulture`）。
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

// `DateTimeOffset.MaxValue`，只取到秒。
const MAX_DATE: (i32, u32, u32) = (9999, 12, 31);
const MAX_TIME: (u32, u32, u32) = (23, 59, 59);

/// spec §8.2 的文字，「·」是 U+00B7。
const SEPARATOR: &str = " · ";

const PULL_REQUEST_EVENT: &str = "pull_request";
const PUSH_EVENT: &str = "push";
const SCHEDULE_EVENT: &str = "schedule";
const WORKFLOW_DISPATCH_EVENT: &str = "workflow_dispatch";

/// 換行字元：CR、LF，以及 WPF 也會斷行的 NEL、LINE SEPARATOR、PARAGRAPH SEPARATOR。
const LINE_BREAKS: [char; 5] = ['\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}'];

/// 時間一律換成本地時區。
///
/// 文字依語言產生（字串表）：沒有語言參數的函式用共用的目前語言（[`localization::current`]）。
/// 耗時（`45s`、`3m 12s`、`1h 05m`）、`Pull request #17`、`Commit dcf27ad`、`by alice` 兩種語言相同。
pub struct DisplayFormatter {
    time: Arc<dyn TimeProvider>,
}

impl DisplayFormatter {
    pub fn new(time: Arc<dyn TimeProvider>) -> Self {
        Self { time }
    }

    /// 剛剛／N 分鐘前／今天 HH:mm／M/d HH:mm／yyyy/M/d（英文：Just now／N min ago／Today HH:mm／MMM d HH:mm／MMM d, yyyy）。
    pub fn start_time(&self, start_utc: DateTimeOffset) -> String {
        self.start_time_in(start_utc, localization::current())
    }

    pub fn start_time_in(&self, start_utc: DateTimeOffset, language: AppLanguage) -> String {
        let text = localization::of(language);
        let now_utc = self.time.utc_now();

        // 「多久以前」用兩個瞬間直接相減，不看本地牆上時間，日光節約切換時才不會差一小時。
        // 開始時間晚於現在（時鐘誤差）時差值為負，同樣落在「剛剛」。
        let ago = now_utc - start_utc;
        if ago < tuning::JUST_NOW_THRESHOLD {
            return text.time_just_now.to_owned();
        }

        // 「1 小時內」優先於「今天」（00:30 看 23:50 開始的 run 顯示 40 分鐘前）。
        if ago < tuning::RELATIVE_TIME_WINDOW {
            return localization::format(
                text.time_minutes_ago,
                &[&(ago.ticks() / TimeSpan::TICKS_PER_MINUTE).to_string()],
            );
        }

        let start = self.local(start_utc);
        let now = self.local(now_utc);
        if (start.year, start.month, start.day) == (now.year, now.month, now.day) {
            return localization::format(text.time_today, &[&format_date(&start, TODAY_FORMAT)]);
        }

        format_date(&start, if start.year == now.year { text.time_this_year_format } else { text.time_older_format })
    }

    /// tooltip 用的完整本地時間 `yyyy-MM-dd HH:mm:ss`（兩種語言相同）。
    pub fn full_local(&self, utc: DateTimeOffset) -> String {
        format_date(&self.local(utc), FULL_FORMAT)
    }

    /// `45s`、`3m 12s`、`1h 05m`（兩種語言相同）。
    ///
    /// 實測值，不足的部分無條件捨去；1 小時以上不顯示秒（spec §8.1 暫定格式）。負值當成 0。
    pub fn duration(duration: TimeSpan) -> String {
        let ticks = duration.ticks().max(0);
        let hours = ticks / TimeSpan::TICKS_PER_HOUR;
        let minutes = ticks % TimeSpan::TICKS_PER_HOUR / TimeSpan::TICKS_PER_MINUTE;
        let seconds = ticks % TimeSpan::TICKS_PER_MINUTE / TimeSpan::TICKS_PER_SECOND;

        if ticks < TimeSpan::TICKS_PER_MINUTE {
            return format!("{seconds}s");
        }
        if ticks < TimeSpan::TICKS_PER_HOUR {
            return format!("{minutes}m {seconds:02}s");
        }

        // 超過一天仍以總時數表示（例如 25h 00m）。
        format!("{hours}h {minutes:02}m")
    }

    /// 估算值：無條件進位到分鐘，`約 3m`（`~3m`）；不到 1 分鐘為 `不到 1m`（`< 1m`）。
    pub fn approx(duration: TimeSpan) -> String {
        Self::approx_in(duration, localization::current())
    }

    pub fn approx_in(duration: TimeSpan, language: AppLanguage) -> String {
        let text = localization::of(language);
        if is_under_one_minute(duration) {
            text.duration_less_than_minute.to_owned()
        } else {
            localization::format(text.duration_approx, &[&ceiling_minutes(duration).to_string()])
        }
    }

    /// `已執行 4m 12s`、`已執行 4m 12s · 約剩 3m`、`已執行 9m 40s · 超過預估約 3m`。
    ///
    /// 已執行時間是實測值，顯示到秒；剩餘與超過量是估算值，加「約」並無條件進位到分鐘（spec §8.2）。
    /// 不到 1 分鐘時改成「剩不到 1m」「超過預估不到 1m」。樣本不足（`remaining` 與 `overrun` 都沒有值）時只顯示已執行時間。
    /// 英文：`Elapsed 4m 12s · ~3m left`、`Elapsed 9m 40s · ~3m over estimate`。
    pub fn running(eta: &EtaInfo) -> String {
        Self::running_in(eta, localization::current())
    }

    pub fn running_in(eta: &EtaInfo, language: AppLanguage) -> String {
        let text = localization::of(language);
        let elapsed = localization::format(text.duration_elapsed, &[&Self::duration(eta.elapsed)]);

        // 只有大於 0 的超過量才算超過預估；這樣不論 remaining 在超過時是 None 還是 0 都判斷得對。
        if let Some(overrun) = eta.overrun.filter(|overrun| *overrun > TimeSpan::ZERO) {
            let overrun = localization::format(text.duration_overrun, &[&Self::approx_in(overrun, language)]);
            return format!("{elapsed}{SEPARATOR}{overrun}");
        }

        match eta.remaining {
            Some(remaining) if is_under_one_minute(remaining) => {
                format!("{elapsed}{SEPARATOR}{}", text.duration_remaining_under_minute)
            }
            Some(remaining) => {
                let remaining =
                    localization::format(text.duration_remaining, &[&ceiling_minutes(remaining).to_string()]);
                format!("{elapsed}{SEPARATOR}{remaining}")
            }
            None => elapsed,
        }
    }

    /// `排隊 1m 05s`（`Queued 1m 05s`）。
    pub fn queued(waited: TimeSpan) -> String {
        Self::queued_in(waited, localization::current())
    }

    pub fn queued_in(waited: TimeSpan, language: AppLanguage) -> String {
        localization::format(localization::of(language).duration_queued, &[&Self::duration(waited)])
    }

    /// 觸發說明（spec §10.6）。`pull_request_number` 只在 event 是 `pull_request` 時使用；
    /// event 比對區分大小寫，不認得的 event 照原字串顯示。
    pub fn trigger(run: &RunInfo, pull_request_number: Option<i32>) -> TriggerText {
        Self::trigger_in(run, pull_request_number, localization::current())
    }

    pub fn trigger_in(run: &RunInfo, pull_request_number: Option<i32>, language: AppLanguage) -> TriggerText {
        let text = localization::of(language);
        let plain = |text: &str| TriggerText {
            text: text.to_owned(),
            link_kind: TriggerLinkKind::None,
            pull_request_number: None,
        };

        match run.event.as_str() {
            PULL_REQUEST_EVENT => match pull_request_number {
                Some(number) if number > 0 => TriggerText {
                    text: format!("Pull request #{number}"),
                    link_kind: TriggerLinkKind::PullRequest,
                    pull_request_number: Some(number),
                },
                _ => plain("Pull request"),
            },
            // head_sha 是 required，缺值時比照「pull_request 但沒有編號」：只顯示文字、不可點。
            PUSH_EVENT if is_blank(&run.head_sha) => plain("Commit"),
            PUSH_EVENT => TriggerText {
                text: format!("Commit {}", Self::short_sha(&run.head_sha)),
                link_kind: TriggerLinkKind::Commit,
                pull_request_number: None,
            },
            SCHEDULE_EVENT => plain(text.trigger_schedule),
            WORKFLOW_DISPATCH_EVENT => plain(text.trigger_manual),
            other => plain(other),
        }
    }

    /// 前 `SHORT_SHA_LENGTH` 碼；較短時原樣回傳。長度照 .NET 以 UTF-16 計，sha 正常只有十六進位字元。
    pub fn short_sha(sha: &str) -> &str {
        let mut length = 0;
        let end = sha.char_indices().find(|(_, c)| {
            length += c.len_utf16();
            length > tuning::SHORT_SHA_LENGTH
        });
        end.map_or(sha, |(at, _)| &sha[..at])
    }

    /// `by alice`；actor 缺席時回空字串。
    pub fn actor_text(run: &RunInfo) -> String {
        match run.actor_login.as_deref() {
            Some(login) if !is_blank(login) => format!("by {login}"),
            _ => String::new(),
        }
    }

    /// 把換行換成空白、去掉頭尾空白，讓標題保持單行。
    ///
    /// CRLF 算一個換行；連續換行逐一換成空白，不合併。不截斷：過長加「…」由清單 UI 處理（spec §10.5）。
    pub fn single_line(text: &str) -> String {
        text.replace("\r\n", " ").replace(LINE_BREAKS, " ").trim().to_owned()
    }

    /// 換成本地時區；超出 .NET 能表示的範圍時停在頭尾（`TimeZoneInfo.ConvertTime` 的規則），不會變成第 0 年或第 10000 年。
    fn local(&self, at: DateTimeOffset) -> Civil {
        let offset = self.time.local_offset(at);
        match at.to_utc().checked_add(offset) {
            Some(_) => at.to_offset(offset).civil(),
            None if offset < TimeSpan::ZERO => DateTimeOffset::MIN.civil(),
            None => DateTimeOffset::new(MAX_DATE, MAX_TIME, TimeSpan::ZERO).civil(),
        }
    }
}

/// .NET 的自訂日期格式，只認得字串表與這個檔案用到的寫法；其他字元照寫。
fn format_date(at: &Civil, pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut rest = pattern;
    while let Some(first) = rest.chars().next() {
        let length = rest.len() - rest.trim_start_matches(first).len();
        let (token, tail) = rest.split_at(length);
        rest = tail;
        match token {
            "yyyy" => out.push_str(&format!("{:04}", at.year)),
            "MMM" => out.push_str(MONTHS[at.month as usize - 1]),
            "MM" => out.push_str(&format!("{:02}", at.month)),
            "M" => out.push_str(&at.month.to_string()),
            "dd" => out.push_str(&format!("{:02}", at.day)),
            "d" => out.push_str(&at.day.to_string()),
            "HH" => out.push_str(&format!("{:02}", at.hour)),
            "mm" => out.push_str(&format!("{:02}", at.minute)),
            "ss" => out.push_str(&format!("{:02}", at.second)),
            _ => {
                debug_assert!(!first.is_ascii_alphabetic(), "unsupported date format: {pattern}");
                out.push_str(token);
            }
        }
    }
    out
}

fn is_under_one_minute(value: TimeSpan) -> bool {
    value.ticks() < TimeSpan::TICKS_PER_MINUTE
}

/// 無條件進位到整分鐘。用除法加餘數判斷，不做 ticks 相加，`TimeSpan::MAX` 也不會溢位。
fn ceiling_minutes(value: TimeSpan) -> i64 {
    let minutes = value.ticks() / TimeSpan::TICKS_PER_MINUTE;
    if value.ticks() % TimeSpan::TICKS_PER_MINUTE == 0 { minutes } else { minutes + 1 }
}
