//! Tracking/DurationEstimator.cs (spec §8).

use super::run_state_mapper::classify;
use crate::models::{DisplayState, RunInfo};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tuning;

/// Elapsed time and estimate of a run in progress; without enough samples only `elapsed` is set.
#[derive(Clone, Debug, PartialEq)]
pub struct EtaInfo {
    pub elapsed: TimeSpan,
    pub median: Option<TimeSpan>,
    pub remaining: Option<TimeSpan>,
    pub overrun: Option<TimeSpan>,
    pub progress: Option<f64>,
}

const PROGRESS_EMPTY: f64 = 0.0;
const PROGRESS_FULL: f64 = 1.0;

/// updated_at − (run_started_at ?? created_at); None while not completed, negative becomes 0.
pub fn completed_duration(run: &RunInfo) -> Option<TimeSpan> {
    let (_, category, _) = classify(run.status.as_deref(), run.conclusion.as_deref());
    category.is_completed().then(|| non_negative(run.updated_at - start_of(run)))
}

/// Median of the latest ETA_SAMPLE_SIZE samples; None with fewer than ETA_MIN_SAMPLES.
pub fn median(samples_newest_first: &[TimeSpan]) -> Option<TimeSpan> {
    let mut recent: Vec<TimeSpan> =
        samples_newest_first.iter().take(tuning::ETA_SAMPLE_SIZE).map(|sample| non_negative(*sample)).collect();
    if recent.len() < tuning::ETA_MIN_SAMPLES {
        return None;
    }

    recent.sort_unstable();
    let middle = recent.len() / 2;
    let upper = recent[middle];
    if !recent.len().is_multiple_of(2) {
        return Some(upper);
    }

    // Neither is negative, so lower + (upper − lower) / 2 cannot overflow.
    let lower = recent[middle - 1];
    Some(TimeSpan::from_ticks(lower.ticks() + (upper.ticks() - lower.ticks()) / 2))
}

/// Only runs in progress have an estimate.
pub fn estimate(run: &RunInfo, samples_newest_first: &[TimeSpan], now: DateTimeOffset) -> Option<EtaInfo> {
    let (display, _, _) = classify(run.status.as_deref(), run.conclusion.as_deref());
    if display != DisplayState::InProgress {
        return None;
    }

    // GitHub's clock can be ahead of ours; elapsed must not be negative.
    let elapsed = non_negative(now - start_of(run));
    let Some(median) = median(samples_newest_first) else {
        return Some(EtaInfo { elapsed, median: None, remaining: None, overrun: None, progress: None });
    };

    if elapsed > median {
        return Some(EtaInfo {
            elapsed,
            median: Some(median),
            remaining: None,
            overrun: Some(elapsed - median),
            progress: Some(PROGRESS_FULL),
        });
    }

    // With a median of 0, elapsed is 0 too: treat it as due, not as 0 ÷ 0.
    let progress = if median == TimeSpan::ZERO {
        PROGRESS_FULL
    } else {
        (elapsed.ticks() as f64 / median.ticks() as f64).clamp(PROGRESS_EMPTY, PROGRESS_FULL)
    };
    Some(EtaInfo {
        elapsed,
        median: Some(median),
        remaining: Some(median - elapsed),
        overrun: None,
        progress: Some(progress),
    })
}

/// How long a queued run has been waiting. Does not look at run_attempt.
pub fn queued_duration(run: &RunInfo, now: DateTimeOffset) -> TimeSpan {
    non_negative(now - start_of(run))
}

/// A rerun resets run_started_at, so this is the latest attempt.
fn start_of(run: &RunInfo) -> DateTimeOffset {
    run.run_started_at.unwrap_or(run.created_at)
}

fn non_negative(value: TimeSpan) -> TimeSpan {
    value.max(TimeSpan::ZERO)
}
