//! stdout 與 stderr 的內容（§10.3）、參數，以及 `notices`。

use std::io::{self, Write};

use iigy_cli::cli_app;
use iigy_core::status::{StatusCounts, StatusPayload, StatusRun};
use iigy_core::{CoreError, NEW_LINE, embedded_notices, tuning};

use crate::contract::*;
use crate::harness::*;

/// §10.3 範例的鍵名與順序。
const OUTPUT_KEYS: [&str; 21] = [
    "schemaVersion",
    "state",
    "exitCode",
    "reason",
    "cliVersion",
    "appVersion",
    "generatedAt",
    "snapshotAt",
    "heartbeatAt",
    "refreshed",
    "refreshPartial",
    "overall",
    "signedIn",
    "apiVersionError",
    "refreshMode",
    "counts",
    "monitoredRepos",
    "staleRepos",
    "connection",
    "lastUpdatedAt",
    "runs",
];

#[test]
fn 輸出是一行純ASCII() {
    let harness = Harness::new();
    harness.save_status(&payload());

    let result = harness.run(STATUS_ARGS);

    // stdout 只有一個 JSON 物件加換行；版本字串的 + 會被跳脫，解析後的值不變
    let line = result.stdout.strip_suffix(NEW_LINE).expect("a line");
    assert!(!line.contains(['\r', '\n']));
    assert_ascii(&result.stdout);
    assert_eq!(result.stderr, "");

    let json = result.json();
    assert_eq!(json.as_object().expect("object").len(), OUTPUT_KEYS.len());
    let mut rest = line;
    for key in OUTPUT_KEYS {
        let quoted = format!("\"{key}\":");
        let at = rest.find(&quoted).unwrap_or_else(|| panic!("{key} is missing or out of order: {line}"));
        rest = &rest[at + quoted.len()..];
    }
    assert_eq!(json["schemaVersion"], SCHEMA_VERSION);
    assert_eq!(json["state"], STATE_SUCCESS);
    assert_eq!(json["exitCode"], EXIT_SUCCESS);
    assert!(json["reason"].is_null());
    assert_eq!(json["cliVersion"], CLI_VERSION);
    assert_eq!(json["appVersion"], APP_VERSION);
    assert_eq!(json["generatedAt"], "2026-10-29T02:00:05Z");
    assert_eq!(json["snapshotAt"], "2026-10-29T02:00:00Z");
    assert_eq!(json["heartbeatAt"], "2026-10-29T02:00:00Z");
    assert_eq!(json["refreshed"], false);
    assert_eq!(json["refreshPartial"], false);
    assert_eq!(json["overall"], STATE_SUCCESS);
    assert_eq!(json["signedIn"], true);
    assert_eq!(json["apiVersionError"], false);
    assert_eq!(json["refreshMode"], "auto");
    assert_eq!(json["counts"]["failing"], 0);
    assert_eq!(json["monitoredRepos"], 11);
    assert_eq!(json["staleRepos"], 0);
    assert_eq!(json["connection"]["offline"], false);
    assert_eq!(json["lastUpdatedAt"], "2026-10-29T01:59:58Z");
    assert_eq!(json["runs"][0]["repo"], "octo-org/sample-app");
}

#[test]
fn 中文標題輸出成跳脫字串且解析後相同() {
    let harness = Harness::new();
    let run = StatusRun {
        repo: "octo-org/範例".to_owned(),
        workflow: "持續整合".to_owned(),
        title: "修正登入".to_owned(),
        branch: Some("功能/登入".to_owned()),
        ..run()
    };
    harness.save_status(&StatusPayload { runs: vec![run.clone()], ..payload_with(STATE_FAILURE) });

    let result = harness.run(STATUS_ARGS);

    // 只有純 ASCII 在每一種 shell 的接法下都讀得回正確的中文（§11.3）
    assert_ascii(&result.stdout);
    assert!(result.stdout.contains("\\u"));
    let parsed = &result.json()["runs"][0];
    assert_eq!(parsed["repo"], run.repo);
    assert_eq!(parsed["workflow"], run.workflow);
    assert_eq!(parsed["title"], run.title);
    assert_eq!(parsed["branch"].as_str(), run.branch.as_deref());
}

