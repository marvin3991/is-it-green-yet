//! 把 API 的 status／conclusion 字串轉成顯示狀態與判定類別（Tracking/RunStateMapper.cs；spec §7.1）。
//! run 的 status／conclusion 在 schema 裡沒有 enum，遇到沒見過的值一律不 panic。
//! [`RunState::raw_value`]：完成的 run 放 conclusion，未完成的放 status；不認得時呼叫端可據此寫 error.log。
//!
//! [`RunState::label`] 依語言產生：沒有語言參數的函式用共用的目前語言（[`localization::current`]），
//! 引擎明確傳入自己設定的語言。顯示狀態與判定類別和語言無關。

use std::borrow::Cow;

use crate::is_blank;
use crate::localization::{self, AppLanguage};
use crate::models::{DisplayState, RunAttemptRecord, RunCategory, RunInfo, RunState};

const COMPLETED: &str = "completed";
const STARTUP_FAILURE: &str = "startup_failure";
const TIMED_OUT: &str = "timed_out";
const NEUTRAL: &str = "neutral";
const STALE: &str = "stale";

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

pub fn map_run_in(run: &RunInfo, language: AppLanguage) -> RunState {
    map_in(run.status.as_deref(), run.conclusion.as_deref(), language)
}

pub fn map_attempt(attempt: &RunAttemptRecord) -> RunState {
    map(attempt.status.as_deref(), attempt.conclusion.as_deref())
}

pub fn map_attempt_in(attempt: &RunAttemptRecord, language: AppLanguage) -> RunState {
    map_in(attempt.status.as_deref(), attempt.conclusion.as_deref(), language)
}

/// 同一個狀態換成另一種語言的 [`RunState::label`]（例如 App 切換語言後，沿用上一份快照的列）。
pub fn in_language(state: &RunState, language: AppLanguage) -> RunState {
    RunState { label: label(state.display, state.raw_value.as_deref(), language), ..state.clone() }
}

/// 畫面上的顯示狀態，例如「失敗（逾時）」：顯示狀態決定主要的字，原字串決定括號裡的細分（逾時、啟動失敗、neutral、stale）與未知的值。
pub fn label(display: DisplayState, raw_value: Option<&str>, language: AppLanguage) -> Cow<'static, str> {
    let text = localization::of(language);
    let fixed = match display {
        DisplayState::Queued => text.run_queued,
        DisplayState::InProgress => text.run_in_progress,
        DisplayState::Waiting => text.run_waiting,
        DisplayState::Success => text.run_succeeded,
        DisplayState::Failure => match raw_value {
            Some(TIMED_OUT) => text.run_timed_out,
            Some(STARTUP_FAILURE) => text.run_startup_failure,
            _ => text.run_failed,
        },
        DisplayState::Cancelled => text.run_cancelled,
        DisplayState::Skipped => match raw_value {
            Some(NEUTRAL) => text.run_neutral,
            Some(STALE) => text.run_stale,
            _ => text.run_skipped,
        },
        DisplayState::Unknown => match raw_value {
            None => text.run_unknown,
            Some(raw) => return localization::format(text.run_unknown_value, &[raw]).into(),
        },
    };
    fixed.into()
}

/// 只要判定類別時用這個，不必組出文字。
pub fn category_of(status: Option<&str>, conclusion: Option<&str>) -> RunCategory {
    classify(status, conclusion).1
}

/// 顯示狀態、判定類別與原始值；不配置記憶體。
pub fn classify<'a>(
    status: Option<&'a str>,
    conclusion: Option<&'a str>,
) -> (DisplayState, RunCategory, Option<&'a str>) {
    let status = none_if_blank(status);
    let conclusion = none_if_blank(conclusion);

    // startup_failure 多數官方來源放在 conclusion，少數放在 status，兩邊都認。
    if status == Some(STARTUP_FAILURE) {
        return (DisplayState::Failure, RunCategory::Failure, status);
    }

    if status != Some(COMPLETED) {
        return classify_incomplete(status);
    }

    let (display, category) = match conclusion {
        Some("success") => (DisplayState::Success, RunCategory::Success),
        Some("failure" | TIMED_OUT | STARTUP_FAILURE) => (DisplayState::Failure, RunCategory::Failure),
        Some("action_required") => (DisplayState::Waiting, RunCategory::Waiting),
        Some("cancelled") => (DisplayState::Cancelled, RunCategory::Gray),
        Some("skipped" | NEUTRAL | STALE) => (DisplayState::Skipped, RunCategory::Gray),
        // 只有 completed 而且結論不認得時才歸灰。
        _ => (DisplayState::Unknown, RunCategory::Gray),
    };
    (display, category, conclusion)
}

fn classify_incomplete(status: Option<&str>) -> (DisplayState, RunCategory, Option<&str>) {
    let (display, category) = match status {
        Some("queued" | "requested" | "pending") => (DisplayState::Queued, RunCategory::Pending),
        Some("in_progress") => (DisplayState::InProgress, RunCategory::Pending),
        Some("waiting") => (DisplayState::Waiting, RunCategory::Waiting),
        // 完成前不認得的狀態一律當未完成，避免 GitHub 新增執行中的值時整體狀態誤判成全部成功。
        _ => (DisplayState::Unknown, RunCategory::Pending),
    };
    (display, category, status)
}

fn none_if_blank(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !is_blank(value))
}
