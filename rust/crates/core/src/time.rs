//! C# 版從 .NET 拿到的時間型別：`TimeSpan`、`DateTimeOffset`、`TimeProvider`。
//! 一律以 100 奈秒為單位（.NET 的 tick），捨入才會和 C# 版相同。`TimeSpan` 有正負，「還沒到時間」的判斷才寫得出來
//! （std 的 `Duration`、`Instant` 相減會停在 0，照翻會讓所有退避立刻到期）。

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::iter::Sum;
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub};
use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};

use crate::BoxFuture;

/// 有正負的時間長度，範圍同 `System.TimeSpan`。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct TimeSpan(i64);

impl TimeSpan {
    pub const TICKS_PER_MILLISECOND: i64 = 10_000;
    pub const TICKS_PER_SECOND: i64 = 1_000 * Self::TICKS_PER_MILLISECOND;
    pub const TICKS_PER_MINUTE: i64 = 60 * Self::TICKS_PER_SECOND;
    pub const TICKS_PER_HOUR: i64 = 60 * Self::TICKS_PER_MINUTE;
    pub const TICKS_PER_DAY: i64 = 24 * Self::TICKS_PER_HOUR;
    pub const ZERO: Self = Self(0);
    pub const MAX: Self = Self(i64::MAX);
    pub const MIN: Self = Self(i64::MIN);

    pub const fn from_ticks(ticks: i64) -> Self {
        Self(ticks)
    }

    pub const fn from_millis(millis: i64) -> Self {
        Self(millis * Self::TICKS_PER_MILLISECOND)
    }

    pub const fn from_secs(secs: i64) -> Self {
        Self(secs * Self::TICKS_PER_SECOND)
    }

    pub const fn from_mins(mins: i64) -> Self {
        Self(mins * Self::TICKS_PER_MINUTE)
    }

    pub const fn from_hours(hours: i64) -> Self {
        Self(hours * Self::TICKS_PER_HOUR)
    }

    pub const fn from_days(days: i64) -> Self {
        Self(days * Self::TICKS_PER_DAY)
    }

    /// `TimeSpan.FromSeconds(double)`：不足一個 tick 的部分捨去，不是四捨五入。
    pub fn from_secs_f64(secs: f64) -> Self {
        Self::from_f64_ticks(secs * Self::TICKS_PER_SECOND as f64)
    }

    pub const fn ticks(self) -> i64 {
        self.0
    }

    pub fn total_milliseconds(self) -> f64 {
        self.0 as f64 / Self::TICKS_PER_MILLISECOND as f64
    }

    pub fn total_seconds(self) -> f64 {
        self.0 as f64 / Self::TICKS_PER_SECOND as f64
    }

    pub fn total_minutes(self) -> f64 {
        self.0 as f64 / Self::TICKS_PER_MINUTE as f64
    }

    pub fn total_hours(self) -> f64 {
        self.0 as f64 / Self::TICKS_PER_HOUR as f64
    }

    pub fn total_days(self) -> f64 {
        self.0 as f64 / Self::TICKS_PER_DAY as f64
    }

    pub fn checked_add(self, rhs: Self) -> Option<Self> {
        self.0.checked_add(rhs.0).map(Self)
    }

    /// 給作業系統的等待用：負的當成 0。
    pub fn to_duration(self) -> Duration {
        let ticks = self.0.max(0) as u64;
        let per_second = Self::TICKS_PER_SECOND as u64;
        Duration::new(ticks / per_second, (ticks % per_second) as u32 * NANOS_PER_TICK)
    }

    /// NaN 或超出範圍時 panic，和 .NET 丟例外的情況相同。
    fn from_f64_ticks(ticks: f64) -> Self {
        assert!(ticks >= i64::MIN as f64 && ticks <= i64::MAX as f64, "TimeSpan overflow");
        Self(ticks as i64)
    }
}

const NANOS_PER_TICK: u32 = 100;

impl Add for TimeSpan {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0.checked_add(rhs.0).expect("TimeSpan overflow"))
    }
}

impl AddAssign for TimeSpan {
    fn add_assign(&mut self, rhs: Self) {
        *self = *self + rhs;
    }
}

impl Sub for TimeSpan {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0.checked_sub(rhs.0).expect("TimeSpan overflow"))
    }
}

impl Neg for TimeSpan {
    type Output = Self;
    fn neg(self) -> Self {
        Self(self.0.checked_neg().expect("TimeSpan overflow"))
    }
}

/// .NET 在這裡用「四捨六入五成雙」（`Math.Round`）。
impl Mul<f64> for TimeSpan {
    type Output = Self;
    fn mul(self, factor: f64) -> Self {
        Self::from_f64_ticks((self.0 as f64 * factor).round_ties_even())
    }
}

