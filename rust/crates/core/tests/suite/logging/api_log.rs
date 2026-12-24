use std::fs::{self, File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iigy_core::http::Method;
use iigy_core::logging::{ApiLog, ApiLogEntry, SecretRedactor};
use iigy_core::time::TimeSpan;
use iigy_core::tuning;
use iigy_core::uri::Uri;
use iigy_test_support::{FAKE_TOKEN, ManualClock, TAIPEI, TempWorkspace};

use super::{BYTE_ORDER_MARK, NEW_LINE, api_log, now, read_log};

const RUNS_URL: &str = "https://api.github.com/repos/octo-org/sample-app/actions/runs?per_page=30";

const JOB_LOG_URL: &str = "https://api.github.com/repos/octo-org/sample-app/actions/jobs/7/logs";

const SIGNED_URL: &str = "https://pipelines.actions.githubusercontent.com/x/y?sig=abc";

const MAX_BYTES: usize = tuning::API_LOG_MAX_BYTES as usize;

/// `FILE_SHARE_READ | FILE_SHARE_WRITE`：沒有 FILE_SHARE_DELETE，檔案開著時不能改名。
const SHARE_READ_WRITE: u32 = 0x1 | 0x2;

fn entry(url: &str, status: i32) -> ApiLogEntry {
    ApiLogEntry {
        method: Method::Get,
        url: Uri::parse(url).unwrap(),
        status_code: status,
        resource: None,
        remaining: None,
        limit: None,
        elapsed: TimeSpan::ZERO,
        redirect_to: None,
        retry_after_seconds: None,
    }
}

fn core_entry(url: &str, status: i32, remaining: i32, limit: i32) -> ApiLogEntry {
    ApiLogEntry {
        resource: Some("core".to_owned()),
        remaining: Some(remaining),
        limit: Some(limit),
        ..entry(url, status)
    }
}

fn simple_entry() -> ApiLogEntry {
    core_entry(RUNS_URL, 200, 1, 2)
}

fn api_log_path(workspace: &TempWorkspace) -> PathBuf {
    workspace.paths().logs_directory().join("api.log")
}

fn read_lines(workspace: &TempWorkspace) -> Vec<String> {
    read_log(api_log_path(workspace)).lines().map(str::to_owned).collect()
}

fn filler(length: usize) -> Vec<u8> {
    vec![b'x'; length]
}

/// 三份舊檔，內容是 one、two、three。
fn write_rotated_files(directory: &Path) {
    for (index, content) in [(1, "one"), (2, "two"), (3, "three")] {
        fs::write(directory.join(format!("api.{index}.log")), content).unwrap();
    }
}

fn read(directory: &Path, name: &str) -> String {
    fs::read_to_string(directory.join(name)).unwrap()
}

fn length(directory: &Path, name: &str) -> usize {
    fs::metadata(directory.join(name)).unwrap().len() as usize
}

/// 不含 `.tmp`：記錄檔從不用這個副檔名，有些電腦上別的程式會在暫存資料夾放一下子的 API.ROTATING.LOG.tmp。
fn file_names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        fs::read_dir(directory).unwrap().map(|file| file.unwrap().file_name().into_string().unwrap()).collect();
    names.retain(|name| !name.ends_with(".tmp"));
    names.sort();
    names
}

/// 模擬沒給 FILE_SHARE_DELETE 的程式開著檔案：改名會失敗，但仍可附加。
fn hold_open(path: &Path) -> File {
    OpenOptions::new().read(true).share_mode(SHARE_READ_WRITE).open(path).unwrap()
}

#[test]
fn api_log格式() {
    let workspace = TempWorkspace::new();

    api_log(&workspace)
        .write(&ApiLogEntry { elapsed: TimeSpan::from_millis(182), ..core_entry(RUNS_URL, 304, 4870, 5000) });

    assert_eq!(
        [
            "2026-10-24T10:07:33.123+08:00\tGET\t/repos/octo-org/sample-app/actions/runs?per_page=30\t304\tcore 4870/5000\t182ms"
        ],
        *read_lines(&workspace)
    );
}

