//! Polling/RequestThrottleTests.cs。

use std::sync::Arc;

use iigy_core::polling::RequestPriority::{Maintenance, Probe, PullRequests, PushedRepo, RunningRepo, RunsPoll, User};
use iigy_core::polling::RequestThrottle;
use iigy_core::time::TimeSpan;
use iigy_core::tuning;
use iigy_test_support::ManualClock;

use crate::tracking::samples::{days, hours, now, secs};

fn new_throttle() -> (Arc<ManualClock>, RequestThrottle) {
    let time = ManualClock::new(now());
    (time.clone(), RequestThrottle::new(time))
}

fn send_many(throttle: &RequestThrottle, count: usize) {
    for _ in 0..count {
        throttle.record_sent();
    }
}

fn millis(millis: i64) -> TimeSpan {
    TimeSpan::from_millis(millis)
}

const MAX: usize = tuning::MAX_REQUESTS_PER_MINUTE;
const WINDOW: Option<TimeSpan> = Some(tuning::REQUEST_WINDOW);

#[test]
fn _60秒內第61個要等() {
    let (time, throttle) = new_throttle();

    // 每秒送一個，t = 0～59 秒共 60 個，每個送出前都放行。
    for i in 0..MAX {
        if i > 0 {
            time.advance(secs(1));
        }

        assert_eq!(None, throttle.time_until_allowed());
        throttle.record_sent();
    }

    // t = 59 秒：第 61 個要等最早那個（t = 0）滿 60 秒，也就是再 1 秒。
    assert_eq!(Some(secs(1)), throttle.time_until_allowed());
}

#[test]
fn 同一刻送滿60個時第61個要等滿60秒() {
    let (_, throttle) = new_throttle();

    send_many(&throttle, MAX);

    assert_eq!(WINDOW, throttle.time_until_allowed());
}

#[test]
fn 滑動視窗過期後放行() {
    let (time, throttle) = new_throttle();
    send_many(&throttle, MAX);

    time.advance(millis(59_500));
    assert_eq!(Some(millis(500)), throttle.time_until_allowed());

    time.advance(millis(500));
    assert_eq!(None, throttle.time_until_allowed());

    // 過期的紀錄不再計入：再送 59 個仍放行，第 60 個之後才要等。
    send_many(&throttle, MAX - 1);
    assert_eq!(None, throttle.time_until_allowed());
    throttle.record_sent();
    assert_eq!(WINDOW, throttle.time_until_allowed());
}

#[test]
fn 只過期一部分時等到足夠的紀錄過期() {
    let (time, throttle) = new_throttle();

    // t = 0 送 30 個，t = 30 送 30 個。
    send_many(&throttle, 30);
    time.advance(secs(30));
    send_many(&throttle, 30);
    assert_eq!(Some(secs(30)), throttle.time_until_allowed());

    // t = 60：前 30 個過期，可以再送 30 個。
    time.advance(secs(30));
    assert_eq!(None, throttle.time_until_allowed());
    send_many(&throttle, 30);
    assert_eq!(Some(secs(30)), throttle.time_until_allowed());
}

#[test]
fn 超過上限仍有記錄時要等到降回上限以下() {
    let (time, throttle) = new_throttle();

    // 使用者操作那條也會 record_sent，可能讓視窗內超過 60 個。
    // t = 0、10、20 各送 1 個，t = 30 送 59 個，共 62 個。
    for _ in 0..3 {
        throttle.record_sent();
        time.advance(secs(10));
    }
    send_many(&throttle, MAX - 1);

    // 要降回 59 個才能再送，也就是等第 3 舊的（t = 20）過期：t = 80，現在 t = 30。
    assert_eq!(Some(secs(50)), throttle.time_until_allowed());
    time.advance(secs(49));
    assert_eq!(Some(secs(1)), throttle.time_until_allowed());
    time.advance(secs(1));
    assert_eq!(None, throttle.time_until_allowed());
}

#[test]
fn 暫停期間不放行() {
    let (time, throttle) = new_throttle();

    throttle.pause_for(secs(120), "次級限流");

    assert!(throttle.is_paused());
    assert_eq!(Some("次級限流"), throttle.pause_reason().as_deref());
    assert_eq!(Some(secs(120)), throttle.pause_remaining());
    assert_eq!(Some(secs(120)), throttle.time_until_allowed());

    time.advance(secs(119));
    assert_eq!(Some(secs(1)), throttle.time_until_allowed());

    time.advance(secs(1));
    assert!(!throttle.is_paused());
    assert_eq!(None, throttle.pause_remaining());
    assert_eq!(None, throttle.pause_reason());
    assert_eq!(None, throttle.time_until_allowed());
}

#[test]
fn 解除暫停後立即放行() {
    let (_, throttle) = new_throttle();
    throttle.pause_for(secs(960), "次級限流");

    throttle.clear_pause();

    assert!(!throttle.is_paused());
    assert_eq!(None, throttle.pause_reason());
    assert_eq!(None, throttle.time_until_allowed());
}

#[test]
fn 暫停與每分鐘上限同時成立時取較久的等待() {
    let (_, throttle) = new_throttle();
    send_many(&throttle, MAX);

    throttle.pause_for(secs(10), "主額度用完");
    assert_eq!(WINDOW, throttle.time_until_allowed());

    throttle.pause_for(secs(90), "主額度用完");
    assert_eq!(Some(secs(90)), throttle.time_until_allowed());
}

