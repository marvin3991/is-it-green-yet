//! `status --json`：退出碼的順序表（§10.6）、status_json 不能用、檔案（§10.1、§10.4）。

use std::fs;
use std::os::windows::fs::OpenOptionsExt;

use iigy_cli::cli_output::{CURRENT_SCHEMA_VERSION, exit_code, reason, state};
use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::data::{StatusSnapshotRow, clear_all_pools, database_initializer};
use iigy_core::engine::{LoadingProgress, MonitorEngine, MonitorSnapshot};
use iigy_core::models::{ConnectionIssue, OverallState, RefreshMode};
use iigy_core::status::{StatusCounts, StatusPayload, StatusRun, status_json};
use iigy_core::tracking::StatusSummary;
use iigy_core::{CoreError, tuning};
use iigy_win::AppProbe;
use serde_json::Value;

use crate::contract::*;
use crate::harness::*;

/// 執行期間要一直握著的資源（例如鎖住的檔案）。
type Hold = Option<fs::File>;

/// 依情境準備狀態表與假的環境，回傳參數。
fn arrange(harness: &mut Harness, scenario: &str) -> (&'static [&'static str], Hold) {
    let payload = payload();
    // 大部分的情境只換掉狀態表的內容。
    let written: Option<StatusPayload> = match scenario {
        "未登入" => Some(StatusPayload { signed_in: Some(false), ..payload.clone() }),
        "API版本錯誤" => Some(StatusPayload { api_version_error: true, ..payload.clone() }),
        "還沒有成功回應" => Some(StatusPayload { last_updated_at: None, ..payload.clone() }),
        "超過1小時沒有成功回應" => {
            let last_updated_at = Some(now() - tuning::STALE_DATA_THRESHOLD - ONE_SECOND);
            Some(StatusPayload { last_updated_at, ..payload.clone() })
        }
        "失敗" => {
            Some(StatusPayload { counts: StatusCounts { failing: 1, in_progress: 0 }, ..payload_with(STATE_FAILURE) })
        }
        "進行中" => Some(StatusPayload {
            counts: StatusCounts { failing: 0, in_progress: 1 },
            ..payload_with(STATE_IN_PROGRESS)
        }),
        "成功" => Some(payload.clone()),
        "沒有資料" => Some(payload_with(STATE_NO_DATA)),
        "overall不認得" => Some(payload_with("unknown")),
        _ => None,
    };
    if let Some(written) = written {
        harness.save_status(&written);
        return (STATUS_ARGS, None);
    }

    let row = row(&payload);
    match scenario {
        "參數錯誤" => return (&["status"], None),
        "未預期的例外" => {
            harness.save(&row);
            harness.probe = Box::new(|| Err(CoreError::InvalidOperation(CHINESE_ERROR.to_owned())));
            return (REFRESH_ARGS, None);
        }
        "App沒在跑" => {
            harness.save(&row);
            harness.probe = Box::new(|| Ok(AppProbe::NotRunning));
            return (REFRESH_ARGS, None);
        }
        "Mutex存取被拒" => {
            harness.save(&row);
            harness.probe = Box::new(|| Ok(AppProbe::AccessDenied));
            return (REFRESH_ARGS, None);
        }
        "沒有刷新事件" => {
            harness.save(&row);
            harness.signal = Signal::Missing;
            return (REFRESH_ARGS, None);
        }
        "事件存取被拒" => {
            harness.save(&row);
            harness.signal = Signal::AccessDenied;
            return (REFRESH_ARGS, None);
        }
        "刷新逾時" => {
            harness.save(&row);
            harness.keep_beating_without_finishing();
            return (REFRESH_ARGS, None);
        }
        "檔案損毀" => fs::write(harness.database(), "not a SQLite database").expect("cache.db"),
        "開不了檔" => {
            // 鎖定、損毀以外的 SQLite 錯誤（這裡是別的行程獨占檔案、開不了檔）也是讀 DB 失敗
            harness.save(&row);
            clear_all_pools();
            const SHARE_NONE: u32 = 0;
            let mut options = fs::OpenOptions::new();
            let options = options.read(true).write(true).share_mode(SHARE_NONE);
            return (STATUS_ARGS, Some(options.open(harness.database()).expect("cache.db")));
        }
        "時間欄位不是ISO8601" => {
            harness.save(&row);
            harness.execute("UPDATE status_snapshot SET heartbeat_at = 'yesterday';");
        }
        "status_json不是JSON" => harness.save(&StatusSnapshotRow { status_json: "{".to_owned(), ..row }),
        "status_json少了必要欄位" => {
            let status_json = replace(&row.status_json, "\"overall\":\"success\",", "");
            harness.save(&StatusSnapshotRow { status_json, ..row });
        }
        "status_json含單獨的代理字元" => {
            let status_json = replace(&row.status_json, "\"title\":\"Fix tests\"", "\"title\":\"\\uD800\"");
            harness.save(&StatusSnapshotRow { status_json, ..row });
        }
        "schema版本不符" => {
            harness.save(&row);
            let other = database_initializer::CURRENT_SCHEMA_VERSION + 1;
            harness.execute(&format!("UPDATE schema_version SET version = {other};"));
        }
        "沒有資料庫" => {}
        "第一階段的資料庫" => harness.create_phase_one_database(),
        "狀態表沒有資料" => harness.create_database(),
        "App已正常結束" => harness.save(&StatusSnapshotRow { stopped_at: Some(written_at()), ..row }),
        "心跳過期" => {
            let heartbeat_at = now() - tuning::STATUS_HEARTBEAT_STALE - ONE_SECOND;
            harness.save(&StatusSnapshotRow { heartbeat_at, ..row });
        }
        _ => panic!("沒有這個情境：{scenario}"),
    }
    (STATUS_ARGS, None)
}

