//! 輪詢間隔（Polling/IntervalPolicy.cs；spec §6.1、§6.2、§6.4）。純函式；回 `None` 代表暫停（不排週期性輪詢）。

use crate::models::{RefreshMode, RunInfo};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tuning;

/// 不拉長時的倍率；k 只會是 1 或 STRETCH_MIN～STRETCH_MAX（spec §6.4）。
const NO_STRETCH: f64 = 1.0;

/// 單一目標錯誤退避：上次間隔 × 2（spec §6.4）。
const ERROR_BACKOFF_FACTOR: f64 = 2.0;

// 「自動更新」下拉的固定秒數選項（spec §10.3：30 秒、1 分、5 分）。
const FIXED_SECONDS_30: TimeSpan = TimeSpan::from_secs(30);
const FIXED_MINUTE_1: TimeSpan = TimeSpan::from_mins(1);
const FIXED_MINUTES_5: TimeSpan = TimeSpan::from_mins(5);

/// 低額度拉長倍率 k；`remaining_ratio` 是 `None`（還不知道額度）時回 1。
pub fn stretch_factor(remaining_ratio: Option<f64>) -> f64 {
    match remaining_ratio {
        // ratio = 0（或不合理的負值）直接用上限，避免除以 0。
        Some(ratio) if ratio <= 0.0 => tuning::STRETCH_MAX,
        Some(ratio) if ratio < tuning::LOW_QUOTA_RATIO => {
            (tuning::LOW_QUOTA_RATIO / ratio).clamp(tuning::STRETCH_MIN, tuning::STRETCH_MAX)
        }
        // NaN（例如 limit 為 0 算不出比例）和還不知道額度一樣，不拉長。
        _ => NO_STRETCH,
    }
}

/// max(所有 run 的 created_at 與 updated_at, pushed_at)；都沒有回 `None`。
pub fn last_activity<'a>(
    runs: impl IntoIterator<Item = &'a RunInfo>,
    pushed_at: Option<DateTimeOffset>,
) -> Option<DateTimeOffset> {
    // DateTimeOffset 依實際時刻比較，時區不同也正確。
    runs.into_iter().map(|run| run.updated_at.max(run.created_at)).chain(pushed_at).max()
}

pub fn repo_runs_interval(
    repo_running: bool,
    last_activity: Option<DateTimeOffset>,
    now: DateTimeOffset,
    mode: RefreshMode,
    k: f64,
    locked: bool,
) -> Option<TimeSpan> {
    if mode == RefreshMode::Paused {
        return None;
    }

    // 固定秒數模式：base 換成該秒數，有 run 在跑也一樣（spec §6.2）。
    let base_interval = fixed_mode_interval(mode).unwrap_or_else(|| {
        if repo_running { tuning::ACTIVE_REPO_INTERVAL } else { quiet_interval(last_activity, now) }
    });
    Some(stretch(base_interval, k, locked))
}

/// `follows_refresh_mode`：`true` 時（push 探測），固定模式改用該模式的秒數。`base_interval` 不大於 0 時 panic。
pub fn periodic(
    base_interval: TimeSpan,
    mode: RefreshMode,
    k: f64,
    locked: bool,
    follows_refresh_mode: bool,
) -> Option<TimeSpan> {
    assert!(base_interval > TimeSpan::ZERO, "base_interval must be greater than zero");
    if mode == RefreshMode::Paused {
        return None;
    }

    let fixed = fixed_mode_interval(mode).filter(|_| follows_refresh_mode);
    Some(stretch(fixed.unwrap_or(base_interval), k, locked))
}

/// max(normal, min(previous × 2, REPO_ERROR_BACKOFF_MAX × k))：退避後不會比正常間隔短。`normal` 不大於 0 時 panic。
pub fn error_backoff(normal: TimeSpan, previous: TimeSpan, k: f64) -> TimeSpan {
    assert!(normal > TimeSpan::ZERO, "normal must be greater than zero");
    let cap = multiply(tuning::REPO_ERROR_BACKOFF_MAX, normalize_stretch(k));
    let previous = previous.max(TimeSpan::ZERO);

    // 先和上限比再加倍，previous 很大時不會溢位。
    let doubled = if previous >= cap { cap } else { previous * ERROR_BACKOFF_FACTOR };
    doubled.min(cap).max(normal)
}

/// 30 秒／1 分／5 分模式的秒數；`Auto` 與 `Paused` 回 `None`。
pub fn fixed_mode_interval(mode: RefreshMode) -> Option<TimeSpan> {
    match mode {
        RefreshMode::Seconds30 => Some(FIXED_SECONDS_30),
        RefreshMode::Minute1 => Some(FIXED_MINUTE_1),
        RefreshMode::Minutes5 => Some(FIXED_MINUTES_5),
        RefreshMode::Auto | RefreshMode::Paused => None,
    }
}

/// 安靜公式：clamp((now − last_activity) ÷ QUIET_DIVISOR, QUIET_MIN, QUIET_MAX)。
fn quiet_interval(last_activity: Option<DateTimeOffset>, now: DateTimeOffset) -> TimeSpan {
    // 都沒有活動時視為「很久以前」，直接用上限。
    let Some(last) = last_activity else {
        return tuning::QUIET_MAX;
    };

    // GitHub 的時間戳比本機快（時鐘誤差）時，經過時間視為 0。
    let elapsed = (now - last).max(TimeSpan::ZERO);
    (elapsed / tuning::QUIET_DIVISOR).clamp(tuning::QUIET_MIN, tuning::QUIET_MAX)
}

/// interval = base × k；鎖定時不短於 `LOCKED_MIN_INTERVAL`。
fn stretch(base_interval: TimeSpan, k: f64, locked: bool) -> TimeSpan {
    let interval = multiply(base_interval, normalize_stretch(k));
    if locked { interval.max(tuning::LOCKED_MIN_INTERVAL) } else { interval }
}

/// k 的合理範圍是 1～STRETCH_MAX（spec §6.4）。小於 1 或 NaN 會讓間隔變短、甚至變成 0，一律當成 1；
/// 超過上限（含無限大）當成上限。
fn normalize_stretch(k: f64) -> f64 {
    if k.is_nan() {
        return NO_STRETCH;
    }
    k.clamp(NO_STRETCH, tuning::STRETCH_MAX)
}

/// 乘上倍率；結果超出 `TimeSpan` 範圍時取最大值，不 panic。
fn multiply(value: TimeSpan, factor: f64) -> TimeSpan {
    if value.ticks() as f64 >= TimeSpan::MAX.ticks() as f64 / factor { TimeSpan::MAX } else { value * factor }
}
