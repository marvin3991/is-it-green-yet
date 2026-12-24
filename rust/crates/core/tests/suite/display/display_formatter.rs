//! Display/DisplayFormatterTests.cs。

use iigy_core::display::{DisplayFormatter, TriggerLinkKind, TriggerText, pr_number_resolver, web_links};
use iigy_core::models::RunInfo;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::EtaInfo;
use iigy_core::tuning;
use iigy_test_support::{ManualClock, TAIPEI};

use super::samples::{self, run_with_event};
use crate::tracking::samples::{days, hours, mins, secs, some};

fn taipei(date: (i32, u32, u32), hour: u32, minute: u32) -> DateTimeOffset {
    DateTimeOffset::new(date, (hour, minute, 0), TAIPEI)
}

fn utc(date: (i32, u32, u32), hour: u32, minute: u32) -> DateTimeOffset {
    DateTimeOffset::new(date, (hour, minute, 0), TimeSpan::ZERO)
}

/// 觀看時間：台北 2026-10-24 10:00（UTC+8，沒有日光節約）。
fn taipei_now() -> DateTimeOffset {
    taipei((2026, 10, 24), 10, 0)
}

fn taipei_formatter(now: DateTimeOffset) -> DisplayFormatter {
    DisplayFormatter::new(ManualClock::with_offset(now, TAIPEI))
}

/// 美東：2026-11-01 06:00 UTC（當地 02:00 EDT）結束日光節約，UTC−4 改回 UTC−5。這些測試只用到這一次切換前後。
fn new_york_formatter(now: DateTimeOffset) -> DisplayFormatter {
    let clock = ManualClock::new(now);
    let standard_time = utc((2026, 11, 1), 6, 0);
    clock.set_local_zone(move |at| if at < standard_time { hours(-4) } else { hours(-5) });
    DisplayFormatter::new(clock)
}

/// C# 的 `new TimeSpan(0, minutes, seconds)`。
fn min_sec(minutes: i64, seconds: i64) -> TimeSpan {
    mins(minutes) + secs(seconds)
}

fn eta(elapsed: TimeSpan, remaining: Option<TimeSpan>, overrun: Option<TimeSpan>) -> EtaInfo {
    // 中位數與進度不影響文字。
    EtaInfo { elapsed, median: Some(mins(7)), remaining, overrun, progress: Some(0.6) }
}

fn only_elapsed(elapsed: TimeSpan) -> EtaInfo {
    EtaInfo { elapsed, median: None, remaining: None, overrun: None, progress: None }
}

fn plain(text: &str) -> TriggerText {
    TriggerText { text: text.into(), link_kind: TriggerLinkKind::None, pull_request_number: None }
}

fn commit_link() -> TriggerText {
    TriggerText { link_kind: TriggerLinkKind::Commit, ..plain("Commit dcf27ad") }
}

// ── 開始時間（spec §10.8）──

#[test]
fn 未來時間顯示剛剛() {
    let formatter = taipei_formatter(taipei_now());

    // GitHub 的時間戳比本機快（時鐘誤差），不顯示負的分鐘數。
    for ahead in [secs(5), mins(40), days(3)] {
        assert_eq!("剛剛", formatter.start_time(taipei_now() + ahead));
    }
}

#[test]
fn 開始於59秒前顯示剛剛() {
    assert_eq!("剛剛", taipei_formatter(taipei_now()).start_time(taipei_now() - secs(59)));
}

#[test]
fn 剛好60秒改顯示1分鐘前() {
    assert_eq!("1 分鐘前", taipei_formatter(taipei_now()).start_time(taipei_now() - secs(60)));
}

#[test]
fn 開始於40分鐘前顯示40分鐘前() {
    assert_eq!("40 分鐘前", taipei_formatter(taipei_now()).start_time(taipei_now() - mins(40)));
}

#[test]
fn 分鐘數無條件捨去且不到1小時都顯示分鐘() {
    let formatter = taipei_formatter(taipei_now());

    assert_eq!("40 分鐘前", formatter.start_time(taipei_now() - min_sec(40, 59)));
    assert_eq!("59 分鐘前", formatter.start_time(taipei_now() - min_sec(59, 59)));
}

#[test]
fn 剛好1小時改顯示今天() {
    assert_eq!("今天 09:00", taipei_formatter(taipei_now()).start_time(taipei_now() - hours(1)));
}

#[test]
fn 今天0832() {
    assert_eq!("今天 08:32", taipei_formatter(taipei_now()).start_time(taipei((2026, 10, 24), 8, 32)));
}