/// 把 `original` 換掉（原文要找得到）。
fn replace(json: &str, original: &str, replacement: &str) -> String {
    assert!(json.contains(original), "{original}");
    json.replace(original, replacement)
}

fn save_with_status_json(harness: &Harness, status_json: String) {
    harness.save(&StatusSnapshotRow { status_json, ..row(&payload()) });
}

// ── 退出碼（§10.6）────────────────────────────────────────────────

#[test]
fn 退出碼照順序表的每一列() {
    let error = |reason| (EXIT_ERROR, Some(STATE_ERROR), Some(reason));
    for (scenario, table_row, (exit_code, state, reason)) in [
        ("參數錯誤", 1, (EXIT_ERROR, None, None)),
        ("未預期的例外", 2, error(REASON_INTERNAL_ERROR)),
        ("App沒在跑", 3, error(REASON_APP_NOT_RUNNING)),
        ("Mutex存取被拒", 3, error(REASON_REFRESH_UNREACHABLE)),
        ("沒有刷新事件", 3, error(REASON_REFRESH_UNSUPPORTED)),
        ("事件存取被拒", 3, error(REASON_REFRESH_UNREACHABLE)),
        ("檔案損毀", 4, error(REASON_DB_ERROR)),
        ("開不了檔", 4, error(REASON_DB_ERROR)),
        ("時間欄位不是ISO8601", 4, error(REASON_DB_ERROR)),
        ("status_json不是JSON", 4, error(REASON_DB_ERROR)),
        ("status_json少了必要欄位", 4, error(REASON_DB_ERROR)),
        ("overall不認得", 4, error(REASON_DB_ERROR)),
        ("schema版本不符", 4, error(REASON_SCHEMA_MISMATCH)),
        ("沒有資料庫", 5, (EXIT_NO_DATA, Some(STATE_NO_DATA), Some(REASON_NO_STATUS))),
        ("第一階段的資料庫", 5, (EXIT_NO_DATA, Some(STATE_NO_DATA), Some(REASON_NO_STATUS))),
        ("狀態表沒有資料", 5, (EXIT_NO_DATA, Some(STATE_NO_DATA), Some(REASON_NO_STATUS))),
        ("刷新逾時", 6, error(REASON_REFRESH_TIMEOUT)),
        ("App已正常結束", 7, error(REASON_APP_NOT_RUNNING)),
        ("心跳過期", 8, error(REASON_STALE)),
        ("未登入", 9, error(REASON_SIGNED_OUT)),
        ("API版本錯誤", 10, error(REASON_VERSION_ERROR)),
        ("還沒有成功回應", 11, error(REASON_DATA_STALE)),
        ("超過1小時沒有成功回應", 11, error(REASON_DATA_STALE)),
        ("失敗", 12, (EXIT_FAILURE, Some(STATE_FAILURE), None)),
        ("進行中", 13, (EXIT_IN_PROGRESS, Some(STATE_IN_PROGRESS), None)),
        ("成功", 14, (EXIT_SUCCESS, Some(STATE_SUCCESS), None)),
        ("沒有資料", 15, (EXIT_NO_DATA, Some(STATE_NO_DATA), Some(REASON_NO_DATA))),
    ] {
        let mut harness = Harness::new();
        let (args, hold) = arrange(&mut harness, scenario);

        let result = harness.run(args);
        drop(hold);

        assert_eq!(result.exit_code, exit_code, "第 {table_row} 列（{scenario}）：{result:?}");
        let Some(state) = state else {
            // 第 1 列：不輸出 JSON
            assert_eq!(result.stdout, "", "{scenario}");
            continue;
        };

        let json = result.json();
        assert_eq!(json["state"], state, "{scenario}");
        assert_eq!(json["exitCode"], exit_code, "{scenario}");
        assert_eq!(json["reason"].as_str(), reason, "{scenario}");
    }
}