#[test]
fn 轉址與retry_after附在行尾() {
    let workspace = TempWorkspace::new();
    let log = api_log(&workspace);
    let elapsed = TimeSpan::from_millis(40);

    log.write(&ApiLogEntry {
        elapsed,
        redirect_to: Some("https://api.github.com/repositories/42/actions/runs?per_page=30".to_owned()),
        ..core_entry(RUNS_URL, 301, 4869, 5000)
    });
    log.write(&ApiLogEntry {
        elapsed,
        redirect_to: Some(SIGNED_URL.to_owned()),
        ..core_entry(JOB_LOG_URL, 302, 4868, 5000)
    });
    log.write(&ApiLogEntry { elapsed, retry_after_seconds: Some(60), ..core_entry(RUNS_URL, 403, 4867, 5000) });

    assert_eq!(
        [
            "2026-10-24T10:07:33.123+08:00\tGET\t/repos/octo-org/sample-app/actions/runs?per_page=30\t301\tcore 4869/5000\t40ms\t→ /repositories/42/actions/runs?per_page=30",
            "2026-10-24T10:07:33.123+08:00\tGET\t/repos/octo-org/sample-app/actions/jobs/7/logs\t302\tcore 4868/5000\t40ms\t→ pipelines.actions.githubusercontent.com/x/y?***",
            "2026-10-24T10:07:33.123+08:00\tGET\t/repos/octo-org/sample-app/actions/runs?per_page=30\t403\tcore 4867/5000\t40ms\tretry-after=60",
        ],
        *read_lines(&workspace)
    );
}

#[test]
fn 轉址目標是省略scheme的相對網址時也只留主機路徑() {
    let workspace = TempWorkspace::new();

    api_log(&workspace).write(&ApiLogEntry {
        elapsed: TimeSpan::from_millis(40),
        redirect_to: Some("//pipelines.actions.githubusercontent.com/x/y?sig=abc".to_owned()),
        ..core_entry(JOB_LOG_URL, 302, 4868, 5000)
    });

    assert_eq!(
        [
            "2026-10-24T10:07:33.123+08:00\tGET\t/repos/octo-org/sample-app/actions/jobs/7/logs\t302\tcore 4868/5000\t40ms\t→ pipelines.actions.githubusercontent.com/x/y?***"
        ],
        *read_lines(&workspace)
    );
}

#[test]
fn 簽名下載主機回相對轉址時依請求網址解析並只留主機路徑() {
    let workspace = TempWorkspace::new();

    api_log(&workspace).write(&ApiLogEntry {
        elapsed: TimeSpan::from_millis(5),
        redirect_to: Some("/z/w?sig=abc".to_owned()),
        ..entry(SIGNED_URL, 302)
    });

    assert_eq!(
        [
            "2026-10-24T10:07:33.123+08:00\tGET\tpipelines.actions.githubusercontent.com/x/y?***\t302\t-\t5ms\t→ pipelines.actions.githubusercontent.com/z/w?***"
        ],
        *read_lines(&workspace)
    );
}

/// C# 版另有兩組請求網址本身是相對網址；Rust 的 `Uri` 只有絕對網址，那兩組不存在。
#[test]
fn 相對的轉址目標依請求網址解析主機與路徑() {
    let api = "https://api.github.com/repos/octo-org/sample-app/actions/runs";
    for (request, location, expected) in [
        (SIGNED_URL, "?sig=abc", "pipelines.actions.githubusercontent.com/x/y?***"),
        (SIGNED_URL, "w?sig=abc", "pipelines.actions.githubusercontent.com/x/w?***"),
        (SIGNED_URL, "/z/w", "pipelines.actions.githubusercontent.com/z/w"),
        (api, "runs?page=2", "/repos/octo-org/sample-app/actions/runs?page=2"),
        (api, "/repositories/42/actions/runs", "/repositories/42/actions/runs"),
    ] {
        let workspace = TempWorkspace::new();

        api_log(&workspace).write(&ApiLogEntry { redirect_to: Some(location.to_owned()), ..entry(request, 302) });

        let lines = read_lines(&workspace);
        assert_eq!(1, lines.len());
        assert!(lines[0].ends_with(&format!("\t→ {expected}")), "{location}: {}", lines[0]);
    }
}