#[test]
fn 今天的判斷看本地日期() {
    // 台北 00:05 開始的 run，在 UTC 是前一天 16:05；仍要算「今天」。
    assert_eq!("今天 00:05", taipei_formatter(taipei_now()).start_time(taipei((2026, 10, 24), 0, 5)));
}

#[test]
fn 今年() {
    let formatter = taipei_formatter(taipei_now());

    assert_eq!("10/23 23:50", formatter.start_time(taipei((2026, 10, 23), 23, 50)));
    // 月、日不補零，時、分補零。
    assert_eq!("1/5 07:03", formatter.start_time(taipei((2026, 1, 5), 7, 3)));
}

#[test]
fn 跨年() {
    let formatter = taipei_formatter(taipei_now());

    assert_eq!("2025/12/31", formatter.start_time(taipei((2025, 12, 31), 23, 50)));
    // 元旦早上看前一晚的 run：不是今天、也不是今年，只顯示日期。
    let new_year = taipei_formatter(taipei((2026, 1, 1), 8, 0));
    assert_eq!("2025/12/31", new_year.start_time(taipei((2025, 12, 31), 23, 0)));
    assert_eq!("2024/3/9", formatter.start_time(taipei((2024, 3, 9), 12, 0)));
}

#[test]
fn 跨午夜0030看2350顯示40分鐘前() {
    let formatter = taipei_formatter(taipei((2026, 10, 24), 0, 30));

    assert_eq!("40 分鐘前", formatter.start_time(taipei((2026, 10, 23), 23, 50)));
}

#[test]
fn 跨午夜0110看2350顯示日期() {
    let formatter = taipei_formatter(taipei((2026, 10, 24), 1, 10));

    assert_eq!("10/23 23:50", formatter.start_time(taipei((2026, 10, 23), 23, 50)));
}

#[test]
fn 日光節約時區() {
    let formatter = new_york_formatter(utc((2026, 11, 1), 15, 0));

    // 轉換前用 EDT（UTC−4）：04:30 UTC 是當地 00:30；誤用 UTC−5 會變成前一天 23:30。
    assert_eq!("今天 00:30", formatter.start_time(utc((2026, 11, 1), 4, 30)));
    assert_eq!("10/31 10:00", formatter.start_time(utc((2026, 10, 31), 14, 0)));
    // 轉換後用 EST（UTC−5）：07:15 UTC 是當地 02:15；誤用 UTC−4 會變成 03:15。
    assert_eq!("今天 02:15", formatter.start_time(utc((2026, 11, 1), 7, 15)));
    assert_eq!("2026-11-01 01:30:00", formatter.full_local(utc((2026, 11, 1), 5, 30)));
    assert_eq!("2026-11-01 01:30:00", formatter.full_local(utc((2026, 11, 1), 6, 30)));
}

#[test]
fn 日光節約結束時1小時內以實際經過時間計算() {
    // 當地 01:10 EST 看 01:30 EDT 開始的 run：牆上時間看起來在未來，實際已經過 40 分鐘。
    let formatter = new_york_formatter(utc((2026, 11, 1), 6, 10));

    assert_eq!("40 分鐘前", formatter.start_time(utc((2026, 11, 1), 5, 30)));
}

#[test]
fn 輸入帶時差的時間以同一瞬間計算() {
    let formatter = taipei_formatter(taipei_now());

    assert_eq!("40 分鐘前", formatter.start_time(taipei_now().to_utc() - mins(40)));
    assert_eq!("今天 08:32", formatter.start_time(utc((2026, 10, 24), 0, 32)));
    let other_offset = DateTimeOffset::new((2026, 10, 23), (10, 50, 0), hours(-5));
    assert_eq!("10/23 23:50", formatter.start_time(other_offset));
}

#[test]
fn 本地時區變更後依新時區換算() {
    let time = ManualClock::with_offset(utc((2026, 10, 24), 2, 0), TAIPEI);
    let formatter = DisplayFormatter::new(time.clone());
    let start = utc((2026, 10, 24), 0, 32);

    assert_eq!("今天 08:32", formatter.start_time(start));

    time.set_local_offset(TimeSpan::ZERO);

    assert_eq!("今天 00:32", formatter.start_time(start));
}