#[test]
fn 退出碼state與reason的常數照spec的字面值() {
    // 產品常數也是命令列接受的 overall 白名單：改錯值時這裡會失敗，不會只是「產品等於產品自己」
    assert_eq!(
        [EXIT_SUCCESS, EXIT_FAILURE, EXIT_IN_PROGRESS, EXIT_NO_DATA, EXIT_ERROR],
        [exit_code::SUCCESS, exit_code::FAILURE, exit_code::IN_PROGRESS, exit_code::NO_DATA, exit_code::ERROR]
    );
    assert_eq!(
        [STATE_SUCCESS, STATE_FAILURE, STATE_IN_PROGRESS, STATE_NO_DATA, STATE_ERROR],
        [state::SUCCESS, state::FAILURE, state::IN_PROGRESS, state::NO_DATA, state::ERROR]
    );
    assert_eq!(
        [
            REASON_INTERNAL_ERROR,
            REASON_APP_NOT_RUNNING,
            REASON_REFRESH_UNREACHABLE,
            REASON_REFRESH_UNSUPPORTED,
            REASON_DB_ERROR,
            REASON_SCHEMA_MISMATCH,
            REASON_NO_STATUS,
            REASON_REFRESH_TIMEOUT,
            REASON_STALE,
            REASON_SIGNED_OUT,
            REASON_VERSION_ERROR,
            REASON_DATA_STALE,
            REASON_NO_DATA,
        ],
        [
            reason::INTERNAL_ERROR,
            reason::APP_NOT_RUNNING,
            reason::REFRESH_UNREACHABLE,
            reason::REFRESH_UNSUPPORTED,
            reason::DB_ERROR,
            reason::SCHEMA_MISMATCH,
            reason::NO_STATUS,
            reason::REFRESH_TIMEOUT,
            reason::STALE,
            reason::SIGNED_OUT,
            reason::VERSION_ERROR,
            reason::DATA_STALE,
            reason::NO_DATA,
        ]
    );
    assert_eq!(SCHEMA_VERSION, CURRENT_SCHEMA_VERSION);
}

/// 引擎的整體狀態 → §10.6 第 12～15 列（App 寫的 overall 是什麼由引擎決定，命令列只認得這四種）。
/// 引擎新增整體狀態時這裡編譯不過：命令列的白名單與退出碼要一起補，下面測試的清單也要加。
fn engine_overall_contract(overall: OverallState) -> (i32, &'static str, Option<&'static str>) {
    match overall {
        OverallState::Failure => (EXIT_FAILURE, STATE_FAILURE, None),
        OverallState::Pending => (EXIT_IN_PROGRESS, STATE_IN_PROGRESS, None),
        OverallState::Success => (EXIT_SUCCESS, STATE_SUCCESS, None),
        OverallState::NoData => (EXIT_NO_DATA, STATE_NO_DATA, Some(REASON_NO_DATA)),
    }
}