#[test]
fn 簽名下載網址寫成主機與路徑() {
    let workspace = TempWorkspace::new();

    api_log(&workspace).write(&ApiLogEntry { elapsed: TimeSpan::from_millis(350), ..entry(SIGNED_URL, 200) });

    assert_eq!(
        ["2026-10-24T10:07:33.123+08:00\tGET\tpipelines.actions.githubusercontent.com/x/y?***\t200\t-\t350ms"],
        *read_lines(&workspace)
    );
}

#[test]
fn 額度欄位缺值時以減號補位() {
    for (resource, remaining, limit, expected) in [
        (None, Some(4870), Some(5000), "4870/5000"),
        (Some("core"), None, None, "core"),
        (Some("search"), Some(29), None, "search 29/-"),
        (None, None, None, "-"),
    ] {
        let workspace = TempWorkspace::new();

        api_log(&workspace).write(&ApiLogEntry {
            resource: resource.map(str::to_owned),
            remaining,
            limit,
            ..entry(RUNS_URL, 200)
        });

        let lines = read_lines(&workspace);
        let fields: Vec<&str> = lines[0].split('\t').collect();
        assert_eq!(1, lines.len());
        assert_eq!(6, fields.len());
        assert_eq!(expected, fields[4]);
    }
}

#[test]
fn 耗時取整毫秒且負值當成0() {
    let workspace = TempWorkspace::new();
    let log = api_log(&workspace);

    log.write(&ApiLogEntry { elapsed: TimeSpan::from_ticks(1_829_000), ..simple_entry() });
    log.write(&ApiLogEntry { elapsed: TimeSpan::from_millis(-5), ..simple_entry() });

    let lines = read_lines(&workspace);
    assert!(lines[0].ends_with("\t182ms"));
    assert!(lines[1].ends_with("\t0ms"));
}

#[test]
fn 時間依TimeProvider的本地時區() {
    for (offset, expected) in [
        (TimeSpan::ZERO, "2026-10-24T02:07:33.123+00:00\t"),
        // 時差有負的，也有不是整點的。
        (TimeSpan::from_mins(-210), "2026-10-23T22:37:33.123-03:30\t"),
        (TimeSpan::from_mins(345), "2026-10-24T07:52:33.123+05:45\t"),
    ] {
        let workspace = TempWorkspace::new();
        let log = ApiLog::new(
            workspace.paths().logs_directory(),
            Arc::new(SecretRedactor::new()),
            ManualClock::with_offset(now(), offset),
        );

        log.write(&simple_entry());

        assert!(read_lines(&workspace)[0].starts_with(expected), "{expected}");
    }
}

#[test]
fn 註記以井號開頭() {
    let workspace = TempWorkspace::new();

    api_log(&workspace).note("paused until 2026-10-24T10:12:00+08:00");

    assert_eq!(["# paused until 2026-10-24T10:12:00+08:00"], *read_lines(&workspace));
}

#[test]
fn 註記的換行改成空白維持一行() {
    let workspace = TempWorkspace::new();

    api_log(&workspace).note("resumed\r\nfirst\nsecond\rthird");

    assert_eq!(["# resumed first second third"], *read_lines(&workspace));
}

