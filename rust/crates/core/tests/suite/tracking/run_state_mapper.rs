//! Tracking/RunStateMapperTests.cs。

use iigy_core::models::{DisplayState as D, RunAttemptRecord, RunCategory as C, RunInfo};
use iigy_core::tracking::{map, map_attempt, map_run};

use super::samples::{now, some, template_run};

#[test]
fn 每一種status與conclusion都對應到spec的顯示狀態() {
    for (status, conclusion, display, category, label) in [
        (Some("queued"), None, D::Queued, C::Pending, "排隊"),
        (Some("requested"), None, D::Queued, C::Pending, "排隊"),
        (Some("pending"), None, D::Queued, C::Pending, "排隊"),
        (Some("in_progress"), None, D::InProgress, C::Pending, "進行中"),
        (Some("waiting"), None, D::Waiting, C::Waiting, "等待核准"),
        (Some("completed"), Some("action_required"), D::Waiting, C::Waiting, "等待核准"),
        (Some("completed"), Some("success"), D::Success, C::Success, "成功"),
        (Some("completed"), Some("failure"), D::Failure, C::Failure, "失敗"),
        (Some("completed"), Some("timed_out"), D::Failure, C::Failure, "失敗（逾時）"),
        (Some("completed"), Some("startup_failure"), D::Failure, C::Failure, "失敗（啟動失敗）"),
        (Some("startup_failure"), None, D::Failure, C::Failure, "失敗（啟動失敗）"),
        (Some("startup_failure"), Some("startup_failure"), D::Failure, C::Failure, "失敗（啟動失敗）"),
        (Some("completed"), Some("cancelled"), D::Cancelled, C::Gray, "取消"),
        (Some("completed"), Some("skipped"), D::Skipped, C::Gray, "略過"),
        (Some("completed"), Some("neutral"), D::Skipped, C::Gray, "略過（neutral）"),
        (Some("completed"), Some("stale"), D::Skipped, C::Gray, "略過（stale）"),
        (Some("completed"), None, D::Unknown, C::Gray, "未知"),
        (Some("completed"), Some("brand_new"), D::Unknown, C::Gray, "未知（brand_new）"),
        (Some("brand_new_status"), None, D::Unknown, C::Pending, "未知（brand_new_status）"),
        (None, None, D::Unknown, C::Pending, "未知"),
    ] {
        let state = map(status, conclusion);

        assert_eq!((display, category, label), (state.display, state.category, &*state.label));
    }
}

#[test]
fn 大小寫不同的值不認得且完成前當未完成() {
    for status in ["COMPLETED", "Completed"] {
        let state = map(Some(status), Some("success"));

        assert_eq!((D::Unknown, C::Pending), (state.display, state.category), "{status}");
    }
}

#[test]
fn 空字串當成null() {
    for (status, conclusion, category) in
        [("", None, C::Pending), ("  ", None, C::Pending), ("completed", Some(""), C::Gray)]
    {
        let state = map(Some(status), conclusion);

        assert_eq!((D::Unknown, category), (state.display, state.category));
        assert_eq!("未知", state.label);
        assert_eq!(None, state.raw_value);
    }
}

#[test]
fn 完成的run以conclusion為原始值未完成的以status為原始值() {
    let raw = |status, conclusion| map(Some(status), conclusion).raw_value;

    assert_eq!(some("timed_out"), raw("completed", Some("timed_out")));
    assert_eq!(some("in_progress"), raw("in_progress", None));
    assert_eq!(some("brand_new"), raw("completed", Some("brand_new")));
    assert_eq!(some("brand_new_status"), raw("brand_new_status", None));
}

#[test]
fn 未完成狀態不看conclusion() {
    let state = map(Some("in_progress"), Some("failure"));

    assert_eq!((D::InProgress, C::Pending), (state.display, state.category));
}

#[test]
fn 只有成功失敗與灰色算完成() {
    for conclusion in ["success", "failure", "cancelled", "brand_new"] {
        assert!(map(Some("completed"), Some(conclusion)).is_completed(), "{conclusion}");
    }
    assert!(!map(Some("completed"), Some("action_required")).is_completed());
    assert!(!map(Some("waiting"), None).is_completed());
    assert!(!map(Some("in_progress"), None).is_completed());
    assert!(!map(None, None).is_completed());
}

#[test]
fn RunInfo與attempt紀錄用同一套對應() {
    let run = RunInfo { status: some("completed"), conclusion: some("timed_out"), ..template_run() };
    let attempt = RunAttemptRecord {
        run_id: 1,
        attempt: 1,
        status: some("completed"),
        conclusion: some("cancelled"),
        run_started_at: Some(now()),
        updated_at: now(),
    };

    assert_eq!("失敗（逾時）", map_run(&run).label);
    assert_eq!(D::Cancelled, map_attempt(&attempt).display);
}
