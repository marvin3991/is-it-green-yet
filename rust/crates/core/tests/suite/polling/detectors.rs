//! Polling/DetectorsTests.cs。

use std::sync::Arc;

use iigy_core::polling::{ForbiddenBurstDetector, OfflineDetector, SecondaryBackoff, ServerErrorDetector};
use iigy_core::time::TimeSpan;
use iigy_core::tuning;
use iigy_test_support::ManualClock;

use crate::tracking::samples::{days, hours, now, secs};

fn new_backoff() -> (Arc<ManualClock>, SecondaryBackoff) {
    let time = ManualClock::new(now());
    (time.clone(), SecondaryBackoff::new(time))
}

fn new_burst() -> (Arc<ManualClock>, ForbiddenBurstDetector) {
    let time = ManualClock::new(now());
    (time.clone(), ForbiddenBurstDetector::new(time))
}

/// 連續被限流 count 次，每次都在暫停結束後立刻再被限流；回傳最後一次的等待時間（暫停尚未開始經過）。
fn limit_repeatedly(time: &ManualClock, backoff: &SecondaryBackoff, count: i32) -> TimeSpan {
    let mut wait = TimeSpan::ZERO;
    for _ in 0..count {
        time.advance(wait);
        wait = backoff.on_limited();
    }
    wait
}

// ── SecondaryBackoff ──

#[test]
fn 次級退避60到960並在第5次標示持續() {
    let (time, backoff) = new_backoff();
    assert_eq!(0, backoff.level());
    assert!(!backoff.persistent());

    for (n, expected) in (1..).zip([60, 120, 240, 480, 960, 960, 960]) {
        let wait = backoff.on_limited();

        assert_eq!(secs(expected), wait);
        assert_eq!(n.min(tuning::SECONDARY_BACKOFF_PERSISTENT_LEVEL), backoff.level());
        assert_eq!(n >= tuning::SECONDARY_BACKOFF_PERSISTENT_LEVEL, backoff.persistent());

        // 暫停結束後送出的第一個請求又被限流。
        time.advance(wait);
    }
}

#[test]
fn 限流與成功交錯時等待仍遞增() {
    let (time, backoff) = new_backoff();

    let first = backoff.on_limited();
    time.advance(first);
    backoff.on_success();
    time.advance(secs(5));
    backoff.on_success();
    let second = backoff.on_limited();

    time.advance(second);
    backoff.on_success();
    time.advance(secs(30));
    let third = backoff.on_limited();

    assert_eq!([60, 120, 240].map(secs), [first, second, third]);
    assert_eq!(3, backoff.level());
}

#[test]
fn 成功不會直接歸零() {
    let (time, backoff) = new_backoff();
    limit_repeatedly(&time, &backoff, 3);

    backoff.on_success();

    assert_eq!(3, backoff.level());
}

#[test]
fn 安靜一段時間後降一級() {
    let (time, backoff) = new_backoff();
    let last_wait = limit_repeatedly(&time, &backoff, 3);
    assert_eq!(secs(240), last_wait);

    // 暫停的 240 秒不算安靜期；暫停結束後再安靜 240 秒才降一級。
    // 之後每再安靜一段（仍以上一次實際等待的 240 秒為準）再降一級。
    for (step, expected) in
        [(last_wait, 3), (last_wait - secs(1), 3), (secs(1), 2), (last_wait, 1), (last_wait, 0), (last_wait * 10.0, 0)]
    {
        time.advance(step);
        backoff.on_success();
        assert_eq!(expected, backoff.level());
    }

    assert_eq!(secs(60), backoff.on_limited());
}

#[test]
fn 降級後再被限流從降級後的等級往上() {
    let (time, backoff) = new_backoff();
    let last_wait = limit_repeatedly(&time, &backoff, 3);

    time.advance(last_wait * 2.0);
    backoff.on_success();
    assert_eq!(2, backoff.level());

    assert_eq!(secs(240), backoff.on_limited());
    assert_eq!(3, backoff.level());
}

#[test]
fn 持續被限流在降級後解除() {
    let (time, backoff) = new_backoff();
    let last_wait = limit_repeatedly(&time, &backoff, tuning::SECONDARY_BACKOFF_PERSISTENT_LEVEL);
    assert!(backoff.persistent());

    time.advance(last_wait * 2.0);
    backoff.on_success();

    assert_eq!(tuning::SECONDARY_BACKOFF_PERSISTENT_LEVEL - 1, backoff.level());
    assert!(!backoff.persistent());
}

