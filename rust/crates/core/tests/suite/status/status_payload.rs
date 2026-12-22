//! StatusPayloadTests.cs。
//!
//! 沒有移植：`不可為null的欄位是null時序列化也丟出JsonException`（Rust 的型別不能是 null）、
//! `序列化選項是唯讀的`（沒有可以改的選項物件）。

use iigy_core::CoreError;
use iigy_core::status::status_json::{deserialize, serialize};
use iigy_core::status::{StatusConnection, StatusCounts, StatusPayload, StatusRun};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_test_support::TAIPEI;
use serde_json::Value;

/// InformationalVersion 的格式：版本號接 `+` 與 40 字元的 commit（假的）。
const APP_VERSION: &str = "0.2.0+0123456789abcdef0123456789abcdef01234567";

fn utc(hour: u32, minute: u32, second: u32) -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 29), (hour, minute, second), TimeSpan::ZERO)
}

fn snapshot_at() -> DateTimeOffset {
    utc(2, 0, 0)
}

/// 第二階段 spec §10.3 範例的 App 寫的部分。
fn sample() -> StatusPayload {
    StatusPayload {
        app_version: APP_VERSION.to_owned(),
        snapshot_at: snapshot_at(),
        overall: "failure".to_owned(),
        signed_in: Some(true),
        api_version_error: false,
        refresh_mode: "auto".to_owned(),
        counts: StatusCounts { failing: 1, in_progress: 2 },
        monitored_repos: 11,
        stale_repos: 0,
        connection: StatusConnection { offline: false, paused_until: None, server_errors: false },
        last_updated_at: Some(utc(1, 59, 58)),
        runs: vec![run()],
    }
}

fn run() -> StatusRun {
    StatusRun {
        repo: "octo-org/sample-app".to_owned(),
        workflow: "CI".to_owned(),
        run_id: 30_433_642,
        run_number: 123,
        attempt: 1,
        title: "Fix tests".to_owned(),
        branch: Some("main".to_owned()),
        event: "push".to_owned(),
        status: Some("completed".to_owned()),
        conclusion: Some("failure".to_owned()),
        state: "failure".to_owned(),
        cancelling: false,
        started_at: Some(utc(1, 50, 0)),
        url: "https://github.com/octo-org/sample-app/actions/runs/30433642".to_owned(),
    }
}

fn parse(json: &str) -> Value {
    serde_json::from_str(json).expect("valid JSON")
}

fn read_back(json: &str) -> StatusPayload {
    deserialize(json).expect("valid payload").expect("not null")
}

fn assert_json_error(json: &str) {
    let result = deserialize(json);
    assert!(matches!(result, Err(CoreError::Json(_))), "{result:?}: {json}");
}

/// 鍵在 JSON 裡的順序（serde_json 的物件會重新排序，所以看原文）。
fn assert_keys_in_order(json: &str, keys: &[&str]) {
    let mut rest = json;
    for key in keys {
        let quoted = format!("\"{key}\":");
        let at = rest.find(&quoted).unwrap_or_else(|| panic!("{key} is missing or out of order: {json}"));
        rest = &rest[at + quoted.len()..];
    }
}

/// 把 `key` 的值從 `original` 換成 `replacement`（原文要找得到）。
fn replace_value(json: &str, key: &str, original: &str, replacement: &str) -> String {
    let from = format!("\"{key}\":{original}");
    assert!(json.contains(&from), "{from}");
    json.replace(&from, &format!("\"{key}\":{replacement}"))
}