#[test]
fn 暫停重疊時保留較晚的結束時間() {
    let (time, throttle) = new_throttle();

    throttle.pause_for(secs(960), "次級限流");
    time.advance(secs(10));

    // 較短的暫停不會把進行中的暫停縮短。
    throttle.pause_for(tuning::MIN_RATE_LIMIT_WAIT, "多個 repo 回 403");
    assert_eq!(Some(secs(950)), throttle.pause_remaining());
    assert_eq!(Some("次級限流"), throttle.pause_reason().as_deref());

    // 較長的暫停會延長，原因也換成新的。
    throttle.pause_for(secs(2000), "主額度用完");
    assert_eq!(Some(secs(2000)), throttle.pause_remaining());
    assert_eq!(Some("主額度用完"), throttle.pause_reason().as_deref());
}

#[test]
fn 暫停時間不大於0時用最短等待() {
    // spec §6.4 第 1 列：算出來 ≤ 0 時用 MIN_RATE_LIMIT_WAIT。
    let (_, throttle) = new_throttle();

    for duration in [TimeSpan::ZERO, secs(-30)] {
        throttle.clear_pause();
        throttle.pause_for(duration, "主額度用完");
        assert_eq!(Some(tuning::MIN_RATE_LIMIT_WAIT), throttle.pause_remaining());
    }
}

#[test]
fn 極長的暫停不溢位() {
    let (time, throttle) = new_throttle();

    throttle.pause_for(TimeSpan::MAX, "主額度用完");
    time.advance(days(1));

    assert!(throttle.is_paused());
    assert_eq!(Some(TimeSpan::MAX - days(1)), throttle.pause_remaining());
}

#[test]
fn 牆鐘倒退不影響() {
    let (time, throttle) = new_throttle();
    send_many(&throttle, MAX);
    throttle.pause_for(secs(30), "次級限流");

    // 牆鐘往前跳也不會提早放行。
    for wall_clock in [now() - hours(1), now() + days(1)] {
        time.set_utc_now(wall_clock);
        assert_eq!(WINDOW, throttle.time_until_allowed());
        assert_eq!(Some(secs(30)), throttle.pause_remaining());
    }

    // 只有單調時鐘前進才算數。
    time.advance_monotonic(secs(30));
    assert!(!throttle.is_paused());
    time.advance_monotonic(secs(30));
    assert_eq!(None, throttle.time_until_allowed());
}

#[test]
fn 老化每60秒升一級最高到第2級() {
    let step = tuning::PRIORITY_AGING_STEP;

    for (priority, waited, expected) in [
        (Maintenance, step - secs(1), Maintenance),
        (Maintenance, step, PullRequests),
        (Maintenance, step * 2.0, RunsPoll),
        (Maintenance, step * 5.0 - secs(1), PushedRepo),
        (Maintenance, step * 5.0, RunningRepo),
        (Maintenance, days(1), RunningRepo),
        (Probe, step, PushedRepo),
        (Probe, step * 2.0, RunningRepo),
        (Probe, step * 10.0, RunningRepo),
        // 第 2 級本身不再升；使用者操作不受老化影響，也不會被老化追上。
        (RunningRepo, days(1), RunningRepo),
        (User, days(1), User),
    ] {
        assert_eq!(expected, RequestThrottle::aged(priority, waited), "{priority:?} {waited:?}");
    }
}

#[test]
fn 老化的等待時間不合理時不出錯() {
    assert_eq!(Probe, RequestThrottle::aged(Probe, secs(-30)));
    assert_eq!(Probe, RequestThrottle::aged(Probe, TimeSpan::MIN));
    assert_eq!(RunningRepo, RequestThrottle::aged(Probe, TimeSpan::MAX));
}

#[test]
fn 寫入之間至少隔1秒() {
    const SPACING: TimeSpan = tuning::MUTATIVE_REQUEST_SPACING;
    let (time, throttle) = new_throttle();

    // 還沒有送過寫入：不用等。
    assert_eq!(None, throttle.time_until_mutative_allowed());

    throttle.record_mutative_sent();
    assert_eq!(Some(SPACING), throttle.time_until_mutative_allowed());

    // 差 1 毫秒還不行，滿 MUTATIVE_REQUEST_SPACING 才放行（第二階段 spec §3.2）。
    time.advance(SPACING - millis(1));
    assert_eq!(Some(millis(1)), throttle.time_until_mutative_allowed());
    time.advance(millis(1));
    assert_eq!(None, throttle.time_until_mutative_allowed());

    // 間隔從最後一個寫入起算，用單調時鐘：牆鐘倒退不會提早放行。
    throttle.record_mutative_sent();
    time.set_utc_now(now() - hours(1));
    assert_eq!(Some(SPACING), throttle.time_until_mutative_allowed());
}

#[test]
fn 寫入間隔不影響一般請求() {
    let (time, throttle) = new_throttle();

    // 剛送出一個寫入：一般請求照每分鐘上限放行，不等寫入的間隔。
    throttle.record_mutative_sent();
    assert_eq!(None, throttle.time_until_allowed());

    // 一般請求送滿視窗也不影響寫入的間隔（兩者各自計算，寫入另外也要記一筆 record_sent）。
    time.advance(tuning::MUTATIVE_REQUEST_SPACING);
    send_many(&throttle, MAX);
    assert_eq!(None, throttle.time_until_mutative_allowed());
    assert_eq!(WINDOW, throttle.time_until_allowed());
}

#[test]
fn 兩條工作同時記錄時不遺漏() {
    // 輪詢與使用者操作共用同一個節流器（spec §3.1）。
    const THREADS: usize = 4;
    let (_, throttle) = new_throttle();

    std::thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(|| send_many(&throttle, MAX / THREADS));
        }
    });

    assert_eq!(WINDOW, throttle.time_until_allowed());
}