#[test]
fn 極端時間不丟例外() {
    let max = DateTimeOffset::parse("9999-12-31T23:59:59.9999999Z").unwrap();
    let taipei = taipei_formatter(taipei_now());
    let new_york = new_york_formatter(utc((2026, 11, 1), 15, 0));

    assert_eq!("0001/1/1", taipei.start_time(DateTimeOffset::MIN));
    assert_eq!("剛剛", taipei.start_time(max));
    // 換成本地時間會超出 0001～9999 年：停在頭尾（.NET 的 ConvertTime 也是）。
    assert_eq!("0001/1/1", new_york.start_time(DateTimeOffset::MIN));
    assert_eq!("0001-01-01 00:00:00", new_york.full_local(DateTimeOffset::MIN));
    assert_eq!("9999-12-31 23:59:59", taipei.full_local(max));
}

#[test]
fn 完整本地時間格式() {
    let formatter = taipei_formatter(taipei_now());

    assert_eq!("2026-10-24 08:32:05", formatter.full_local(utc((2026, 10, 24), 0, 32) + secs(5)));
    assert_eq!("2026-01-05 07:03:09", formatter.full_local(taipei((2026, 1, 5), 7, 3) + secs(9)));
}

// ── 耗時（spec §8.1）──

#[test]
fn 耗時45秒() {
    assert_eq!("45s", DisplayFormatter::duration(secs(45)));
}

#[test]
fn 耗時192秒() {
    assert_eq!("3m 12s", DisplayFormatter::duration(secs(192)));
}

#[test]
fn 耗時3900秒() {
    assert_eq!("1h 05m", DisplayFormatter::duration(secs(3900)));
}

#[test]
fn 耗時0秒() {
    assert_eq!("0s", DisplayFormatter::duration(TimeSpan::ZERO));
}

#[test]
fn 耗時邊界值() {
    for (seconds, expected) in [
        (59, "59s"),
        (60, "1m 00s"),
        (65, "1m 05s"),
        (3599, "59m 59s"),
        (3600, "1h 00m"),
        (3659, "1h 00m"),
        (90000, "25h 00m"),
    ] {
        assert_eq!(expected, DisplayFormatter::duration(secs(seconds)));
    }
}

#[test]
fn 耗時捨去不足一秒的部分() {
    assert_eq!("59s", DisplayFormatter::duration(TimeSpan::from_millis(59_900)));
    assert_eq!("0s", DisplayFormatter::duration(TimeSpan::from_millis(999)));
}

#[test]
fn 負的耗時當成0() {
    assert_eq!("0s", DisplayFormatter::duration(secs(-5)));
    assert_eq!("0s", DisplayFormatter::duration(TimeSpan::MIN));
}

#[test]
fn 極大耗時不丟例外() {
    assert!(DisplayFormatter::duration(TimeSpan::MAX).ends_with('m'));
}

// ── 估算值（spec §8.2）──

#[test]
fn 估算2分10秒() {
    assert_eq!("約 3m", DisplayFormatter::approx(min_sec(2, 10)));
}

#[test]
fn 估算剛好3分() {
    assert_eq!("約 3m", DisplayFormatter::approx(mins(3)));
}

#[test]
fn 估算40秒() {
    assert_eq!("不到 1m", DisplayFormatter::approx(secs(40)));
}

#[test]
fn 估算邊界值() {
    const TICK: TimeSpan = TimeSpan::from_ticks(1);

    assert_eq!("不到 1m", DisplayFormatter::approx(TimeSpan::ZERO));
    assert_eq!("不到 1m", DisplayFormatter::approx(mins(1) - TICK));
    assert_eq!("約 1m", DisplayFormatter::approx(mins(1)));
    assert_eq!("約 2m", DisplayFormatter::approx(mins(1) + TICK));
    assert_eq!("約 75m", DisplayFormatter::approx(mins(75)));
}

#[test]
fn 負的估算值當成不到1分鐘() {
    assert_eq!("不到 1m", DisplayFormatter::approx(mins(-3)));
    assert_eq!("不到 1m", DisplayFormatter::approx(TimeSpan::MIN));
}

#[test]
fn 極大估算值不溢位() {
    let text = DisplayFormatter::approx(TimeSpan::MAX);

    assert!(text.starts_with("約 "), "{text}");
    assert!(!text.contains('-'), "{text}");
}

// ── 已執行與排隊（spec §8.2）──

#[test]
fn 樣本不足只顯示已執行() {
    assert_eq!("已執行 4m 12s", DisplayFormatter::running(&only_elapsed(min_sec(4, 12))));
}

#[test]
fn 在預估內() {
    let eta = eta(min_sec(4, 12), Some(min_sec(2, 48)), None);

    assert_eq!("已執行 4m 12s · 約剩 3m", DisplayFormatter::running(&eta));
}