#[test]
fn 錯誤時讀得到狀態表仍附上資料() {
    let harness = Harness::new();
    let payload = StatusPayload { counts: StatusCounts { failing: 1, in_progress: 0 }, ..payload_with(STATE_FAILURE) };
    let heartbeat_at = now() - tuning::STATUS_HEARTBEAT_STALE - ONE_SECOND;
    harness.save(&iigy_core::data::StatusSnapshotRow { heartbeat_at, ..row(&payload) });

    let result = harness.run(STATUS_ARGS);

    assert_eq!(result.exit_code, EXIT_ERROR);
    let json = result.json();
    assert_eq!(json["reason"], REASON_STALE);
    // 方便判斷原因：App 寫的欄位照附（§10.6）
    assert_eq!(json["appVersion"], APP_VERSION);
    assert_eq!(json["overall"], STATE_FAILURE);
    assert_eq!(json["counts"]["failing"], 1);
    assert_eq!(json["runs"].as_array().expect("runs").len(), 1);
    // 錯誤說明在 stderr，英文、純 ASCII
    assert_ne!(result.stderr, "");
    assert_ascii(&result.stderr);
}

#[test]
fn 參數錯誤不輸出JSON而且stderr是英文() {
    for command_line in [
        "",
        "status",
        "--json",
        "status --refresh",
        "status --json --bogus",
        "status --json --json",
        "status --json --refresh --refresh",
        "--json status",
        "STATUS --json",
        "--help status",
        "-h",
        "notices --json",
        "notices notices",
        "NOTICES",
        "--help notices",
        "status --json notices",
    ] {
        let harness = Harness::new();
        harness.save_status(&payload());

        let result = harness.run(&command_line.split_whitespace().collect::<Vec<_>>());

        assert_eq!(result.exit_code, EXIT_ERROR, "{command_line}");
        assert_eq!(result.stdout, "", "{command_line}");
        assert!(result.stderr.contains("Usage:"), "{command_line}");
        assert_ascii(&result.stderr);
        assert!(harness.events().is_empty(), "{command_line}");
    }
}

#[test]
fn help回0() {
    let harness = Harness::new();

    let result = harness.run(&["--help"]);

    assert_eq!(result.exit_code, EXIT_SUCCESS);
    assert!(result.stdout.contains("Usage:"));
    assert!(result.stdout.contains("status --json [--refresh]"));
    // 含行尾：--help 的導向提示也有 IsItGreenYet-cli notices，只比對子字串時刪掉用法行還是會通過
    assert!(result.stdout.contains(&format!("  IsItGreenYet-cli notices{NEW_LINE}")));
    assert_ascii(&result.stdout);
    assert_eq!(result.stderr, "");
    assert!(!harness.database().exists());
}

/// 錯誤值與 panic 都要接住（C# 版都是例外）。
#[test]
fn 未預期的例外不印出例外訊息() {
    let failures: [fn(&Harness, usize); 2] =
        [|_, _| panic!("{CHINESE_ERROR}"), |_, _| std::panic::panic_any(CHINESE_ERROR.to_owned())];
    for failure in failures {
        let mut harness = Harness::new();
        harness.save_status(&payload());
        harness.after_delay = Box::new(failure);

        let result = harness.run(REFRESH_ARGS);

        assert_eq!(result.exit_code, EXIT_ERROR);
        let json = result.json();
        assert_eq!(json["reason"], REASON_INTERNAL_ERROR);
        // 錯誤之前讀到的狀態表照附
        assert_eq!(json["overall"], STATE_SUCCESS);
        // 錯誤的訊息可能有中文，stdout、stderr 都只用固定的英文說明
        assert_eq!(result.stderr, format!("Error: Unexpected internal error. (reason: internal_error){NEW_LINE}"));
        assert_ascii(&result.stdout);
    }
}