#[test]
fn 序列化用camelCase而且不縮排() {
    let json = serialize(&sample());

    assert!(!json.contains(['\r', '\n']));

    // 鍵名與順序照第二階段 spec §10.3 標「App 寫」的欄位；沒有值的欄位照樣寫出來（pausedUntil）。
    assert_keys_in_order(
        &json,
        &[
            "appVersion",
            "snapshotAt",
            "overall",
            "signedIn",
            "apiVersionError",
            "refreshMode",
            "counts",
            "failing",
            "inProgress",
            "monitoredRepos",
            "staleRepos",
            "connection",
            "offline",
            "pausedUntil",
            "serverErrors",
            "lastUpdatedAt",
            "runs",
            "repo",
            "workflow",
            "runId",
            "runNumber",
            "attempt",
            "title",
            "branch",
            "event",
            "status",
            "conclusion",
            "state",
            "cancelling",
            "startedAt",
            "url",
        ],
    );
    let root = parse(&json);
    assert_eq!(root.as_object().expect("object").len(), 12);
    assert_eq!(root["counts"].as_object().expect("object").len(), 2);
    assert_eq!(root["connection"].as_object().expect("object").len(), 3);
    assert_eq!(root["runs"][0].as_object().expect("object").len(), 14);
}

#[test]
fn 中文字串跳脫成ASCII() {
    let payload = StatusPayload {
        runs: vec![StatusRun { title: "修正登入".to_owned(), branch: Some("功能/登入".to_owned()), ..run() }],
        ..sample()
    };

    let json = serialize(&payload);

    assert!(json.is_ascii(), "{json}");
    // 版本字串的 + 也會被跳脫，解析後的值不變（第二階段 spec §10.3）。
    assert_eq!(read_back(&json), payload);
}

#[test]
fn 往返後欄位相同() {
    let payload = sample();

    assert_eq!(read_back(&serialize(&payload)), payload);
}

#[test]
fn null欄位寫成null而且往返後相同() {
    let payload = StatusPayload {
        signed_in: None,
        last_updated_at: None,
        connection: StatusConnection { offline: true, paused_until: None, server_errors: true },
        runs: vec![StatusRun { branch: None, status: None, conclusion: None, started_at: None, ..run() }],
        ..sample()
    };

    let json = serialize(&payload);

    let root = parse(&json);
    let run = &root["runs"][0];
    for value in [
        &root["signedIn"],
        &root["lastUpdatedAt"],
        &root["connection"]["pausedUntil"],
        &run["branch"],
        &run["status"],
        &run["conclusion"],
        &run["startedAt"],
    ] {
        assert!(value.is_null(), "{json}");
    }
    assert_keys_in_order(
        &json,
        &["signedIn", "pausedUntil", "lastUpdatedAt", "branch", "status", "conclusion", "startedAt"],
    );
    assert_eq!(read_back(&json), payload);
}

#[test]
fn 沒有run時寫成空陣列() {
    let json = serialize(&StatusPayload { runs: Vec::new(), ..sample() });

    assert_eq!(parse(&json)["runs"], Value::Array(Vec::new()));
    assert!(read_back(&json).runs.is_empty());
}

#[test]
fn 格式錯誤的JSON丟出JsonException() {
    assert_json_error("{");
}

#[test]
fn 缺少欄位丟出JsonException() {
    // 嚴格解析：缺少的欄位不補成 0、false、最小日期或 None（命令列靠這些欄位判斷退出碼）
    for key in ["monitoredRepos", "apiVersionError", "snapshotAt", "overall", "runs"] {
        let mut root = parse(&serialize(&sample()));
        assert!(root.as_object_mut().expect("object").remove(key).is_some());

        assert_json_error(&root.to_string());
    }
}

#[test]
fn 不可為null的欄位是null丟出JsonException() {
    for key in ["appVersion", "overall", "refreshMode", "counts", "connection", "runs"] {
        let mut root = parse(&serialize(&sample()));
        root[key] = Value::Null;

        assert_json_error(&root.to_string());
    }
}

#[test]
fn run裡不可為null的字串是null丟出JsonException() {
    for key in ["repo", "workflow", "title", "event", "state", "url"] {
        let mut root = parse(&serialize(&sample()));
        root["runs"][0][key] = Value::Null;

        assert_json_error(&root.to_string());
    }
}

#[test]
fn JSON是null時回傳null() {
    assert_eq!(deserialize("null").expect("valid JSON"), None);
}

// ── 時間格式：一律 UTC、結尾 Z（第二階段 spec §10.3 的範例）──────────

