//! 直接用 SQL 看資料庫的內容，以及共用的假資料庫（PhaseOneDatabase.cs、MonitorEngineReviewTests 的 CorruptTable）。

use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use iigy_core::data::{clear_all_pools, database_initializer};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_test_support::{ManualClock, TempWorkspace};
use rusqlite::types::Value;
use rusqlite::{Connection, Params};

pub fn at(date: (i32, u32, u32), time: (u32, u32, u32)) -> DateTimeOffset {
    DateTimeOffset::new(date, time, TimeSpan::ZERO)
}

/// 不進連線池的連線。
pub fn connect(database_path: &Path) -> Connection {
    Connection::open(database_path).expect("open")
}

/// 第一列第一欄；沒有資料列或值是 NULL 時是 `None`（C# 測試的 `Scalar`）。
pub fn scalar(database_path: &Path, sql: &str, params: impl Params) -> Option<Value> {
    let connection = connect(database_path);
    let mut statement = connection.prepare(sql).expect("prepare");
    let mut rows = statement.query(params).expect("query");
    rows.next().expect("step").map(|row| row.get(0).expect("value")).filter(|value| *value != Value::Null)
}

pub fn scalar_text(database_path: &Path, sql: &str) -> Option<String> {
    scalar(database_path, sql, []).map(|value| match value {
        Value::Text(text) => text,
        other => panic!("not text: {other:?}"),
    })
}

pub fn scalar_integer(database_path: &Path, sql: &str) -> Option<i64> {
    scalar(database_path, sql, []).map(|value| match value {
        Value::Integer(number) => number,
        other => panic!("not an integer: {other:?}"),
    })
}

/// `source`：資料表，後面可以接 WHERE。
pub fn count(database_path: &Path, source: &str) -> i64 {
    scalar_integer(database_path, &format!("SELECT COUNT(*) FROM {source};")).expect("count")
}

pub fn execute(database_path: &Path, sql: &str) {
    connect(database_path).execute_batch(sql).expect("execute");
}

pub fn ensure(workspace: &TempWorkspace) {
    let clock = ManualClock::new(at((2026, 10, 24), (2, 0, 0)));
    database_initializer::ensure(&workspace.paths().cache_db_path(), &*clock).expect("ensure");
}

pub const PHASE_TWO_TABLES: [&str; 3] = ["pending_reruns", "repo_permissions", "status_snapshot"];

/// 第一階段的 cache.db：照目前的方式建好，再拿掉第二階段新增的三張表（第二階段 spec §10.2），
/// 剩下的 13 張表就是第一階段建的樣子（第二階段只加表，不改既有的欄位）。
pub fn create_phase_one_database(workspace: &TempWorkspace) {
    ensure(workspace);
    for table in PHASE_TWO_TABLES {
        execute(&workspace.paths().cache_db_path(), &format!("DROP TABLE IF EXISTS {table};"));
    }
}

/// 把一張表的第一頁蓋成垃圾：開得了檔，讀到這張表時才是 SQLITE_CORRUPT。
pub fn corrupt_table(database_path: &Path, table: &str) {
    let (root_page, page_size) = {
        let connection = connect(database_path);
        // 先把 WAL 寫回主檔：之後蓋掉的頁面才是 SQLite 真正會讀的那一份。
        connection.query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |_| Ok(())).expect("checkpoint");
        let root_page: i64 = connection
            .query_row(
                "SELECT rootpage FROM sqlite_master WHERE type IN ('table', 'index') AND name = ?1;",
                [table],
                |row| row.get(0),
            )
            .expect("rootpage");
        let page_size: i64 = connection.query_row("PRAGMA page_size;", [], |row| row.get(0)).expect("page size");
        (root_page, page_size)
    };

    clear_all_pools();
    let mut file = std::fs::OpenOptions::new().write(true).open(database_path).expect("open file");
    file.seek(SeekFrom::Start(((root_page - 1) * page_size) as u64)).expect("seek");
    file.write_all(&vec![0xFF; page_size as usize]).expect("write");
}

/// 保留 SQLite 的 100 bytes 檔頭，把第 1 頁其餘內容（sqlite_schema 所在）蓋成垃圾。
pub fn garble_first_page(content: &mut [u8]) {
    const SQLITE_HEADER_BYTES: usize = 100;
    const GARBAGE_BYTES: usize = 3000;
    content.iter_mut().skip(SQLITE_HEADER_BYTES).take(GARBAGE_BYTES).for_each(|byte| *byte = 0xFF);
}