/// 引擎發布的快照：已登入、沒有連線問題，只有整體狀態不同。
fn engine_snapshot(overall: OverallState) -> MonitorSnapshot {
    MonitorSnapshot {
        rows: Default::default(),
        summary: StatusSummary {
            state: overall,
            pending_count: 0,
            failing_count: 0,
            stale_repo_count: 0,
            issues: ConnectionIssue::NONE,
        },
        last_updated_utc: Some(written_at()),
        rate_limit: None,
        repos: Default::default(),
        banner: None,
        loading: LoadingProgress { completed: 1, total: 1 },
        auth: AuthStatus::Ok,
        token_source: TokenSource::GhStored,
        tray_issue_line: None,
        offline: false,
        refresh_mode: RefreshMode::Auto,
        watched_run_ids: Default::default(),
        eta: Default::default(),
        completed_durations: Default::default(),
        pull_request_numbers: Default::default(),
        repo_list_fetched: false,
        actions: Default::default(),
        cancelling: Default::default(),
        writes_enabled: false,
        sequence: 0,
    }
}

#[test]
fn engine寫的每一種overall命令列都認得() {
    for overall in [OverallState::Failure, OverallState::Pending, OverallState::Success, OverallState::NoData] {
        let (exit_code, state, reason) = engine_overall_contract(overall);
        let harness = Harness::new();
        // 用 App 寫狀態表時同一個轉換組 overall（monitor_engine/status.rs），不經過命令列的常數
        let payload = MonitorEngine::build_status_payload(
            &engine_snapshot(overall),
            APP_VERSION,
            written_at(),
            None,
            Some(last_updated_at()),
        );
        harness.save(&row(&payload));

        let result = harness.run(STATUS_ARGS);

        assert_eq!(result.exit_code, exit_code, "{overall:?}：{result:?}");
        let json = result.json();
        assert_eq!(json["state"], state, "{overall:?}");
        assert_eq!(json["reason"].as_str(), reason, "{overall:?}");
        assert_eq!(json["overall"], payload.overall, "{overall:?}");
    }
}

#[test]
fn 失敗與進行中同時成立回1() {
    let harness = Harness::new();
    harness.save_status(&StatusPayload {
        counts: StatusCounts { failing: 1, in_progress: 2 },
        runs: vec![
            run(),
            StatusRun {
                run_id: 30_433_643,
                status: Some("in_progress".to_owned()),
                conclusion: None,
                state: "pending".to_owned(),
                ..run()
            },
        ],
        ..payload_with(STATE_FAILURE)
    });

    let result = harness.run(STATUS_ARGS);

    // 1 > 2 > 0 和系統匣一致（P1 §7.3）；命令列不自己從 counts 推，照 App 算好的 overall
    assert_eq!(result.exit_code, EXIT_FAILURE);
    assert_eq!(result.json()["state"], STATE_FAILURE);
}

#[test]
fn 等待核准算進行中回2() {
    let harness = Harness::new();
    harness.save_status(&StatusPayload {
        counts: StatusCounts { failing: 0, in_progress: 1 },
        runs: vec![StatusRun {
            status: Some("waiting".to_owned()),
            conclusion: None,
            state: "waiting".to_owned(),
            ..run()
        }],
        ..payload_with(STATE_IN_PROGRESS)
    });

    let result = harness.run(STATUS_ARGS);

    assert_eq!(result.exit_code, EXIT_IN_PROGRESS);
    let json = result.json();
    assert_eq!(json["state"], STATE_IN_PROGRESS);
    assert_eq!(json["runs"][0]["state"], "waiting");
}

#[test]
fn signedIn是null不算未登入() {
    let harness = Harness::new();
    harness.save_status(&StatusPayload { signed_in: None, ..payload() });

    let result = harness.run(STATUS_ARGS);

    // 還在確認（App 剛啟動、E1 還沒驗證完）不算未登入（§10.6）
    assert_eq!(result.exit_code, EXIT_SUCCESS);
    let json = result.json();
    assert_eq!(json["state"], STATE_SUCCESS);
    assert!(json["signedIn"].is_null());
}

#[test]
fn 監看0個repo而且沒有lastUpdatedAt不算資料過舊() {
    let harness = Harness::new();
    harness.save_status(&StatusPayload { monitored_repos: 0, last_updated_at: None, ..payload_with(STATE_NO_DATA) });

    let result = harness.run(STATUS_ARGS);

    // 第 11 列只在 monitoredRepos > 0 時成立；這裡落到第 15 列
    assert_eq!(result.exit_code, EXIT_NO_DATA);
    let json = result.json();
    assert_eq!(json["state"], STATE_NO_DATA);
    assert_eq!(json["reason"], REASON_NO_DATA);
}

