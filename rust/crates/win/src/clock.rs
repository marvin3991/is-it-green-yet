//! 正式執行時的時間來源（C# 的 `TimeProvider.System` 加上 `TimeZoneInfo.Local`）。

use std::ptr;
use std::sync::LazyLock;

use iigy_core::BoxFuture;
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows_sys::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx,
};

/// FILETIME 從 1601-01-01 起算，`DateTimeOffset` 從 0001-01-01 起算，差這麼多 tick（.NET 的 `DateTime.FileTimeOffset`）。
const FILETIME_EPOCH_TICKS: i64 = 504_911_232_000_000_000;

/// 換算時區時最早只算到 FILETIME 起點之後 2 天：時差最多 14 小時，換成本地時間才不會早於起點。
const EARLIEST_CONVERTIBLE: i64 = 2 * TimeSpan::TICKS_PER_DAY;

/// 系統時鐘。沒有狀態，可以隨意複製。
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl TimeProvider for SystemClock {
    fn utc_now(&self) -> DateTimeOffset {
        let mut now = FILETIME::default();
        // SAFETY: 指標指向有效的區域變數。
        unsafe { GetSystemTimePreciseAsFileTime(&mut now) };
        DateTimeOffset::from_utc_ticks(from_filetime(now) + FILETIME_EPOCH_TICKS)
    }

    /// QueryPerformanceCounter：睡眠期間照走（喚醒偵測靠它）。標準函式庫的 `Instant` 沒有保證這一點，所以直接呼叫。
    fn timestamp(&self) -> i64 {
        let mut counter = 0;
        // SAFETY: 指標指向有效的區域變數；Windows XP 之後不會失敗。
        unsafe { QueryPerformanceCounter(&mut counter) };
        counter_to_ticks(counter, *FREQUENCY)
    }

    fn local_offset(&self, at: DateTimeOffset) -> TimeSpan {
        offset_in(None, at)
    }

    fn delay(&self, delay: TimeSpan) -> BoxFuture<'static, ()> {
        if delay <= TimeSpan::ZERO {
            return Box::pin(std::future::ready(()));
        }
        // 從呼叫的這一刻起算，不是從第一次 poll。長到算不出到期時間的等同永遠不到期。
        match tokio::time::Instant::now().checked_add(delay.to_duration()) {
            Some(due) => Box::pin(async move { tokio::time::sleep_until(due).await }),
            None => Box::pin(std::future::pending()),
        }
    }
}

/// 開機之後固定不變。
static FREQUENCY: LazyLock<i64> = LazyLock::new(|| {
    let mut frequency = 0;
    // SAFETY: 指標指向有效的區域變數；Windows XP 之後不會失敗，也不會是 0。
    unsafe { QueryPerformanceFrequency(&mut frequency) };
    frequency.max(1)
});

/// 計數換成 tick。整秒與不足一秒的部分分開算：直接乘以一千萬，計數大的時候會溢位。
fn counter_to_ticks(counter: i64, frequency: i64) -> i64 {
    let seconds = counter / frequency;
    let rest = counter % frequency;
    seconds * TimeSpan::TICKS_PER_SECOND + rest * TimeSpan::TICKS_PER_SECOND / frequency
}

/// 這一刻的時差。`zone` 是 `None` 時用系統目前的時區：每次都重問，執行中改時區立刻生效。
/// 系統依那一年的規則決定有沒有日光節約時間，過去的時間不會套用今年的規則。
fn offset_in(zone: Option<&DYNAMIC_TIME_ZONE_INFORMATION>, at: DateTimeOffset) -> TimeSpan {
    let utc = to_filetime((at.utc_ticks() - FILETIME_EPOCH_TICKS).max(EARLIEST_CONVERTIBLE));
    let zone = zone.map_or(ptr::null(), ptr::from_ref);
    let mut utc_parts = SYSTEMTIME::default();
    let mut local_parts = SYSTEMTIME::default();
    // SYSTEMTIME 只到毫秒，兩邊都從它換回來再相減，不足一毫秒的部分才會抵消。
    let mut utc_rounded = FILETIME::default();
    let mut local = FILETIME::default();
    // SAFETY: 指標都指向這個函式裡的有效變數；`zone` 是 null 表示目前的時區。
    let converted = unsafe {
        FileTimeToSystemTime(&utc, &mut utc_parts) != 0
            && SystemTimeToTzSpecificLocalTimeEx(zone, &utc_parts, &mut local_parts) != 0
            && SystemTimeToFileTime(&utc_parts, &mut utc_rounded) != 0
            && SystemTimeToFileTime(&local_parts, &mut local) != 0
    };
    // 範圍內的時間不會換算失敗；萬一失敗就當成 UTC，不讓顯示時間這件事停住引擎。
    if converted { TimeSpan::from_ticks(from_filetime(local) - from_filetime(utc_rounded)) } else { TimeSpan::ZERO }
}

const HIGH_PART_BITS: u32 = 32;

fn from_filetime(time: FILETIME) -> i64 {
    (i64::from(time.dwHighDateTime) << HIGH_PART_BITS) | i64::from(time.dwLowDateTime)
}

fn to_filetime(ticks: i64) -> FILETIME {
    // 高低各 32 位元，截斷正是要的。
    FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> HIGH_PART_BITS) as u32 }
}

#[cfg(test)]
mod tests;
