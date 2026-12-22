//! 命令列讀狀態表（StatusSnapshotReaderTests.cs；第二階段 spec §10.4）：只讀、不建檔、不改名，鎖定與損毀都回結果種類而不是錯誤。

use std::fs;
use std::path::Path;
use std::time::Instant;

use iigy_core::CoreError;
use iigy_core::data::status_snapshot_reader::{read, timeout_seconds};
use iigy_core::data::{CacheRepository, StatusReadKind, StatusReadResult, StatusSnapshotRow, clear_all_pools};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::{ManualClock, TempWorkspace};

use super::support::{
    at, connect, corrupt_table, create_phase_one_database, ensure, execute, garble_first_page, scalar_text,
};

/// 鎖定測試用的逾時；斷言耗時在這個值加 [`LOCKED_SLACK`] 之內。
const SHORT_TIMEOUT: TimeSpan = TimeSpan::from_secs(1);
const LOCKED_SLACK: TimeSpan = TimeSpan::from_secs(2);

fn now() -> DateTimeOffset {
    at((2026, 10, 29), (2, 0, 0))
}

fn snapshot() -> StatusSnapshotRow {
    StatusSnapshotRow {
        written_at: now(),
        heartbeat_at: now() + TimeSpan::from_secs(1),
        stopped_at: Some(now() + TimeSpan::from_secs(30)),
        app_version: "0.2.0+test".to_owned(),
        status_json: r#"{"schemaVersion":1,"overall":"success"}"#.to_owned(),
        refresh_started_seq: 7,
        refresh_done_seq: 6,
        refresh_partial: true,
    }
}

fn save_snapshot(database: &Path) {
    CacheRepository::new(database, ManualClock::new(now())).save_status_snapshot(&snapshot()).unwrap();
}

fn result(kind: StatusReadKind) -> StatusReadResult {
    StatusReadResult { kind, row: None }
}

fn ok() -> StatusReadResult {
    StatusReadResult { kind: StatusReadKind::Ok, row: Some(snapshot()) }
}

#[test]
fn 沒有檔案回no_database而且不建檔() {
    let workspace = TempWorkspace::new();

    let actual = read(&workspace.paths().cache_db_path(), tuning::CLI_DB_BUSY_TIMEOUT).unwrap();

    assert_eq!(actual, result(StatusReadKind::NoDatabase));
    for name in ["cache.db", "cache.db-wal", "cache.db-shm"] {
        assert!(!workspace.file(name).exists(), "{name}");
    }
}

#[test]
fn 第一階段的資料庫回no_table() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    create_phase_one_database(&workspace);

    let actual = read(&database, tuning::CLI_DB_BUSY_TIMEOUT).unwrap();

    // 只讀：不會順手補建表
    assert_eq!(actual, result(StatusReadKind::NoTable));
    let sql = "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'status_snapshot';";
    assert_eq!(scalar_text(&database, sql), None);
}

#[test]
fn 空的狀態表回no_row() {
    let workspace = TempWorkspace::new();
    ensure(&workspace);

    let actual = read(&workspace.paths().cache_db_path(), tuning::CLI_DB_BUSY_TIMEOUT).unwrap();

    assert_eq!(actual, result(StatusReadKind::NoRow));
}

#[test]
fn 有資料回ok() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&workspace);
    save_snapshot(&database);

    // status_json 原樣交回，由命令列解析
    assert_eq!(read(&database, tuning::CLI_DB_BUSY_TIMEOUT).unwrap(), ok());
}

#[test]
fn schema版本不符回schema_mismatch() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&workspace);
    save_snapshot(&database);
    execute(&database, "UPDATE schema_version SET version = version + 1;");

    let actual = read(&database, tuning::CLI_DB_BUSY_TIMEOUT).unwrap();

    assert_eq!(actual, result(StatusReadKind::SchemaMismatch));
}

#[test]
fn app持有寫入交易時仍讀得到最後提交的值() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&workspace);
    save_snapshot(&database);

    let writer = connect(&database);
    writer
        .execute_batch("BEGIN IMMEDIATE; UPDATE status_snapshot SET status_json = '{}', refresh_done_seq = 99;")
        .unwrap();

    // 第二階段 spec §11.2 的實驗結果：WAL 下唯讀讀取不會被寫入交易擋住，讀到的是最後一次已提交的值
    assert_eq!(read(&database, SHORT_TIMEOUT).unwrap(), ok());
}