#[test]
fn 每一行都經過遮罩() {
    let workspace = TempWorkspace::new();
    let redactor = Arc::new(SecretRedactor::new());
    redactor.set_active_token(Some(FAKE_TOKEN));
    let log = ApiLog::new(workspace.paths().logs_directory(), redactor, ManualClock::with_offset(now(), TAIPEI));

    log.write(&core_entry(&format!("https://api.github.com/user?access_token={FAKE_TOKEN}"), 200, 1, 2));
    log.note(&format!("token {FAKE_TOKEN}"));

    let content = read_log(api_log_path(&workspace));
    assert!(!content.contains(FAKE_TOKEN));
    assert!(content.contains("/user?access_token=***"));
    assert!(content.contains("# token ***"));
}

#[test]
fn api_log超過大小輪替並保留3份() {
    let workspace = TempWorkspace::new();
    let directory = workspace.paths().logs_directory();
    fs::write(api_log_path(&workspace), filler(MAX_BYTES + 1)).unwrap();
    write_rotated_files(&directory);

    api_log(&workspace).write(&simple_entry());

    assert_eq!(1, read_lines(&workspace).len());
    assert_eq!(MAX_BYTES + 1, length(&directory, "api.1.log"));
    assert_eq!("one", read(&directory, "api.2.log"));
    assert_eq!("two", read(&directory, "api.3.log"));
    assert_eq!(["api.1.log", "api.2.log", "api.3.log", "api.log"], *file_names(&directory));
}

#[test]
fn 輪替時api_log被其他程式開著不會蓋掉舊檔且照樣寫入() {
    let workspace = TempWorkspace::new();
    let directory = workspace.paths().logs_directory();
    let path = api_log_path(&workspace);
    fs::write(&path, filler(MAX_BYTES + 1)).unwrap();
    write_rotated_files(&directory);
    let log = api_log(&workspace);

    let held = hold_open(&path);
    log.note("a");
    log.note("b");
    drop(held);

    assert_eq!("one", read(&directory, "api.1.log"));
    assert_eq!("two", read(&directory, "api.2.log"));
    assert_eq!("three", read(&directory, "api.3.log"));
    assert!(read(&directory, "api.log").ends_with(&format!("# a{NEW_LINE}# b{NEW_LINE}")));

    // 檔案關掉後的下一次寫入照常輪替。
    log.note("c");

    assert_eq!(["# c"], *read_lines(&workspace));
    assert!(length(&directory, "api.1.log") > MAX_BYTES);
    assert_eq!("one", read(&directory, "api.2.log"));
    assert_eq!("two", read(&directory, "api.3.log"));
    assert_eq!(["api.1.log", "api.2.log", "api.3.log", "api.log"], *file_names(&directory));
}

#[test]
fn 推移舊檔到一半失敗時放回api_log且舊檔都不少() {
    let workspace = TempWorkspace::new();
    let directory = workspace.paths().logs_directory();
    let path = api_log_path(&workspace);
    fs::write(&path, filler(MAX_BYTES + 1)).unwrap();
    write_rotated_files(&directory);

    // api.2.log 被開著，推移 2 → 3 時失敗。
    let held = hold_open(&directory.join("api.2.log"));
    api_log(&workspace).note("a");
    drop(held);

    assert_eq!("one", read(&directory, "api.1.log"));
    assert_eq!("two", read(&directory, "api.2.log"));
    assert_eq!("three", read(&directory, "api.3.log"));
    assert!(!directory.join("api.rotating.log").exists());
    assert!(length(&directory, "api.log") > MAX_BYTES);
    assert!(read(&directory, "api.log").ends_with(&format!("# a{NEW_LINE}")));
}

#[test]
fn 第一次輪替時沒有舊檔也能進行() {
    let workspace = TempWorkspace::new();
    let directory = workspace.paths().logs_directory();
    fs::write(api_log_path(&workspace), filler(MAX_BYTES + 1)).unwrap();

    api_log(&workspace).note("first");

    assert_eq!(["# first"], *read_lines(&workspace));
    assert_eq!(MAX_BYTES + 1, length(&directory, "api.1.log"));
    assert!(!directory.join("api.2.log").exists());
}

