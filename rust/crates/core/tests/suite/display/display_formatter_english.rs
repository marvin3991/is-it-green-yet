//! Display/DisplayFormatterEnglishTests.cs：開始時間、耗時、ETA 與觸發說明的英文（spec §8、§10.6、§10.8 的英文版）。

use iigy_core::display::DisplayFormatter;
use iigy_core::localization::AppLanguage::{English, TraditionalChinese};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::EtaInfo;
use iigy_test_support::{ManualClock, TAIPEI};

use super::samples::{run, run_with_event};
use crate::tracking::samples::{mins, secs};

/// 觀看時間：台北 2026-10-24 10:00（同 `display_formatter`）。
fn taipei_now() -> DateTimeOffset {
    taipei((2026, 10, 24), 10, 0)
}

fn taipei(date: (i32, u32, u32), hour: u32, minute: u32) -> DateTimeOffset {
    DateTimeOffset::new(date, (hour, minute, 0), TAIPEI)
}

fn formatter() -> DisplayFormatter {
    DisplayFormatter::new(ManualClock::with_offset(taipei_now(), TAIPEI))
}

#[test]
fn 開始時間的相對與絕對寫法() {
    let formatter = formatter();

    for (start, expected) in [
        (taipei_now() - secs(59), "Just now"),
        (taipei_now() - secs(60), "1 min ago"),
        (taipei_now() - mins(40), "40 min ago"),
        (taipei((2026, 10, 24), 8, 32), "Today 08:32"),
        (taipei((2026, 10, 23), 23, 50), "Oct 23 23:50"),
        (taipei((2025, 12, 31), 12, 0), "Dec 31, 2025"),
    ] {
        assert_eq!(expected, formatter.start_time_in(start, English));
    }
}

#[test]
fn 同一個時間的中文寫法不變() {
    let formatter = formatter();

    assert_eq!("10/23 23:50", formatter.start_time_in(taipei((2026, 10, 23), 23, 50), TraditionalChinese));
    assert_eq!("2025/12/31", formatter.start_time_in(taipei((2025, 12, 31), 12, 0), TraditionalChinese));
}

#[test]
fn 完整時間兩種語言相同() {
    let utc = DateTimeOffset::new((2026, 10, 24), (0, 32, 0), TimeSpan::ZERO);

    assert_eq!("2026-10-24 08:32:00", formatter().full_local(utc));
}

#[test]
fn 估算值加波浪號且不到1分鐘寫小於() {
    assert_eq!("~3m", DisplayFormatter::approx_in(secs(130), English));
    assert_eq!("< 1m", DisplayFormatter::approx_in(secs(59), English));
}

#[test]
fn 已執行時間與剩餘或超過預估() {
    let running = EtaInfo {
        elapsed: secs(252),
        median: Some(mins(7)),
        remaining: Some(secs(168)),
        overrun: None,
        progress: Some(0.6),
    };
    let under_minute = EtaInfo { remaining: Some(secs(30)), ..running.clone() };
    let overrun = EtaInfo { elapsed: secs(580), remaining: None, overrun: Some(secs(160)), ..running.clone() };
    let overrun_under_minute = EtaInfo { overrun: Some(secs(20)), ..overrun.clone() };
    let no_samples = EtaInfo { elapsed: secs(45), median: None, remaining: None, overrun: None, progress: None };

    for (eta, expected) in [
        (running, "Elapsed 4m 12s · ~3m left"),
        (under_minute, "Elapsed 4m 12s · < 1m left"),
        (overrun, "Elapsed 9m 40s · ~3m over estimate"),
        (overrun_under_minute, "Elapsed 9m 40s · < 1m over estimate"),
        (no_samples, "Elapsed 45s"),
    ] {
        assert_eq!(expected, DisplayFormatter::running_in(&eta, English));
    }
}

#[test]
fn 排隊時間() {
    assert_eq!("Queued 1m 05s", DisplayFormatter::queued_in(secs(65), English));
}

#[test]
fn 觸發說明() {
    let text = |event, number| DisplayFormatter::trigger_in(&run_with_event(event), number, English).text;

    assert_eq!("Scheduled", text("schedule", None));
    assert_eq!("Manual", text("workflow_dispatch", None));
    // PR、commit、其他 event 與觸發者兩種語言相同。
    assert_eq!("Pull request #17", text("pull_request", Some(17)));
    assert_eq!("Commit dcf27ad", text("push", None));
    assert_eq!("dynamic", text("dynamic", None));
    assert_eq!("by alice", DisplayFormatter::actor_text(&run()));
}