impl Div<f64> for TimeSpan {
    type Output = Self;
    fn div(self, divisor: f64) -> Self {
        Self::from_f64_ticks((self.0 as f64 / divisor).round_ties_even())
    }
}

/// 兩段時間的比值。
impl Div for TimeSpan {
    type Output = f64;
    fn div(self, rhs: Self) -> f64 {
        self.0 as f64 / rhs.0 as f64
    }
}

impl Sum for TimeSpan {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::ZERO, Add::add)
    }
}

impl fmt::Debug for TimeSpan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}s", self.total_seconds())
    }
}

/// 某個時區的年月日時分秒，給顯示與記錄用。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Civil {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 不足一秒的部分，100 奈秒為單位。
    pub ticks: u32,
}

/// 一個時刻，加上寫下它時的時差。比較、相等與雜湊只看時刻，同 .NET。
#[derive(Clone, Copy)]
pub struct DateTimeOffset {
    /// 從 0001-01-01T00:00:00Z 起算的 tick。
    utc_ticks: i64,
    offset_minutes: i32,
}

/// 0001-01-01 到 1970-01-01 的 tick。
const UNIX_EPOCH_TICKS: i64 = 621_355_968_000_000_000;

/// `DateTime.MaxValue.Ticks`。
const MAX_TICKS: i64 = 3_155_378_975_999_999_999;

/// `DateTimeOffset` 的時差最多 14 小時。
const MAX_OFFSET_SECONDS: i32 = 14 * 3600;

const NANOS_PER_SECOND: u32 = 1_000_000_000;

impl DateTimeOffset {
    /// `DateTimeOffset.MinValue`。
    pub const MIN: Self = Self { utc_ticks: 0, offset_minutes: 0 };

    /// 日期不存在時 panic，只給寫死的值用。
    pub fn new(date: (i32, u32, u32), time: (u32, u32, u32), offset: TimeSpan) -> Self {
        let local = NaiveDate::from_ymd_opt(date.0, date.1, date.2)
            .and_then(|day| day.and_hms_opt(time.0, time.1, time.2))
            .expect("valid date");
        let offset_minutes = (offset.0 / TimeSpan::TICKS_PER_MINUTE) as i32;
        Self {
            offset_minutes,
            ..Self::from_utc_ticks(
                local.and_utc().timestamp() * TimeSpan::TICKS_PER_SECOND - offset.0 + UNIX_EPOCH_TICKS,
            )
        }
    }

    pub fn from_utc_ticks(utc_ticks: i64) -> Self {
        assert!((0..=MAX_TICKS).contains(&utc_ticks), "date out of range");
        Self { utc_ticks, offset_minutes: 0 }
    }

    /// 超出 .NET 能表示的範圍（0001～9999 年）時是 `None`。
    pub fn from_unix_seconds(seconds: i64) -> Option<Self> {
        let ticks = seconds.checked_mul(TimeSpan::TICKS_PER_SECOND)?.checked_add(UNIX_EPOCH_TICKS)?;
        (0..=MAX_TICKS).contains(&ticks).then(|| Self::from_utc_ticks(ticks))
    }

    pub const fn to_unix_seconds(self) -> i64 {
        (self.utc_ticks - UNIX_EPOCH_TICKS).div_euclid(TimeSpan::TICKS_PER_SECOND)
    }

    pub const fn utc_ticks(self) -> i64 {
        self.utc_ticks
    }

    pub const fn offset(self) -> TimeSpan {
        TimeSpan::from_mins(self.offset_minutes as i64)
    }

    /// 同一個時刻，換成另一個時差。
    pub fn to_offset(self, offset: TimeSpan) -> Self {
        Self { offset_minutes: (offset.0 / TimeSpan::TICKS_PER_MINUTE) as i32, ..self }
    }

    pub fn to_utc(self) -> Self {
        self.to_offset(TimeSpan::ZERO)
    }

    /// 超出範圍時是 `None`（.NET 丟例外）。
    pub fn checked_add(self, delta: TimeSpan) -> Option<Self> {
        let ticks = self.utc_ticks.checked_add(delta.0)?;
        (0..=MAX_TICKS).contains(&ticks).then_some(Self { utc_ticks: ticks, ..self })
    }

    fn local(self) -> DateTime<Utc> {
        let unix = self.utc_ticks + self.offset().0 - UNIX_EPOCH_TICKS;
        let secs = unix.div_euclid(TimeSpan::TICKS_PER_SECOND);
        let nanos = unix.rem_euclid(TimeSpan::TICKS_PER_SECOND) as u32 * NANOS_PER_TICK;
        DateTime::from_timestamp(secs, nanos).expect("in range")
    }