#[test]
fn 寫入鎖住超過逾時回locked() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&workspace);
    save_snapshot(&database);
    clear_all_pools();

    // WAL 模式下 BEGIN EXCLUSIVE 擋不住讀取；locking_mode=EXCLUSIVE 的連線一旦寫入就獨占整個檔案，讀取會一直拿到 BUSY。
    let locker = connect(&database);
    locker
        .execute_batch(
            "PRAGMA locking_mode = EXCLUSIVE; BEGIN IMMEDIATE; UPDATE status_snapshot SET refresh_done_seq = 99;",
        )
        .unwrap();

    let started = Instant::now();
    let actual = read(&database, SHORT_TIMEOUT).unwrap();
    let elapsed = started.elapsed();

    assert_eq!(actual, result(StatusReadKind::Locked));
    assert!(elapsed >= SHORT_TIMEOUT.to_duration() / 2, "沒有等：{elapsed:?}");
    assert!(elapsed < (SHORT_TIMEOUT + LOCKED_SLACK).to_duration(), "耗時 {elapsed:?}");
}

#[test]
fn 損毀的檔案回corrupt而且不改名() {
    type MakeContent = fn(&TempWorkspace) -> Vec<u8>;
    // 檔頭正確、第 1 頁（sqlite_schema）其餘內容是垃圾：讀表時才回 SQLITE_CORRUPT。
    let garbled: MakeContent = |workspace: &TempWorkspace| {
        let database = workspace.paths().cache_db_path();
        ensure(workspace);
        clear_all_pools();
        let mut content = fs::read(&database).unwrap();
        garble_first_page(&mut content);
        for name in ["cache.db-wal", "cache.db-shm"] {
            let _ = fs::remove_file(workspace.file(name));
        }
        content
    };
    // 根本不是 SQLite 檔：SQLITE_NOTADB。
    let garbage: MakeContent = |_: &TempWorkspace| "這不是 SQLite 檔，是使用者誤蓋上去的垃圾內容".as_bytes().to_vec();

    for make_content in [garbage, garbled] {
        let workspace = TempWorkspace::new();
        let database = workspace.paths().cache_db_path();
        let content = make_content(&workspace);
        fs::write(&database, &content).unwrap();

        let actual = read(&database, tuning::CLI_DB_BUSY_TIMEOUT).unwrap();

        // 絕不改名或重建（第二階段 spec §10.4），原檔原封不動
        assert_eq!(actual, result(StatusReadKind::Corrupt));
        assert_eq!(fs::read(&database).unwrap(), content);
        let names = fs::read_dir(workspace.root()).unwrap().map(|entry| entry.unwrap().file_name());
        assert!(!names.into_iter().any(|name| name.to_string_lossy().contains(".corrupt-")));
    }
}

/// C# 版另外檢查連線字串的 `Mode=ReadOnly;Pooling=False`；這裡沒有連線字串，由「不建檔」與「唯讀的連線不能寫」的結果看得出來。
#[test]
fn 逾時無條件進位到整數秒而且最少1秒() {
    for (milliseconds, expected) in [(5000, 5), (1200, 2), (1000, 1), (1, 1), (0, 1), (-3000, 1)] {
        assert_eq!(timeout_seconds(TimeSpan::from_millis(milliseconds)), expected, "{milliseconds}");
    }
}

#[test]
fn 逾時超過整數範圍時取整數上限() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&workspace);

    assert_eq!(timeout_seconds(TimeSpan::MAX), i32::MAX);
    // SQLite 的逾時單位是毫秒，換算時不可以溢位
    assert_eq!(read(&database, TimeSpan::MAX).unwrap(), result(StatusReadKind::NoRow));
}

// ── 移植版另外加的 ─────────────────────────────────────────────────

#[test]
fn 狀態表本身損毀回corrupt() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&workspace);
    save_snapshot(&database);
    corrupt_table(&database, "status_snapshot");

    assert_eq!(read(&database, SHORT_TIMEOUT).unwrap(), result(StatusReadKind::Corrupt));
}

#[test]
fn 時間欄位的格式錯誤原樣回傳() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&workspace);
    save_snapshot(&database);
    execute(&database, "UPDATE status_snapshot SET written_at = '昨天';");

    assert!(matches!(read(&database, SHORT_TIMEOUT), Err(CoreError::Data(_))));
}

#[test]
fn 路徑是空白或被資料夾佔住() {
    let workspace = TempWorkspace::new();
    fs::create_dir(workspace.file("cache.db")).unwrap();

    assert!(matches!(read(Path::new(" "), SHORT_TIMEOUT), Err(CoreError::Argument(_))));
    let occupied = read(&workspace.paths().cache_db_path(), SHORT_TIMEOUT).unwrap();
    assert_eq!(occupied, result(StatusReadKind::NoDatabase));
}