#[test]
fn 自動更新暫停超過1小時回data_stale() {
    let harness = Harness::new();
    harness.save_status(&StatusPayload {
        refresh_mode: "paused".to_owned(),
        last_updated_at: Some(now() - tuning::STALE_DATA_THRESHOLD - ONE_SECOND),
        ..payload()
    });

    let result = harness.run(STATUS_ARGS);

    // 心跳照寫（引擎還在跑），但資料超過 1 小時沒更新（§10.6 第 11 列的說明）
    assert_eq!(result.exit_code, EXIT_ERROR);
    let json = result.json();
    assert_eq!(json["reason"], REASON_DATA_STALE);
    assert_eq!(json["refreshMode"], "paused");
}

#[test]
fn 剛好在門檻上不算過期() {
    let harness = Harness::new();
    // 「超過」才算：心跳剛好 180 秒、最近一次成功回應剛好 1 小時都還不算
    let payload = StatusPayload { last_updated_at: Some(now() - tuning::STALE_DATA_THRESHOLD), ..payload() };
    harness.save(&StatusSnapshotRow { heartbeat_at: now() - tuning::STATUS_HEARTBEAT_STALE, ..row(&payload) });

    assert_eq!(harness.run(STATUS_ARGS).exit_code, EXIT_SUCCESS);
}

#[test]
fn 條件同時成立時取順序在前的列() {
    let harness = Harness::new();
    let mut payload = StatusPayload {
        signed_in: Some(false),
        api_version_error: true,
        last_updated_at: None,
        ..payload_with(STATE_FAILURE)
    };
    let mut row = StatusSnapshotRow {
        stopped_at: Some(written_at()),
        heartbeat_at: now() - tuning::STATUS_HEARTBEAT_STALE - ONE_SECOND,
        ..row(&payload)
    };

    // 每次拿掉最前面那一列的條件，結果就換成下一列（§10.6：由上往下判斷，第一個成立的就是結果）
    type Next = fn(&mut StatusSnapshotRow, &mut StatusPayload);
    let steps: [(Option<&str>, Next); 6] = [
        (Some(REASON_APP_NOT_RUNNING), |row, _| row.stopped_at = None),
        (Some(REASON_STALE), |row, _| row.heartbeat_at = written_at()),
        (Some(REASON_SIGNED_OUT), |_, payload| payload.signed_in = Some(true)),
        (Some(REASON_VERSION_ERROR), |_, payload| payload.api_version_error = false),
        (Some(REASON_DATA_STALE), |_, payload| payload.last_updated_at = Some(last_updated_at())),
        (None, |_, _| {}),
    ];
    for (reason, next) in steps {
        harness.save(&row);
        assert_eq!(harness.run(STATUS_ARGS).json()["reason"].as_str(), reason);
        next(&mut row, &mut payload);
        row.status_json = status_json::serialize(&payload);
    }

    assert_eq!(harness.run(STATUS_ARGS).exit_code, EXIT_FAILURE);
}

// ── status_json 不能用（§10.6 第 4 列）───────────────────────────────

#[test]
fn status_json不能用時回db_error並附上資料列的欄位() {
    for scenario in ["status_json不是JSON", "status_json少了必要欄位", "overall不認得", "status_json含單獨的代理字元"]
    {
        let mut harness = Harness::new();
        let (args, _) = arrange(&mut harness, scenario);

        let result = harness.run(args);

        assert_eq!(result.exit_code, EXIT_ERROR, "{scenario}");
        let json = result.json();
        assert_eq!(json["reason"], REASON_DB_ERROR, "{scenario}");
        // 資料列層級的欄位照附；status_json 裡的欄位都是 null、runs 是空陣列
        assert_eq!(json["appVersion"], APP_VERSION);
        assert_eq!(json["heartbeatAt"], "2026-10-29T02:00:00Z");
        for key in [
            "snapshotAt",
            "overall",
            "signedIn",
            "apiVersionError",
            "refreshMode",
            "counts",
            "monitoredRepos",
            "staleRepos",
            "connection",
            "lastUpdatedAt",
        ] {
            assert_eq!(json.get(key), Some(&Value::Null), "{scenario} {key}");
        }

        assert_eq!(json["runs"], Value::Array(Vec::new()));
    }
}

