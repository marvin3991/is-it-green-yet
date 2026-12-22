//! Polling/IntervalPolicy.cs (spec §6.1, §6.2, §6.4). None means paused.

use crate::models::{RefreshMode, RunInfo};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tuning;

const NO_STRETCH: f64 = 1.0;
const ERROR_BACKOFF_FACTOR: f64 = 2.0;

/// Low quota factor k; None (quota not known yet) and NaN give 1.
pub fn stretch_factor(remaining_ratio: Option<f64>) -> f64 {
    match remaining_ratio {
        Some(ratio) if ratio <= 0.0 => tuning::STRETCH_MAX,
        Some(ratio) if ratio < tuning::LOW_QUOTA_RATIO => {
            (tuning::LOW_QUOTA_RATIO / ratio).clamp(tuning::STRETCH_MIN, tuning::STRETCH_MAX)
        }
        _ => NO_STRETCH,
    }
}

/// max(created_at and updated_at of every run, pushed_at).
pub fn last_activity<'a>(
    runs: impl IntoIterator<Item = &'a RunInfo>,
    pushed_at: Option<DateTimeOffset>,
) -> Option<DateTimeOffset> {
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

    // A fixed mode replaces the base, also while a run is in progress.
    let base = fixed_mode_interval(mode).unwrap_or_else(|| {
        if repo_running { tuning::ACTIVE_REPO_INTERVAL } else { quiet_interval(last_activity, now) }
    });
    Some(stretch(base, k, locked))
}

/// `follows_refresh_mode`: a fixed mode replaces the base (push probe). Panics if base ≤ 0.
pub fn periodic(
    base: TimeSpan,
    mode: RefreshMode,
    k: f64,
    locked: bool,
    follows_refresh_mode: bool,
) -> Option<TimeSpan> {
    assert!(base > TimeSpan::ZERO, "base interval must be positive");
    if mode == RefreshMode::Paused {
        return None;
    }

    let fixed = fixed_mode_interval(mode).filter(|_| follows_refresh_mode);
    Some(stretch(fixed.unwrap_or(base), k, locked))
}

/// max(normal, min(previous × 2, max × k)). Panics if normal ≤ 0.
pub fn error_backoff(normal: TimeSpan, previous: TimeSpan, k: f64) -> TimeSpan {
    assert!(normal > TimeSpan::ZERO, "normal interval must be positive");
    let cap = multiply(tuning::REPO_ERROR_BACKOFF_MAX, normalize_stretch(k));
    let previous = previous.max(TimeSpan::ZERO);

    // Compare before doubling: a huge previous value must not overflow.
    let doubled = if previous >= cap { cap } else { previous * ERROR_BACKOFF_FACTOR };
    doubled.min(cap).max(normal)
}

pub fn fixed_mode_interval(mode: RefreshMode) -> Option<TimeSpan> {
    match mode {
        RefreshMode::Seconds30 => Some(TimeSpan::from_secs(30)),
        RefreshMode::Minute1 => Some(TimeSpan::from_mins(1)),
        RefreshMode::Minutes5 => Some(TimeSpan::from_mins(5)),
        RefreshMode::Auto | RefreshMode::Paused => None,
    }
}

/// clamp((now − last_activity) ÷ QUIET_DIVISOR, QUIET_MIN, QUIET_MAX).
fn quiet_interval(last_activity: Option<DateTimeOffset>, now: DateTimeOffset) -> TimeSpan {
    match last_activity {
        None => tuning::QUIET_MAX,
        Some(last) => {
            ((now - last).max(TimeSpan::ZERO) / tuning::QUIET_DIVISOR).clamp(tuning::QUIET_MIN, tuning::QUIET_MAX)
        }
    }
}

fn stretch(base: TimeSpan, k: f64, locked: bool) -> TimeSpan {
    let interval = multiply(base, normalize_stretch(k));
    if locked { interval.max(tuning::LOCKED_MIN_INTERVAL) } else { interval }
}

/// k must be 1 to STRETCH_MAX: smaller values and NaN become 1.
fn normalize_stretch(k: f64) -> f64 {
    if k.is_nan() {
        return NO_STRETCH;
    }
    k.clamp(NO_STRETCH, tuning::STRETCH_MAX)
}

/// Saturates instead of overflowing.
fn multiply(value: TimeSpan, factor: f64) -> TimeSpan {
    if value.ticks() as f64 >= TimeSpan::MAX.ticks() as f64 / factor { TimeSpan::MAX } else { value * factor }
}
