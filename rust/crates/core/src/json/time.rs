//! JSON 裡的時間：System.Text.Json 接受的 ISO 8601 寫法與兩種輸出格式。

use std::fmt::Write as _;

use crate::time::{Civil, DateTimeOffset, TimeSpan};

/// 小數秒讀到第 7 位（一個 tick），最多可以寫 16 位，再多就不接受。
const FRACTION_DIGITS: u32 = 7;
const MAX_FRACTION_DIGITS: usize = 16;

/// `DateTimeOffset` 的時差最多 14 小時。
const MAX_OFFSET_MINUTES: i64 = 14 * 60;

const MINUTES_PER_HOUR: i64 = 60;

/// `yyyy-MM-dd`，後面可以接 `Thh:mm`、`:ss`、小數秒，再接 `Z`、`±hh:mm` 或 `±hh`。大小寫與位數都要完全符合。
/// 回傳寫下的年月日時分秒（當成 UTC）與時差；沒有寫時差時是 `None`，由呼叫端決定怎麼解讀。
pub fn parse_iso_8601(text: &str) -> Option<(DateTimeOffset, Option<TimeSpan>)> {
    let mut rest = text.as_bytes();
    let year = digits(&mut rest, 4)?;
    symbol(&mut rest, b'-')?;
    let month = digits(&mut rest, 2)?;
    symbol(&mut rest, b'-')?;
    let day = digits(&mut rest, 2)?;

    let (mut hour, mut minute, mut second, mut ticks) = (0, 0, 0, 0);
    let mut offset = None;
    if !rest.is_empty() {
        symbol(&mut rest, b'T')?;
        hour = digits(&mut rest, 2)?;
        symbol(&mut rest, b':')?;
        minute = digits(&mut rest, 2)?;
        if symbol(&mut rest, b':').is_some() {
            second = digits(&mut rest, 2)?;
            if symbol(&mut rest, b'.').is_some() {
                ticks = fraction(&mut rest)?;
            }
        }
        offset = read_offset(&mut rest)?;
    }

    let exists = (1..=12).contains(&month)
        && (1..=days_in_month(year, month)).contains(&day)
        && year > 0
        && hour < 24
        && minute < 60
        && second < 60;
    if !rest.is_empty() || !exists {
        return None;
    }
    let local = DateTimeOffset::new((year as i32, month, day), (hour, minute, second), TimeSpan::ZERO)
        .checked_add(TimeSpan::from_ticks(ticks))?;
    Some((local, offset))
}

/// 沒有寫時是 `Some(None)`；寫錯或超出範圍時是 `None`。
fn read_offset(rest: &mut &[u8]) -> Option<Option<TimeSpan>> {
    let sign = match rest {
        [] => return Some(None),
        [b'Z', tail @ ..] => {
            *rest = tail;
            return Some(Some(TimeSpan::ZERO));
        }
        [b'+', ..] => 1,
        [b'-', ..] => -1,
        _ => return None,
    };
    *rest = &rest[1..];
    let hours = i64::from(digits(rest, 2)?);
    let minutes = if symbol(rest, b':').is_some() { i64::from(digits(rest, 2)?) } else { 0 };
    let total = hours * MINUTES_PER_HOUR + minutes;
    (minutes < MINUTES_PER_HOUR && total <= MAX_OFFSET_MINUTES).then(|| Some(TimeSpan::from_mins(sign * total)))
}

/// 小數點後面的 tick；第 8 位以後捨去。小數點後面直接接時差（`:00.Z`）也算 0，同 .NET；什麼都沒有就不行。
fn fraction(rest: &mut &[u8]) -> Option<i64> {
    let count = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
    if rest.is_empty() || count > MAX_FRACTION_DIGITS {
        return None;
    }
    let (written, tail) = rest.split_at(count);
    *rest = tail;
    let padded = written.iter().copied().chain(std::iter::repeat(b'0')).take(FRACTION_DIGITS as usize);
    Some(padded.fold(0, |ticks, byte| ticks * 10 + i64::from(byte - b'0')))
}

fn digits(rest: &mut &[u8], count: usize) -> Option<u32> {
    let (written, tail) = rest.split_at_checked(count)?;
    *rest = tail;
    written.iter().try_fold(0, |value, byte| byte.is_ascii_digit().then(|| value * 10 + u32::from(byte - b'0')))
}

fn symbol(rest: &mut &[u8], expected: u8) -> Option<()> {
    *rest = rest.strip_prefix(&[expected])?;
    Some(())
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => 29,
        2 => 28,
        _ => 31,
    }
}

/// `yyyy-MM-ddTHH:mm:ss.FFFFFFFZ`，一律換成 UTC；小數秒是 0 時連小數點一起省略，有小數秒時去掉結尾的 0。
pub(super) fn utc_text(at: DateTimeOffset) -> String {
    let mut text = local_text(at.to_utc().civil());
    text.push('Z');
    text
}

/// `yyyy-MM-ddTHH:mm:ss.FFFFFFF±hh:mm`（`DateTimeOffset` 的預設寫法），保留原本的時差。
pub(super) fn offset_text(at: DateTimeOffset) -> String {
    let mut text = local_text(at.civil());
    let minutes = at.offset().ticks() / TimeSpan::TICKS_PER_MINUTE;
    let sign = if minutes < 0 { '-' } else { '+' };
    let minutes = minutes.abs();
    write!(text, "{sign}{:02}:{:02}", minutes / MINUTES_PER_HOUR, minutes % MINUTES_PER_HOUR).expect("writing text");
    text
}

fn local_text(at: Civil) -> String {
    let mut text =
        format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", at.year, at.month, at.day, at.hour, at.minute, at.second);
    if at.ticks != 0 {
        let digits = format!(".{:07}", at.ticks);
        text.push_str(digits.trim_end_matches('0'));
    }
    text
}