#[test]
fn status_json缺少數值欄位時回db_error() {
    // 不能補成 0、false、最小日期：monitoredRepos 是 0 會讓第 11 列不成立，apiVersionError 是 false 會讓第 10 列不成立
    for key in ["monitoredRepos", "apiVersionError", "snapshotAt"] {
        let harness = Harness::new();
        let mut json: Value = serde_json::from_str(&row(&payload()).status_json).expect("JSON");
        assert!(json.as_object_mut().expect("object").remove(key).is_some(), "{key}");
        save_with_status_json(&harness, json.to_string());

        let result = harness.run(STATUS_ARGS);

        assert_eq!(result.exit_code, EXIT_ERROR, "{key}");
        assert_eq!(result.json()["reason"], REASON_DB_ERROR, "{key}");
    }
}

#[test]
fn status_json必要字串是null時回db_error() {
    for pointer in ["/appVersion", "/refreshMode", "/runs/0/title"] {
        let harness = Harness::new();
        let mut json: Value = serde_json::from_str(&row(&payload()).status_json).expect("JSON");
        let value = json.pointer_mut(pointer).expect(pointer);
        assert!(value.is_string(), "{pointer}");
        *value = Value::Null;
        save_with_status_json(&harness, json.to_string());

        let result = harness.run(STATUS_ARGS);

        assert_eq!(result.exit_code, EXIT_ERROR, "{pointer}");
        assert_eq!(result.json()["reason"], REASON_DB_ERROR, "{pointer}");
    }
}

// ── 檔案（§10.1、§10.4）─────────────────────────────────────────────

#[test]
fn 沒有資料庫時不建檔() {
    let harness = Harness::new();
    let before = files(harness.workspace.root());

    let result = harness.run(STATUS_ARGS);

    assert_eq!(result.exit_code, EXIT_NO_DATA);
    assert_eq!(files(harness.workspace.root()), before);
}

#[test]
fn 有資料庫時只可能多出wal與shm() {
    let harness = Harness::new();
    harness.save_status(&payload());
    clear_all_pools();
    let before = files(harness.workspace.root());
    let content = fs::read(harness.database()).expect("cache.db");

    let result = harness.run(STATUS_ARGS);

    // WAL 模式的唯讀連線可能在旁邊建立附屬檔（§11.2）；cache.db 本身的內容不變
    assert_eq!(result.exit_code, EXIT_SUCCESS);
    let after = files(harness.workspace.root());
    assert!(before.iter().all(|file| after.contains(file)), "{before:?} {after:?}");
    for file in after.iter().filter(|file| !before.contains(file)) {
        assert!(["cache.db-wal", "cache.db-shm"].contains(&file.as_str()), "{file}");
    }
    assert_eq!(fs::read(harness.database()).expect("cache.db"), content);
}

#[test]
fn 第一階段的資料庫回no_status() {
    let harness = Harness::new();
    harness.create_phase_one_database();

    let result = harness.run(STATUS_ARGS);

    assert_eq!(result.exit_code, EXIT_NO_DATA);
    let json = result.json();
    assert_eq!(json["reason"], REASON_NO_STATUS);
    assert!(json["appVersion"].is_null());
    assert_eq!(json["runs"], Value::Array(Vec::new()));
    // 只讀：不會順手補建表
    let tables: i64 = rusqlite::Connection::open(harness.database())
        .and_then(|connection| {
            let sql = "SELECT count(*) FROM sqlite_master WHERE name = 'status_snapshot';";
            connection.query_row(sql, [], |row| row.get(0))
        })
        .expect("cache.db");
    assert_eq!(tables, 0);
}

#[test]
fn 不改名損毀的資料庫() {
    let harness = Harness::new();
    let content = "這不是 SQLite 檔，是使用者誤蓋上去的垃圾內容";
    fs::write(harness.database(), content).expect("cache.db");

    let result = harness.run(STATUS_ARGS);

    // 絕不呼叫 ensure／recover：不改名、不重建（§10.4）
    assert_eq!(result.exit_code, EXIT_ERROR);
    assert_eq!(result.json()["reason"], REASON_DB_ERROR);
    assert_eq!(fs::read_to_string(harness.database()).expect("cache.db"), content);
    assert!(files(harness.workspace.root()).iter().all(|file| !file.starts_with("cache.db.corrupt-")));
}
