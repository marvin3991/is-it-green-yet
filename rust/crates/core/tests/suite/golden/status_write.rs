use iigy_core::status::{StatusConnection, StatusCounts, StatusPayload, StatusRun, status_json};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use serde_json::Value;

use super::{assert_same, lines};

#[test]
fn 寫出的狀態JSON和csharp版逐位元組相同() {
    let differences: Vec<String> = lines("status_write")
        .iter()
        .filter_map(|line| {
            let actual = status_json::serialize(&payload(&line["input"]));
            (actual != line["json"]).then(|| format!("{actual}\n!=\n{}", line["json"]))
        })
        .collect();

    assert_same("status_write", &differences);
}

fn payload(input: &Value) -> StatusPayload {
    let number = |index: usize| int(&input["Numbers"][index]);
    StatusPayload {
        app_version: text(&input["AppVersion"]).expect("AppVersion"),
        snapshot_at: time(&input["SnapshotAt"]).expect("SnapshotAt"),
        overall: text(&input["Overall"]).expect("Overall"),
        signed_in: input["SignedIn"].as_bool(),
        api_version_error: flag(&input["ApiVersionError"]),
        refresh_mode: text(&input["RefreshMode"]).expect("RefreshMode"),
        counts: StatusCounts { failing: number(0), in_progress: number(1) },
        monitored_repos: number(2),
        stale_repos: number(3),
        connection: StatusConnection {
            offline: flag(&input["Offline"]),
            paused_until: time(&input["PausedUntil"]),
            server_errors: flag(&input["ServerErrors"]),
        },
        last_updated_at: time(&input["LastUpdatedAt"]),
        runs: input["Runs"].as_array().expect("Runs").iter().map(run).collect(),
    }
}

fn run(input: &Value) -> StatusRun {
    let optional = |index: usize| text(&input["Texts"][index]);
    let required = |index: usize| optional(index).expect("text");
    StatusRun {
        repo: required(0),
        workflow: required(1),
        run_id: input["RunId"].as_i64().expect("RunId"),
        run_number: int(&input["RunNumber"]),
        attempt: int(&input["Attempt"]),
        title: required(2),
        branch: optional(3),
        event: required(4),
        status: optional(5),
        conclusion: optional(6),
        state: required(7),
        cancelling: flag(&input["Cancelling"]),
        started_at: time(&input["StartedAt"]),
        url: required(8),
    }
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn flag(value: &Value) -> bool {
    value.as_bool().expect("flag")
}

fn int(value: &Value) -> i32 {
    i32::try_from(value.as_i64().expect("number")).expect("number")
}

/// UTC 的 tick 與時差（分鐘）。
fn time(value: &Value) -> Option<DateTimeOffset> {
    let part = |index: usize| value[index].as_i64().expect("time");
    value.is_array().then(|| DateTimeOffset::from_utc_ticks(part(0)).to_offset(TimeSpan::from_mins(part(1))))
}
