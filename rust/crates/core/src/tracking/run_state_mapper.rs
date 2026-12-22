//! Tracking/RunStateMapper.cs (spec §7.1). Unknown values never fail.

use std::borrow::Cow;

use crate::is_blank;
use crate::localization::{self, AppLanguage};
use crate::models::{DisplayState, RunAttemptRecord, RunCategory, RunInfo, RunState};

const COMPLETED: &str = "completed";
const STARTUP_FAILURE: &str = "startup_failure";
const TIMED_OUT: &str = "timed_out";
const NEUTRAL: &str = "neutral";
const STALE: &str = "stale";

/// Uses the shared current language.
pub fn map(status: Option<&str>, conclusion: Option<&str>) -> RunState {
    map_in(status, conclusion, localization::current())
}

pub fn map_in(status: Option<&str>, conclusion: Option<&str>, language: AppLanguage) -> RunState {
    let (display, category, raw) = classify(status, conclusion);
    RunState { display, category, label: label(display, raw, language), raw_value: raw.map(str::to_owned) }
}

pub fn map_run(run: &RunInfo) -> RunState {
    map(run.status.as_deref(), run.conclusion.as_deref())
}

pub fn map_attempt(attempt: &RunAttemptRecord) -> RunState {
    map(attempt.status.as_deref(), attempt.conclusion.as_deref())
}

/// The same state with the label in another language.
pub fn in_language(state: &RunState, language: AppLanguage) -> RunState {
    RunState { label: label(state.display, state.raw_value.as_deref(), language), ..state.clone() }
}

pub fn label(display: DisplayState, raw_value: Option<&str>, language: AppLanguage) -> Cow<'static, str> {
    let table = localization::of(language);
    let fixed = match display {
        DisplayState::Queued => table.run_queued,
        DisplayState::InProgress => table.run_in_progress,
        DisplayState::Waiting => table.run_waiting,
        DisplayState::Success => table.run_succeeded,
        DisplayState::Failure => match raw_value {
            Some(TIMED_OUT) => table.run_timed_out,
            Some(STARTUP_FAILURE) => table.run_startup_failure,
            _ => table.run_failed,
        },
        DisplayState::Cancelled => table.run_cancelled,
        DisplayState::Skipped => match raw_value {
            Some(NEUTRAL) => table.run_neutral,
            Some(STALE) => table.run_stale,
            _ => table.run_skipped,
        },
        DisplayState::Unknown => match raw_value {
            None => table.run_unknown,
            Some(raw) => return localization::format(table.run_unknown_value, &[raw]).into(),
        },
    };
    fixed.into()
}

pub fn category_of(status: Option<&str>, conclusion: Option<&str>) -> RunCategory {
    classify(status, conclusion).1
}

/// Display state, category and the raw value; no allocation, for callers that need no label.
pub fn classify<'a>(
    status: Option<&'a str>,
    conclusion: Option<&'a str>,
) -> (DisplayState, RunCategory, Option<&'a str>) {
    let status = status.filter(|s| !is_blank(s));
    let conclusion = conclusion.filter(|c| !is_blank(c));

    // Most official sources put startup_failure in conclusion, a few in status.
    if status == Some(STARTUP_FAILURE) {
        return (DisplayState::Failure, RunCategory::Failure, status);
    }

    if status != Some(COMPLETED) {
        let (display, category) = match status {
            Some("queued" | "requested" | "pending") => (DisplayState::Queued, RunCategory::Pending),
            Some("in_progress") => (DisplayState::InProgress, RunCategory::Pending),
            Some("waiting") => (DisplayState::Waiting, RunCategory::Waiting),
            // An unknown status before completion counts as not finished.
            _ => (DisplayState::Unknown, RunCategory::Pending),
        };
        return (display, category, status);
    }

    let (display, category) = match conclusion {
        Some("success") => (DisplayState::Success, RunCategory::Success),
        Some("failure" | TIMED_OUT | STARTUP_FAILURE) => (DisplayState::Failure, RunCategory::Failure),
        Some("action_required") => (DisplayState::Waiting, RunCategory::Waiting),
        Some("cancelled") => (DisplayState::Cancelled, RunCategory::Gray),
        Some("skipped" | NEUTRAL | STALE) => (DisplayState::Skipped, RunCategory::Gray),
        _ => (DisplayState::Unknown, RunCategory::Gray),
    };
    (display, category, conclusion)
}
