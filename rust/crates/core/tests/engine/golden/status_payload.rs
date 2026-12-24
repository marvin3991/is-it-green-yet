use std::collections::HashMap;
use std::sync::Arc;

use iigy_core::auth::AuthStatus;
use iigy_core::engine::{CancellingInfo, LoadingProgress, MonitorEngine, MonitorSnapshot};
use iigy_core::filtering::RunRow;
use iigy_core::models::{ConnectionIssue, OverallState, RefreshMode, RunInfo};
use iigy_core::status::status_json;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::{StatusSummary, map_run};
use iigy_test_support::engine_harness::start;
use serde_json::Value;

use super::{assert_no_differences, lines};
use crate::status::{main_list_row, snapshot};

#[test]
fn 狀態表的內容和csharp版相同() {
    let mut differences = Vec::new();
    for line in lines("engine_status_payload") {
        let json = calculate(&line);
        if line["json"] != json.as_str() {
            differences.push(format!("{}\n  got {json}", line["json"]));
        }
    }
    assert_no_differences(&differences);
}

fn calculate(line: &Value) -> String {
    let rows = line["rows"].as_array().unwrap();
    let count = |index: usize| line["counts"][index].as_i64().unwrap();
    let cancelling: HashMap<i64, CancellingInfo> = rows
        .iter()
        .filter(|row| row["cancelling"].as_bool().unwrap())
        .map(|row| (row["id"].as_i64().unwrap(), CancellingInfo { accepted_at_utc: start(), force_sent: false }))
        .collect();
    let snapshot = MonitorSnapshot {
        summary: StatusSummary {
            state: overall_state(&line["state"]),
            pending_count: count(0) as usize,
            failing_count: count(1) as usize,
            stale_repo_count: count(2) as usize,
            issues: ConnectionIssue(line["issues"].as_u64().unwrap() as u32),
        },
        last_updated_utc: Some(start()),
        loading: LoadingProgress { completed: count(3) as i32, total: count(4) as i32 },
        auth: auth_status(&line["auth"]),
        offline: line["offline"].as_bool().unwrap(),
        refresh_mode: refresh_mode(&line["mode"]),
        cancelling: Arc::new(cancelling),
        ..snapshot(rows.iter().map(list_row).collect())
    };
    status_json::serialize(&MonitorEngine::build_status_payload(
        &snapshot,
        "0.4.1+dcf27ad",
        time(&line["snapshotAt"]).unwrap(),
        time(&line["pausedUntil"]),
        time(&line["lastSuccess"]),
    ))
}

fn list_row(line: &Value) -> RunRow {
    let text = |key: &str| line[key].as_str().map(str::to_owned);
    let number = |key: &str| line[key].as_i64().unwrap() as i32;
    let template = main_list_row(line["id"].as_i64().unwrap(), "", None, line["failure"].as_bool().unwrap());
    let run = RunInfo {
        run_number: number("number"),
        run_attempt: number("attempt"),
        display_title: text("title").unwrap(),
        status: text("status"),
        conclusion: text("conclusion"),
        head_branch: text("branch"),
        run_started_at: time(&line["startedAt"]),
        ..RunInfo::clone(&template.run)
    };
    RunRow { state: map_run(&run), run: Arc::new(run), workflow_name: text("workflow").unwrap(), ..template }
}

/// UTC 的 tick 與時差（分鐘）。
fn time(value: &Value) -> Option<DateTimeOffset> {
    let parts = value.as_array()?;
    let at = DateTimeOffset::from_utc_ticks(parts[0].as_i64().unwrap());
    Some(at.to_offset(TimeSpan::from_mins(parts[1].as_i64().unwrap())))
}

fn overall_state(name: &Value) -> OverallState {
    match name.as_str().unwrap() {
        "Failure" => OverallState::Failure,
        "Pending" => OverallState::Pending,
        "Success" => OverallState::Success,
        "NoData" => OverallState::NoData,
        other => panic!("{other}"),
    }
}

fn auth_status(name: &Value) -> AuthStatus {
    match name.as_str().unwrap() {
        "Unknown" => AuthStatus::Unknown,
        "Ok" => AuthStatus::Ok,
        "Unauthorized" => AuthStatus::Unauthorized,
        other => panic!("{other}"),
    }
}

fn refresh_mode(name: &Value) -> RefreshMode {
    match name.as_str().unwrap() {
        "Auto" => RefreshMode::Auto,
        "Seconds30" => RefreshMode::Seconds30,
        "Minute1" => RefreshMode::Minute1,
        "Minutes5" => RefreshMode::Minutes5,
        "Paused" => RefreshMode::Paused,
        other => panic!("{other}"),
    }
}
