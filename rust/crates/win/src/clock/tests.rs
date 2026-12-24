use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Time::EnumDynamicTimeZoneInformation;

use super::*;
use crate::wide::until_nul;

fn zone(name: &str) -> DYNAMIC_TIME_ZONE_INFORMATION {
    let mut found = DYNAMIC_TIME_ZONE_INFORMATION::default();
    for index in 0.. {
        // SAFETY: 指標指向有效的區域變數；索引超出範圍時回錯誤碼。
        assert_eq!(unsafe { EnumDynamicTimeZoneInformation(index, &mut found) }, ERROR_SUCCESS, "{name}");
        if until_nul(&found.TimeZoneKeyName) == name {
            break;
        }
    }
    found
}

/// 和 .NET 的 `TimeZoneInfo` 逐筆比對：每一次進出日光節約時間的前後一秒、改過規則的年份、不是整點的時差。
#[test]
fn 每個時刻的時差和dotnet一樣() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/tests/golden/time_zone_offsets.jsonl");
    let golden = std::fs::read_to_string(path).unwrap();
    let mut current = (String::new(), DYNAMIC_TIME_ZONE_INFORMATION::default());
    let mut differences = Vec::new();
    for line in golden.lines() {
        let line: serde_json::Value = serde_json::from_str(line).unwrap();
        let name = line["zone"].as_str().unwrap();
        if current.0 != name {
            current = (name.to_owned(), zone(name));
        }
        let at = DateTimeOffset::from_utc_ticks(line["at"].as_i64().unwrap());
        let expected = TimeSpan::from_mins(line["minutes"].as_i64().unwrap());
        let actual = offset_in(Some(&current.1), at);
        if actual != expected {
            differences.push(format!("{name} {at:?}: .NET {expected:?}, Rust {actual:?}"));
        }
    }
    assert!(differences.is_empty(), "{}:\n{}", differences.len(), differences.join("\n"));
}

#[test]
fn 目前時區的時差是整數分鐘而且範圍合理() {
    let clock = SystemClock;
    let limit = TimeSpan::from_hours(14);
    for at in [
        clock.utc_now(),
        DateTimeOffset::MIN,
        DateTimeOffset::from_unix_seconds(0).unwrap(),
        // .NET 能表示的最後一刻。
        DateTimeOffset::from_utc_ticks(3_155_378_975_999_999_999),
        // 不足一毫秒的部分不影響時差。
        DateTimeOffset::from_utc_ticks(638_000_000_001_234_567),
    ] {
        let offset = clock.local_offset(at);
        assert!(offset >= -limit && offset <= limit, "{at:?}: {offset:?}");
        assert_eq!(offset.ticks() % TimeSpan::TICKS_PER_MINUTE, 0, "{at:?}: {offset:?}");
    }
}

#[test]
fn 牆鐘和標準函式庫一致() {
    const NANOS_PER_TICK: u128 = 100;
    let ticks = |time: SystemTime| (time.duration_since(UNIX_EPOCH).unwrap().as_nanos() / NANOS_PER_TICK) as i64;
    let before = ticks(SystemTime::now());
    let now = SystemClock.utc_now();
    let after = ticks(SystemTime::now());

    let now = (now - DateTimeOffset::from_unix_seconds(0).unwrap()).ticks();
    assert!(before <= now && now <= after, "{before} {now} {after}");
}

#[test]
fn 計數換成tick時不溢位也不失真() {
    // 目前的 Windows 是 10 MHz，剛好就是 tick；舊機器可能是別的頻率。
    const TEN_MHZ: i64 = 10_000_000;
    const OLD_CPU: i64 = 3_579_545;
    assert_eq!(counter_to_ticks(1_234_567_890_123, TEN_MHZ), 1_234_567_890_123);
    assert_eq!(counter_to_ticks(i64::MAX, TEN_MHZ), i64::MAX);
    assert_eq!(counter_to_ticks(OLD_CPU, OLD_CPU), TimeSpan::TICKS_PER_SECOND);
    // 開機 100 年：直接乘以一千萬會溢位。
    let century = 100 * 365 * 24 * 3600;
    assert_eq!(counter_to_ticks(century * OLD_CPU + 1, OLD_CPU), century * TimeSpan::TICKS_PER_SECOND + 2);
}

#[test]
fn 單調時鐘和標準函式庫走得一樣快() {
    let clock = SystemClock;
    let (started, reference) = (clock.timestamp(), Instant::now());
    std::thread::sleep(TimeSpan::from_millis(500).to_duration());
    let (elapsed, expected) = (clock.elapsed_since(started), reference.elapsed());

    // 兩次讀取之間可能被別的程式插進來，放寬一點；單位弄錯會差好幾倍。
    assert!((elapsed.total_seconds() - expected.as_secs_f64()).abs() < 0.2, "{elapsed:?} {expected:?}");
}

#[test]
fn 等待從呼叫的那一刻起算() {
    let clock = SystemClock;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let wait = TimeSpan::from_millis(1000);

    let started = clock.timestamp();
    let delay = clock.delay(wait);
    std::thread::sleep(TimeSpan::from_millis(800).to_duration());
    runtime.block_on(delay);
    let elapsed = clock.elapsed_since(started);

    // 計時器的精度是一毫秒；上限放寬，機器忙的時候會晚醒來。從第一次 poll 才起算的話至少要 1800 毫秒。
    assert!(elapsed >= TimeSpan::from_millis(999), "{elapsed:?}");
    assert!(elapsed < TimeSpan::from_millis(1700), "{elapsed:?}");
}

#[test]
fn 不大於0的等待立刻完成而超長的不會panic() {
    let clock = SystemClock;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    runtime.block_on(clock.delay(TimeSpan::ZERO));
    runtime.block_on(clock.delay(TimeSpan::MIN));

    let short = TimeSpan::from_millis(20).to_duration();
    let endless = async { tokio::time::timeout(short, clock.delay(TimeSpan::MAX)).await };
    assert!(runtime.block_on(endless).is_err());
}