#[test]
fn 剛好等於上限不輪替() {
    let workspace = TempWorkspace::new();
    let directory = workspace.paths().logs_directory();
    fs::write(api_log_path(&workspace), filler(MAX_BYTES)).unwrap();

    api_log(&workspace).note("still here");

    assert!(!directory.join("api.1.log").exists());
    assert!(length(&directory, "api.log") > MAX_BYTES);
}

#[test]
fn 連續輪替後最多保留目前加3份舊檔() {
    let workspace = TempWorkspace::new();
    let directory = workspace.paths().logs_directory();
    let log = api_log(&workspace);

    for round in 1..=5 {
        fs::write(api_log_path(&workspace), filler(MAX_BYTES + round)).unwrap();
        log.note(&format!("round {round}"));
    }

    assert_eq!(1 + tuning::API_LOG_KEEP_FILES as usize, file_names(&directory).len());
    assert_eq!(["# round 5"], *read_lines(&workspace));
    // api.1.log 是最新被換下來的那份（第 5 輪寫入前的內容）。
    assert_eq!(MAX_BYTES + 5, length(&directory, "api.1.log"));
    assert_eq!(MAX_BYTES + 4, length(&directory, "api.2.log"));
    assert_eq!(MAX_BYTES + 3, length(&directory, "api.3.log"));
}

#[test]
fn 資料夾不存在時自動建立() {
    let workspace = TempWorkspace::new();
    let directory = workspace.root().join("nested").join("logs");
    let log = ApiLog::new(&directory, Arc::new(SecretRedactor::new()), ManualClock::new(now()));

    log.note("hello");

    assert_eq!(format!("# hello{NEW_LINE}"), read_log(directory.join("api.log")));
}

#[test]
fn 寫入失敗時吞掉例外() {
    let workspace = TempWorkspace::new();
    // api.log 被一個同名資料夾佔住，寫入與輪替都會失敗。
    fs::create_dir(api_log_path(&workspace)).unwrap();
    let log = api_log(&workspace);

    log.write(&simple_entry());
    log.note("x");

    assert_eq!(["api.log"], *file_names(&workspace.paths().logs_directory()));
}

#[test]
fn 沒有資料夾時不寫也不丟例外() {
    for directory in ["", "  "] {
        let log = ApiLog::new(directory, Arc::new(SecretRedactor::new()), ManualClock::new(now()));

        log.write(&simple_entry());
        log.note("x");
    }
}

#[test]
fn 多執行緒同時寫入不遺漏也不交錯() {
    const THREADS: usize = 8;
    const PER_THREAD: usize = 25;
    let workspace = TempWorkspace::new();
    let log = api_log(&workspace);

    std::thread::scope(|scope| {
        for thread in 0..THREADS {
            let log = &log;
            scope.spawn(move || {
                for index in 0..PER_THREAD {
                    let run = thread * PER_THREAD + index;
                    let url = format!("https://api.github.com/repos/octo-org/sample-app/actions/runs/{run}");
                    log.write(&core_entry(&url, 200, 1, 2));
                }
            });
        }
    });

    let lines = read_lines(&workspace);
    assert_eq!(THREADS * PER_THREAD, lines.len());
    assert!(lines.iter().all(|line| line.split('\t').count() == 6));
}

/// C# 版用 `File.AppendAllText(…, Encoding.UTF8)`：只有新檔（或空檔）的開頭有 BOM。
#[test]
fn 只有檔案開頭有BOM() {
    let workspace = TempWorkspace::new();
    let log = api_log(&workspace);

    log.note("一");
    log.note("二");

    assert_eq!(
        format!("{BYTE_ORDER_MARK}# 一{NEW_LINE}# 二{NEW_LINE}"),
        fs::read_to_string(api_log_path(&workspace)).unwrap()
    );
}