    /// 以寫下它時的時差表示的年月日時分秒。
    pub fn civil(self) -> Civil {
        let local = self.local();
        Civil {
            year: local.year(),
            month: local.month(),
            day: local.day(),
            hour: local.hour(),
            minute: local.minute(),
            second: local.second(),
            ticks: local.nanosecond() / NANOS_PER_TICK,
        }
    }

    /// `HH:mm`，以寫下它時的時差表示。
    pub fn hour_minute(self) -> String {
        let at = self.civil();
        format!("{:02}:{:02}", at.hour, at.minute)
    }

    /// .NET 的 "O" 往返格式，一律 UTC：`2026-10-24T02:00:00.0000000+00:00`。位數固定，SQL 的字串比較就等於時間比較。
    pub fn to_utc_round_trip(self) -> String {
        let at = self.to_utc().civil();
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:07}+00:00",
            at.year, at.month, at.day, at.hour, at.minute, at.second, at.ticks
        )
    }

    /// 讀 [`Self::to_utc_round_trip`] 寫的內容，以及 .NET 也接受的其他 RFC 3339 寫法；保留原本的時差。
    pub fn parse(text: &str) -> Option<Self> {
        let parsed = DateTime::parse_from_rfc3339(text).ok()?;
        // chrono 接受閏秒與任何時差，.NET 不接受。
        let nanos = parsed.timestamp_subsec_nanos();
        let offset_seconds = parsed.offset().local_minus_utc();
        if nanos >= NANOS_PER_SECOND || offset_seconds.abs() > MAX_OFFSET_SECONDS {
            return None;
        }
        let ticks =
            parsed.timestamp() * TimeSpan::TICKS_PER_SECOND + i64::from(nanos / NANOS_PER_TICK) + UNIX_EPOCH_TICKS;
        let local = ticks + TimeSpan::from_secs(offset_seconds.into()).0;
        ((0..=MAX_TICKS).contains(&ticks) && (0..=MAX_TICKS).contains(&local))
            .then_some(Self { utc_ticks: ticks, offset_minutes: offset_seconds / 60 })
    }
}

impl PartialEq for DateTimeOffset {
    fn eq(&self, other: &Self) -> bool {
        self.utc_ticks == other.utc_ticks
    }
}

impl Eq for DateTimeOffset {}

impl PartialOrd for DateTimeOffset {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DateTimeOffset {
    fn cmp(&self, other: &Self) -> Ordering {
        self.utc_ticks.cmp(&other.utc_ticks)
    }
}

impl Hash for DateTimeOffset {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.utc_ticks.hash(state);
    }
}

impl Add<TimeSpan> for DateTimeOffset {
    type Output = Self;
    fn add(self, rhs: TimeSpan) -> Self {
        self.checked_add(rhs).expect("date overflow")
    }
}

impl Sub<TimeSpan> for DateTimeOffset {
    type Output = Self;
    fn sub(self, rhs: TimeSpan) -> Self {
        self + -rhs
    }
}

impl Sub for DateTimeOffset {
    type Output = TimeSpan;
    fn sub(self, rhs: Self) -> TimeSpan {
        TimeSpan(self.utc_ticks - rhs.utc_ticks)
    }
}

impl fmt::Debug for DateTimeOffset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_utc_round_trip())
    }
}

/// 時間來源。牆鐘與單調時鐘分開，測試才能模擬「系統時間被往回調、單調時鐘照走」。
pub trait TimeProvider: Send + Sync {
    fn utc_now(&self) -> DateTimeOffset;

    /// 單調時鐘，以 tick 為單位；睡眠期間也要照走（`spec §6.5` 的喚醒偵測靠它）。
    fn timestamp(&self) -> i64;

    /// `at` 這一刻本地時區的時差（含日光節約時間）。每次都重問系統，執行中改時區才會生效。
    fn local_offset(&self, at: DateTimeOffset) -> TimeSpan;

    /// `delay` 之後完成；不大於 0 時立刻完成。丟掉就取消計時器。
    fn delay(&self, delay: TimeSpan) -> BoxFuture<'static, ()>;

    /// 從 `started` 到現在；`started` 在未來時是負的。
    fn elapsed_since(&self, started: i64) -> TimeSpan {
        self.elapsed_between(started, self.timestamp())
    }

    fn elapsed_between(&self, started: i64, ended: i64) -> TimeSpan {
        TimeSpan(ended - started)
    }

    /// 換成本地時區。
    fn to_local(&self, at: DateTimeOffset) -> DateTimeOffset {
        at.to_offset(self.local_offset(at))
    }

    fn local_now(&self) -> DateTimeOffset {
        self.to_local(self.utc_now())
    }
}