#[test]
fn 沒有任何回應的安靜期間也算() {
    // 降級條件只看「沒有限流回應」的時間（spec §6.4），離線或暫停自動更新期間也算安靜。
    let (time, backoff) = new_backoff();
    let last_wait = limit_repeatedly(&time, &backoff, 2);

    time.advance(last_wait * 2.0);

    assert_eq!(1, backoff.level());
    assert_eq!(secs(120), backoff.on_limited());
}

#[test]
fn 退避降級不受牆鐘影響() {
    let (time, backoff) = new_backoff();
    limit_repeatedly(&time, &backoff, 2);

    for wall_clock in [now() + days(1), now() - days(1)] {
        time.set_utc_now(wall_clock);
        backoff.on_success();
        assert_eq!(2, backoff.level());
    }
}

// ── ForbiddenBurstDetector ──

#[test]
fn _60秒內3個repo觸發() {
    let (time, detector) = new_burst();

    assert!(!detector.record(1));
    assert!(!detector.record(1)); // 同一個 repo 只算一個
    time.advance(secs(30));
    assert!(!detector.record(2));
    time.advance(secs(30));
    assert!(detector.record(3)); // 剛好 60 秒仍在視窗內

    // 觸發後清空，要重新累積 3 個。
    assert!(!detector.record(1));
    assert!(!detector.record(2));
    assert!(detector.record(3));
}

#[test]
fn 超過60秒的紀錄不算() {
    let (time, detector) = new_burst();

    detector.record(1);
    time.advance(secs(10));
    detector.record(2);
    time.advance(secs(40));
    detector.record(1); // repo 1 在 t = 50 又出現，以最近一次為準
    time.advance(secs(21));

    // t = 71：repo 2（t = 10）已超過 60 秒，視窗內只有 repo 1 與 3。
    assert!(!detector.record(3));
    assert!(detector.record(4));
}

#[test]
fn 多個repo的403偵測不受牆鐘影響() {
    let (time, detector) = new_burst();

    detector.record(1);
    detector.record(2);
    time.set_utc_now(now() + hours(1));

    assert!(detector.record(3));
}

// ── OfflineDetector ──

#[test]
fn 連續3次網路錯誤轉離線() {
    let detector = OfflineDetector::new();

    assert!(!detector.on_network_error());
    assert!(!detector.on_network_error());
    assert!(!detector.is_offline());

    assert!(detector.on_network_error());
    assert!(detector.is_offline());

    // 已經離線時再出錯，不會再回報「剛轉為離線」。
    assert!(!detector.on_network_error());
    assert!(detector.is_offline());
}

#[test]
fn 成功後恢復() {
    let detector = OfflineDetector::new();
    for _ in 0..tuning::OFFLINE_THRESHOLD {
        detector.on_network_error();
    }

    detector.on_success();

    assert!(!detector.is_offline());
    // 恢復後要重新累積連續錯誤。
    assert!(!detector.on_network_error());
    assert!(!detector.on_network_error());
    assert!(detector.on_network_error());
}

#[test]
fn 中間有成功就重新計算網路錯誤() {
    let detector = OfflineDetector::new();

    detector.on_network_error();
    detector.on_network_error();
    detector.on_success();
    detector.on_network_error();

    assert!(!detector.on_network_error());
    assert!(!detector.is_offline());
}

// ── ServerErrorDetector ──

#[test]
fn 連續3個5xx() {
    let detector = ServerErrorDetector::new();

    detector.on_server_error();
    detector.on_server_error();
    assert!(!detector.is_active());

    detector.on_server_error();
    assert!(detector.is_active());

    detector.on_server_error();
    assert!(detector.is_active());

    detector.on_other_response();
    assert!(!detector.is_active());
}

#[test]
fn 中間有非5xx回應就重新計算() {
    let detector = ServerErrorDetector::new();

    detector.on_server_error();
    detector.on_server_error();
    detector.on_other_response(); // 例如 304
    detector.on_server_error();
    detector.on_server_error();

    assert!(!detector.is_active());
}

#[test]
fn 長時間異常時計數不溢位() {
    let detector = ServerErrorDetector::new();

    for _ in 0..100_000 {
        detector.on_server_error();
    }

    assert!(detector.is_active());
    detector.on_other_response();
    assert!(!detector.is_active());
}