#[test]
fn 超過預估() {
    let eta = eta(min_sec(9, 40), None, Some(min_sec(2, 50)));

    assert_eq!("已執行 9m 40s · 超過預估約 3m", DisplayFormatter::running(&eta));
}

#[test]
fn 負的elapsed當成0() {
    assert_eq!("已執行 0s", DisplayFormatter::running(&only_elapsed(secs(-30))));
    assert_eq!("已執行 0s · 約剩 5m", DisplayFormatter::running(&eta(secs(-30), Some(mins(5)), None)));
}

#[test]
fn 剩不到1分鐘時顯示剩不到1m() {
    let almost_done = eta(min_sec(6, 20), Some(secs(40)), None);
    let exactly_at_median = eta(mins(7), Some(TimeSpan::ZERO), None);

    assert_eq!("已執行 6m 20s · 剩不到 1m", DisplayFormatter::running(&almost_done));
    assert_eq!("已執行 7m 00s · 剩不到 1m", DisplayFormatter::running(&exactly_at_median));
}

#[test]
fn 超過預估不到1分鐘() {
    let eta = eta(min_sec(7, 20), None, Some(secs(20)));

    assert_eq!("已執行 7m 20s · 超過預估不到 1m", DisplayFormatter::running(&eta));
}

#[test]
fn 剩餘與超過量同時有值時以大於0的超過量為準() {
    let over = eta(min_sec(9, 40), Some(TimeSpan::ZERO), Some(min_sec(2, 50)));
    let within = eta(min_sec(4, 12), Some(min_sec(2, 48)), Some(TimeSpan::ZERO));

    assert_eq!("已執行 9m 40s · 超過預估約 3m", DisplayFormatter::running(&over));
    assert_eq!("已執行 4m 12s · 約剩 3m", DisplayFormatter::running(&within));
}

#[test]
fn 負的剩餘時間不顯示負值() {
    let eta = eta(mins(5), Some(secs(-10)), None);

    assert_eq!("已執行 5m 00s · 剩不到 1m", DisplayFormatter::running(&eta));
}

#[test]
fn 排隊時間顯示到秒() {
    assert_eq!("排隊 1m 05s", DisplayFormatter::queued(secs(65)));
    assert_eq!("排隊 45s", DisplayFormatter::queued(secs(45)));
}

#[test]
fn 負的排隊時間當成0() {
    assert_eq!("排隊 0s", DisplayFormatter::queued(secs(-3)));
}

// ── 觸發說明（spec §10.6）──

#[test]
fn 觸發說明pull_request有編號() {
    let expected = TriggerText {
        text: "Pull request #17".into(),
        link_kind: TriggerLinkKind::PullRequest,
        pull_request_number: Some(17),
    };

    assert_eq!(expected, DisplayFormatter::trigger(&run_with_event("pull_request"), Some(17)));
}

#[test]
fn 觸發說明pull_request沒有編號() {
    assert_eq!(plain("Pull request"), DisplayFormatter::trigger(&run_with_event("pull_request"), None));
}

#[test]
fn 觸發說明pull_request編號不合理時當成沒有編號() {
    for number in [0, -1] {
        assert_eq!(plain("Pull request"), DisplayFormatter::trigger(&run_with_event("pull_request"), Some(number)));
    }
}

#[test]
fn 觸發說明push顯示短sha() {
    assert_eq!(commit_link(), DisplayFormatter::trigger(&samples::run(), None));
}

#[test]
fn 觸發說明push沒有sha時不可點() {
    for sha in ["", "   "] {
        let run = RunInfo { head_sha: sha.into(), ..samples::run() };

        assert_eq!(plain("Commit"), DisplayFormatter::trigger(&run, None));
    }
}

#[test]
fn 觸發說明不可點的事件() {
    for (event, expected) in [
        ("schedule", "排程"),
        ("workflow_dispatch", "手動觸發"),
        ("dynamic", "dynamic"),
        ("workflow_run", "workflow_run"),
        ("pull_request_target", "pull_request_target"),
        ("release", "release"),
    ] {
        assert_eq!(plain(expected), DisplayFormatter::trigger(&run_with_event(event), Some(17)));
    }
}

#[test]
fn 觸發說明只有pull_request帶PR編號() {
    // push 有 PR 編號時仍顯示 commit（§10.6 依 event 決定，不依有沒有編號）。
    assert_eq!(commit_link(), DisplayFormatter::trigger(&samples::run(), Some(17)));
}