/// 第一次寫就失敗的 stdout（例如磁碟滿了）。
struct FullDisk(usize);

impl Write for FullDisk {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        self.0 += 1;
        Err(io::ErrorKind::StorageFull.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// C# 版沒有對應的測試：stdout 只能有一個 JSON 物件，寫到一半失敗時不再寫第二個，只剩 stderr 與退出碼。
#[test]
fn stdout寫不出去時退出碼4_不寫第二個JSON() {
    let harness = Harness::new();
    harness.save_status(&payload());
    let (mut stdout, mut stderr) = (FullDisk(0), Vec::new());

    let args: Vec<String> = STATUS_ARGS.iter().map(|arg| (*arg).to_owned()).collect();
    let exit_code = cli_app::run(&args, &mut stdout, &mut stderr, &harness);

    assert_eq!(exit_code, EXIT_ERROR);
    assert_eq!(stdout.0, 1);
    let expected = format!("Error: Unexpected internal error. (reason: internal_error){NEW_LINE}");
    assert_eq!(String::from_utf8(stderr).expect("UTF-8"), expected);
}

// ── notices：LICENSE 與第三方聲明全文 ─────────────────────────────

const NOTICES: &[&str] = &["notices"];

#[test]
fn notices輸出內嵌的全文_UTF8沒有BOM_退出碼0() {
    let harness = Harness::new();

    let result = harness.run(NOTICES);

    assert_eq!(result.exit_code, EXIT_SUCCESS);
    let bytes = harness.raw_stdout();
    assert_eq!(String::from_utf8(bytes.clone()).expect("UTF-8"), embedded_notices::read_all());
    assert!(!bytes.starts_with("\u{FEFF}".as_bytes()), "輸出不能有 BOM");

    // 聲明有非 ASCII，所以不走只放純 ASCII 的 stdout
    assert!(!bytes.is_ascii());
    assert_eq!(result.stdout, "");
    assert_eq!(result.stderr, "");
}

#[test]
fn notices不碰App也不建檔() {
    let harness = Harness::new();
    let before = files(harness.workspace.root());

    harness.run(NOTICES);

    assert!(harness.events().is_empty());
    assert_eq!(files(harness.workspace.root()), before);
}

fn assert_notices_error(harness: &Harness) {
    let result = harness.run(NOTICES);

    assert_eq!(result.exit_code, EXIT_ERROR);
    assert!(harness.raw_stdout().is_empty());
    assert_eq!(result.stdout, "");
    assert!(result.stderr.starts_with("Error:"));
    assert!(!result.stderr.contains(CHINESE_ERROR));
    assert_ascii(&result.stderr);
}

#[test]
fn notices讀不到內嵌資源時stderr是英文_退出碼4_stdout沒有內容() {
    let mut harness = Harness::new();
    harness.read_notices = Box::new(|| Err(CoreError::Io(io::Error::other(CHINESE_ERROR))));

    assert_notices_error(&harness);
}

#[test]
fn notices寫不出去時stderr是英文_退出碼4_不輸出JSON() {
    let mut harness = Harness::new();
    harness.raw_stdout_error = Some(|| CoreError::Io(io::Error::other(CHINESE_ERROR)));

    assert_notices_error(&harness);
}

#[test]
fn status不碰原始的stdout() {
    let mut harness = Harness::new();
    harness.raw_stdout_error = Some(|| CoreError::InvalidOperation(CHINESE_ERROR.to_owned()));
    harness.save_status(&payload());

    let result = harness.run(STATUS_ARGS);

    assert_eq!(result.exit_code, EXIT_SUCCESS);
    assert_ascii(&result.stdout);
    assert_eq!(result.json()["state"], STATE_SUCCESS);
}
