//! 命令列用的唯讀讀取（StatusSnapshotReader.cs；第二階段 spec §10.4）：唯讀、不進連線池的連線，一個讀取交易讀完就關閉。
//! 檔案不存在時不建立；絕不呼叫 `database_initializer` 的 `ensure` 或 `recover`，損毀時也不改名、不重建。
//!
//! cache.db 是 WAL 模式，唯讀連線可能在旁邊建立 `-wal`、`-shm` 附屬檔（第二階段 spec §11.2）。
//! 鎖定、損毀以外的 SQLite 錯誤（例如磁碟錯誤、開不了檔）與資料內容的格式錯誤（時間欄位不是 ISO 8601 時的 [`CoreError::Data`]）原樣回傳；
//! 命令列把它們當成讀 DB 失敗（§10.6 第 4 列 db_error），不是未預期的錯誤。
//!
//! [`CoreError::Data`]: crate::CoreError::Data

use std::collections::HashSet;
use std::path::Path;

use rusqlite::{Connection, named_params};

use super::cache_repository::read_status_snapshot;
use super::database_initializer::CURRENT_SCHEMA_VERSION;
use super::{StatusSnapshotRow, require_path, sqlite};
use crate::Result;
use crate::time::TimeSpan;

/// Microsoft.Data.Sqlite 的 DefaultTimeout 是整數秒，0 代表不逾時（一直重試），所以至少 1 秒。
const MIN_TIMEOUT_SECONDS: i32 = 1;

const SCHEMA_VERSION_TABLE: &str = "schema_version";
const STATUS_SNAPSHOT_TABLE: &str = "status_snapshot";

/// 命令列讀狀態表的結果種類（第二階段 spec §10.4、§10.6）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusReadKind {
    /// 讀到那一列。
    Ok,
    /// cache.db 不存在（App 從沒執行過）。
    NoDatabase,
    /// 沒有 status_snapshot 表（第一階段的 DB，或 App 還在建立資料庫）。
    NoTable,
    /// 表在，但 App 還沒寫過。
    NoRow,
    /// 別的連線佔著鎖，重試到逾時仍讀不到。
    Locked,
    /// 檔案損毀（SQLITE_CORRUPT、SQLITE_NOTADB）。
    Corrupt,
    /// schema_version 不是這個版本認得的值。
    SchemaMismatch,
}

/// `row` 只有 [`StatusReadKind::Ok`] 時有值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusReadResult {
    pub kind: StatusReadKind,
    pub row: Option<StatusSnapshotRow>,
}

impl StatusReadResult {
    const fn without_row(kind: StatusReadKind) -> Self {
        Self { kind, row: None }
    }
}

/// `busy_timeout`：遇到鎖定時重試的上限（命令列用 `tuning::CLI_DB_BUSY_TIMEOUT`），無條件進位到整數秒。
pub fn read(database_path: &Path, busy_timeout: TimeSpan) -> Result<StatusReadResult> {
    require_path(database_path)?;

    // 唯讀模式本來就不會建檔；先查是為了回明確的結果，而不是 SQLITE_CANTOPEN。
    if !database_path.is_file() {
        return Ok(StatusReadResult::without_row(StatusReadKind::NoDatabase));
    }

    match read_in_transaction(database_path, busy_timeout) {
        Err(error) if error.is_database_busy() => Ok(StatusReadResult::without_row(StatusReadKind::Locked)),
        Err(error) if error.is_database_corruption() => Ok(StatusReadResult::without_row(StatusReadKind::Corrupt)),
        // 檢查之後、開啟之前檔案被移走（例如 App 正在把損毀檔改名）：當成沒有資料庫。
        Err(error) if error.sqlite_code().is_some() && !database_path.is_file() => {
            Ok(StatusReadResult::without_row(StatusReadKind::NoDatabase))
        }
        result => result,
    }
}

/// 唯讀、不進連線池的連線。
pub(super) fn open(database_path: &Path, busy_timeout: TimeSpan) -> Result<Connection> {
    sqlite::open_read_only(database_path, TimeSpan::from_secs(timeout_seconds(busy_timeout).into()))
}

/// 無條件進位到整數秒，範圍限制在 1 秒到 `i32::MAX` 秒。
pub fn timeout_seconds(busy_timeout: TimeSpan) -> i32 {
    busy_timeout.total_seconds().ceil().clamp(MIN_TIMEOUT_SECONDS.into(), i32::MAX.into()) as i32
}

/// 依序判斷：schema 版本不符 → 沒有表 → 沒有列。schema_version 表不存在或還沒有資料列（App 正在建立資料庫）時不算不符，
/// 交給後面的判斷（多半是 [`StatusReadKind::NoTable`]）。
fn read_in_transaction(database_path: &Path, busy_timeout: TimeSpan) -> Result<StatusReadResult> {
    let mut connection = open(database_path, busy_timeout)?;

    // 延遲交易（rusqlite 的預設）：第一個 SELECT 才開始讀取交易，之後的查詢都看同一個已提交的版本；唯讀連線不能 BEGIN IMMEDIATE。
    let transaction = connection.transaction()?;
    let tables = existing_tables(&transaction)?;

    if tables.contains(SCHEMA_VERSION_TABLE) && has_other_schema_version(&transaction)? {
        return Ok(StatusReadResult::without_row(StatusReadKind::SchemaMismatch));
    }
    if !tables.contains(STATUS_SNAPSHOT_TABLE) {
        return Ok(StatusReadResult::without_row(StatusReadKind::NoTable));
    }

    Ok(match read_status_snapshot(&transaction)? {
        Some(row) => StatusReadResult { kind: StatusReadKind::Ok, row: Some(row) },
        None => StatusReadResult::without_row(StatusReadKind::NoRow),
    })
}

fn existing_tables(connection: &Connection) -> Result<HashSet<String>> {
    let mut statement = connection.prepare(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ($schemaVersion, $statusSnapshot);",
    )?;
    statement
        .query_and_then(
            named_params! {"$schemaVersion": SCHEMA_VERSION_TABLE, "$statusSnapshot": STATUS_SNAPSHOT_TABLE},
            |row| sqlite::text(row, "name"),
        )?
        .collect()
}

/// 有任何一列不是目前的版本（包含 NULL）就算不符。
fn has_other_schema_version(connection: &Connection) -> Result<bool> {
    Ok(connection
        .prepare("SELECT 1 FROM schema_version WHERE version IS NOT $version LIMIT 1;")?
        .exists(named_params! {"$version": CURRENT_SCHEMA_VERSION})?)
}