#[test]
fn 觸發說明的event比對區分大小寫() {
    assert_eq!(plain("Pull_Request"), DisplayFormatter::trigger(&run_with_event("Pull_Request"), Some(17)));
}

#[test]
fn 觸發說明event缺值時留白() {
    assert_eq!(plain(""), DisplayFormatter::trigger(&run_with_event(""), None));
}

// ── 短 sha、觸發者、標題 ──

#[test]
fn 短sha取前7碼() {
    assert_eq!(tuning::SHORT_SHA_LENGTH, DisplayFormatter::short_sha(samples::SHA).len());
    assert_eq!("dcf27ad", DisplayFormatter::short_sha(samples::SHA));
}

#[test]
fn sha不足7碼時原樣回傳() {
    for sha in ["abc", "dcf27ad", ""] {
        assert_eq!(sha, DisplayFormatter::short_sha(sha));
    }
}

/// 不是 C# 的測試：長度以 UTF-16 計，切在代理對中間時 .NET 會留下半個字，這裡整個字不要。sha 不會有這種字，只要不 panic。
#[test]
fn 短sha遇到非ASCII字元時不切壞字串() {
    assert_eq!("提交提交提交提", DisplayFormatter::short_sha("提交提交提交提交"));
    assert_eq!("abcdef", DisplayFormatter::short_sha("abcdef🚀"));
    assert_eq!("abcde🚀", DisplayFormatter::short_sha("abcde🚀f"));
}

#[test]
fn 有actor時顯示by() {
    assert_eq!("by alice", DisplayFormatter::actor_text(&samples::run()));
}

#[test]
fn actor缺席時by留白() {
    for login in [None, some(""), some("  ")] {
        let run = RunInfo { actor_id: None, actor_login: login, ..samples::run() };

        assert_eq!("", DisplayFormatter::actor_text(&run));
    }
}

#[test]
fn display_title含換行時單行化() {
    assert_eq!("Fix login and logout flow", DisplayFormatter::single_line("Fix login\r\nand logout\nflow\r"));
    assert_eq!("Fix", DisplayFormatter::single_line("  Fix\n  "));
}

#[test]
fn 各種換行字元都換成一個空白() {
    for text in ["a\rb", "a\nb", "a\r\nb"] {
        assert_eq!("a b", DisplayFormatter::single_line(text));
    }
}

#[test]
fn Unicode的換行字元也換成空白() {
    // NEL、LINE SEPARATOR、PARAGRAPH SEPARATOR。
    for line_break in ['\u{0085}', '\u{2028}', '\u{2029}'] {
        assert_eq!("a b", DisplayFormatter::single_line(&format!("a{line_break}b")));
    }
}

#[test]
fn 連續換行逐一換成空白() {
    assert_eq!("Fix  details", DisplayFormatter::single_line("Fix\n\ndetails"));
    assert_eq!("Fix  details", DisplayFormatter::single_line("Fix\r\n\r\ndetails"));
}

#[test]
fn 超長標題不截斷也不丟例外() {
    // 截斷加「…」是清單 UI 的工作（spec §10.5），這裡保留全文給 tooltip。
    let title = format!("{}\n尾", "長".repeat(10_000));

    let line = DisplayFormatter::single_line(&title);

    assert_eq!(10_002, line.chars().count());
    assert!(line.ends_with(" 尾"));
}

#[test]
fn 標題為空或null時留白() {
    assert_eq!("", DisplayFormatter::single_line(""));
    assert_eq!("", DisplayFormatter::single_line("\r\n"));
}

#[test]
fn name與actor與head_branch缺值時不丟例外且留白() {
    let run = RunInfo {
        workflow_name: None,
        display_title: String::new(),
        event: "pull_request".into(),
        head_branch: None,
        actor_id: None,
        actor_login: None,
        triggering_actor_login: None,
        run_started_at: None,
        ..samples::run()
    };
    let formatter = taipei_formatter(taipei_now());

    assert_eq!("", DisplayFormatter::single_line(&run.display_title));
    assert_eq!("", DisplayFormatter::actor_text(&run));
    assert_eq!(plain("Pull request"), DisplayFormatter::trigger(&run, None));
    assert_eq!(None, web_links::branch(&run, &samples::repo()));
    assert!(pr_number_resolver::resolve(&run, None, &[]).is_empty());
    assert_eq!("今天 09:00", formatter.start_time(run.run_started_at.unwrap_or(run.created_at)));
}