#[test]
fn 時間輸出成UTC的Z格式() {
    // 台北時間 10:00 = UTC 02:00；可以沒有值的欄位有值時（lastUpdatedAt、startedAt）也一樣。
    let taipei = |hour, minute, second| DateTimeOffset::new((2026, 10, 29), (hour, minute, second), TAIPEI);
    let payload = StatusPayload {
        snapshot_at: taipei(10, 0, 0),
        last_updated_at: Some(taipei(9, 59, 58)),
        runs: vec![StatusRun { started_at: Some(taipei(9, 50, 0)), ..run() }],
        ..sample()
    };

    let root = parse(&serialize(&payload));

    assert_eq!(root["snapshotAt"], "2026-10-29T02:00:00Z");
    assert_eq!(root["lastUpdatedAt"], "2026-10-29T01:59:58Z");
    assert_eq!(root["runs"][0]["startedAt"], "2026-10-29T01:50:00Z");
}

#[test]
fn 有小數秒時保留() {
    // 1,234,500 ticks = 0.12345 秒；結尾的 0 不寫。
    let at = snapshot_at() + TimeSpan::from_ticks(1_234_500);
    let payload = StatusPayload {
        snapshot_at: at,
        connection: StatusConnection { offline: false, paused_until: Some(at), server_errors: false },
        ..sample()
    };

    let json = serialize(&payload);

    let root = parse(&json);
    assert_eq!(root["snapshotAt"], "2026-10-29T02:00:00.12345Z");
    assert_eq!(root["connection"]["pausedUntil"], "2026-10-29T02:00:00.12345Z");
    let back = read_back(&json);
    assert_eq!(back.snapshot_at, at);
    assert_eq!(back.connection.paused_until, Some(at));
}

#[test]
fn 可為null的時間輸出null() {
    let payload = StatusPayload {
        last_updated_at: None,
        connection: StatusConnection { offline: false, paused_until: None, server_errors: false },
        runs: vec![StatusRun { started_at: None, ..run() }],
        ..sample()
    };

    let json = serialize(&payload);

    assert!(json.contains("\"lastUpdatedAt\":null"));
    assert!(json.contains("\"pausedUntil\":null"));
    assert!(json.contains("\"startedAt\":null"));
    assert_eq!(read_back(&json), payload);
}

#[test]
fn 讀得回加號時區格式() {
    // 其他程式寫的、或 Z 格式之前寫進狀態表的時間：任何 ISO 8601 時區寫法都讀成同一個時間點。
    let json = serialize(&sample());
    let json = replace_value(&json, "snapshotAt", "\"2026-10-29T02:00:00Z\"", "\"2026-10-29T10:00:00+08:00\"");
    let json = replace_value(&json, "lastUpdatedAt", "\"2026-10-29T01:59:58Z\"", "\"2026-10-29T01:59:58+00:00\"");
    let json = replace_value(&json, "startedAt", "\"2026-10-29T01:50:00Z\"", "\"2026-10-29T01:50:00.000Z\"");

    let back = read_back(&json);

    assert_eq!(back.snapshot_at, snapshot_at());
    assert_eq!(back.last_updated_at, Some(utc(1, 59, 58)));
    assert_eq!(back.runs[0].started_at, Some(utc(1, 50, 0)));
}

#[test]
fn 時間格式不對丟出JsonException() {
    // 沒有 Z 或 ±hh:mm 的時間不知道是哪個時區（以前會被當成本機時間），一律拒收。
    for value in [
        "\"yesterday\"",
        "\"2026-13-40T00:00:00Z\"",
        "\"\"",
        "1798761600",
        "true",
        "\"2026-10-29T02:00:00\"",
        "\"2026-10-29\"",
    ] {
        let json = replace_value(&serialize(&sample()), "snapshotAt", "\"2026-10-29T02:00:00Z\"", value);

        let Err(CoreError::Json(message)) = deserialize(&json) else { panic!("{value}") };

        // 訊息是英文、純 ASCII：命令列的 stderr 只能有英文（第二階段 spec §10.3）。
        assert!(message.is_ascii(), "{message}");
    }
}
