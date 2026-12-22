//! Microsoft.Data.Sqlite 裡這個程式用到的行為：每次呼叫各用一條連線的連線池、忙線時重試、寬鬆的欄位轉型。
//!
//! 損毀的復原靠這些行為（`database_initializer`）：改名或刪除之前要能把所有閒置的連線關掉（[`clear_all_pools`]），
//! 正在用的連線用完也不可以再放回池裡，否則檔案握柄一直被抓著，搬不動也刪不掉。

use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Row, Transaction, TransactionBehavior};

use crate::time::TimeSpan;
use crate::{CoreError, Result};

/// Microsoft.Data.Sqlite 的 DefaultTimeout：別的連線佔著鎖時重試這麼久才回 SQLITE_BUSY（rusqlite 的預設是 5 秒）。
const BUSY_TIMEOUT: TimeSpan = TimeSpan::from_secs(30);

/// 閒置這麼久的連線在下一次歸還時關掉（Microsoft.Data.Sqlite 的連線池用計時器清，這裡不另外開計時器）。
/// 平常只有一條，兩條工作剛好同時讀寫時才會多出來，不留著佔記憶體。
/// 這裡用 `Instant` 沒有關係：時間相減停在 0 時是「還沒到」，只會晚一點關。
const IDLE_LIMIT: Duration = Duration::from_secs(4 * 60);

static POOLS: Mutex<Pools> = Mutex::new(Pools { generation: 0, idle: BTreeMap::new() });

/// 一次只有一條工作在關閒置的連線，見 [`clear_all_pools`]。
static CLEARING: Mutex<()> = Mutex::new(());

struct Pools {
    /// 每清空一次加 1。連線記得自己是哪一代的，歸還時已經換代就直接關掉。
    generation: u64,
    /// 閒置的連線，鍵是呼叫端給的資料庫路徑。最近歸還的在最後面，先拿來用。
    idle: BTreeMap<PathBuf, Vec<IdleConnection>>,
}

struct IdleConnection {
    connection: Connection,
    since: Instant,
}

/// 關掉所有閒置的連線；正在用的在歸還時關掉（C# 的 `SqliteConnection.ClearAllPools`）。
///
/// 改名、刪除資料庫檔之前一定要呼叫。程式結束前也要呼叫一次：最後一條連線關閉時 SQLite 才會把 WAL 寫回主檔並刪掉附屬檔。
pub fn clear_all_pools() {
    // 別條工作可能剛把我們要的連線拿走、還在關：等它關好才返回，否則呼叫端接著改名會因為檔案還開著而失敗
    // （同時跑的測試各用自己的資料庫，但是連線池是共用的）。
    let _clearing = CLEARING.lock();
    let idle = {
        let mut pools = POOLS.lock();
        pools.generation += 1;
        std::mem::take(&mut pools.idle)
    };
    // 關閉連線會讀寫檔案，不在鎖裡做；函式返回時都已經關好。
    drop(idle);
}

/// 從連線池拿來的連線，離開範圍時歸還。
pub(super) struct PooledConnection {
    /// 只有 `drop` 會拿走。
    connection: Option<Connection>,
    path: PathBuf,
    generation: u64,
}

/// 拿一條可讀寫的連線：有閒置的就用，沒有就新開（檔案不存在時建立）。
pub(super) fn open(path: &Path) -> Result<PooledConnection> {
    let (idle, generation) = {
        let mut pools = POOLS.lock();
        (pools.idle.get_mut(path).and_then(Vec::pop), pools.generation)
    };
    let connection = match idle {
        Some(idle) => idle.connection,
        None => open_with(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE, BUSY_TIMEOUT)?,
    };
    Ok(PooledConnection { connection: Some(connection), path: path.to_owned(), generation })
}

/// 唯讀、不進連線池的連線（`Mode=ReadOnly;Pooling=False`）。檔案不存在時是錯誤，不會建立。
pub(super) fn open_read_only(path: &Path, busy_timeout: TimeSpan) -> Result<Connection> {
    open_with(path, OpenFlags::SQLITE_OPEN_READ_ONLY, busy_timeout)
}

fn open_with(path: &Path, flags: OpenFlags, busy_timeout: TimeSpan) -> Result<Connection> {
    // sqlite3_busy_timeout 的單位是毫秒、型別是 int，更長的在 rusqlite 裡會 panic。
    const MAX_BUSY_TIMEOUT: TimeSpan = TimeSpan::from_millis(i32::MAX as i64);

    let connection = Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(busy_timeout.min(MAX_BUSY_TIMEOUT).to_duration())?;
    Ok(connection)
}

impl PooledConnection {
    /// 寫入用的交易，一開始就取得寫入鎖（C# 的 `BeginTransaction()`）。
    /// rusqlite 的預設要到第一次寫入才取得，先讀再寫時別的連線剛好寫過就會立刻失敗，不會等。
    pub(super) fn begin(&mut self) -> Result<Transaction<'_>> {
        Ok(self.transaction_with_behavior(TransactionBehavior::Immediate)?)
    }
}

impl Deref for PooledConnection {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.connection.as_ref().expect("the connection is only taken by drop")
    }
}

impl DerefMut for PooledConnection {
    fn deref_mut(&mut self) -> &mut Connection {
        self.connection.as_mut().expect("the connection is only taken by drop")
    }
}

impl Drop for PooledConnection {
    fn drop(&mut self) {
        let Some(connection) = self.connection.take() else {
            return;
        };
        // 交易沒有結束（回復也失敗）的連線不能再用，關閉時 SQLite 會回復。
        if !connection.is_autocommit() {
            return;
        }

        // 閒置的連線不留頁面快取（每條最多 2 MB）：程式會連續執行好幾週，下次用到時從系統的檔案快取重讀就好。
        let _ = connection.release_memory();

        // 要關閉的連線都等放開鎖之後才關。
        let mut closing = Vec::new();
        let now = Instant::now();
        let returned = IdleConnection { connection, since: now };
        let mut pools = POOLS.lock();
        if pools.generation == self.generation {
            let idle = pools.idle.entry(std::mem::take(&mut self.path)).or_default();
            let expired = idle.partition_point(|entry| now.duration_since(entry.since) > IDLE_LIMIT);
            closing.extend(idle.drain(..expired));
            idle.push(returned);
        } else {
            closing.push(returned);
        }
        drop(pools);
        drop(closing);
    }
}

// ── 欄位轉型 ──────────────────────────────────────────────────────
//
// 和 Microsoft.Data.Sqlite 一樣交給 SQLite 的規則轉型（sqlite3_column_text、sqlite3_column_int64…），型別不符不是錯誤：
// 只有 NULL 與超出 32 位元的整數才是。rusqlite 內建的轉型比較嚴格，檔案被外部改過時，C# 版讀得到的資料它會整批讀不到。

pub(super) fn text(row: &Row<'_>, column: &str) -> Result<String> {
    text_or_null(row, column)?.ok_or_else(|| null_error(column))
}

pub(super) fn text_or_null(row: &Row<'_>, column: &str) -> Result<Option<String>> {
    Ok(match row.get_ref(column)? {
        ValueRef::Null => None,
        ValueRef::Integer(value) => Some(value.to_string()),
        ValueRef::Real(value) => Some(value.to_string()),
        // 不是 UTF-8 的位元組換成 U+FFFD，同 .NET。
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
    })
}

pub(super) fn int64(row: &Row<'_>, column: &str) -> Result<i64> {
    int64_or_null(row, column)?.ok_or_else(|| null_error(column))
}

pub(super) fn int64_or_null(row: &Row<'_>, column: &str) -> Result<Option<i64>> {
    Ok(match row.get_ref(column)? {
        ValueRef::Null => None,
        ValueRef::Integer(value) => Some(value),
        // 捨去小數，超出範圍時停在上下限：Rust 的 as 和 SQLite 的規則相同。
        ValueRef::Real(value) => Some(value as i64),
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => Some(leading_integer(bytes)),
    })
}

pub(super) fn int32(row: &Row<'_>, column: &str) -> Result<i32> {
    int32_or_null(row, column)?.ok_or_else(|| null_error(column))
}

pub(super) fn int32_or_null(row: &Row<'_>, column: &str) -> Result<Option<i32>> {
    int64_or_null(row, column)?
        .map(|value| {
            i32::try_from(value)
                .map_err(|_| CoreError::Data(format!("cache.db 的欄位 {column} 超出 32 位元整數的範圍：{value}。")))
        })
        .transpose()
}

pub(super) fn boolean(row: &Row<'_>, column: &str) -> Result<bool> {
    Ok(int64(row, column)? != 0)
}

pub(super) fn double(row: &Row<'_>, column: &str) -> Result<f64> {
    match row.get_ref(column)? {
        ValueRef::Null => Err(null_error(column)),
        ValueRef::Integer(value) => Ok(value as f64),
        ValueRef::Real(value) => Ok(value),
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => Ok(leading_number(bytes)),
    }
}

fn null_error(column: &str) -> CoreError {
    CoreError::InvalidOperation(format!("cache.db 的欄位 {column} 是 NULL。"))
}

/// SQLite 把文字轉成整數的規則：略過開頭的空白，讀到不是數字為止；一個數字都沒有時是 0，超出範圍時停在上下限。
fn leading_integer(bytes: &[u8]) -> i64 {
    let (negative, digits) = split_sign(skip_spaces(bytes));
    let magnitude = digits.iter().take_while(|byte| byte.is_ascii_digit()).try_fold(0_i64, |value, byte| {
        // 往負的方向累加，i64::MIN 才放得下。
        value.checked_mul(10)?.checked_sub(i64::from(byte - b'0'))
    });
    match (magnitude, negative) {
        (Some(value), true) => value,
        (Some(value), false) => value.checked_neg().unwrap_or(i64::MAX),
        (None, true) => i64::MIN,
        (None, false) => i64::MAX,
    }
}

/// 同 [`leading_integer`]，但是認得小數與指數。
fn leading_number(bytes: &[u8]) -> f64 {
    let number = skip_spaces(bytes);
    let (_, unsigned) = split_sign(number);
    let count = |from: usize| unsigned[from..].iter().take_while(|byte| byte.is_ascii_digit()).count();

    let whole = count(0);
    let mut end = whole;
    let mut digits = whole;
    if unsigned.get(end) == Some(&b'.') {
        let fraction = count(end + 1);
        digits += fraction;
        end += 1 + fraction;
    }
    if digits == 0 {
        return 0.0;
    }
    if matches!(unsigned.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(unsigned.get(end + 1), Some(b'+' | b'-')));
        let exponent = count((end + 1 + sign).min(unsigned.len()));
        if exponent > 0 {
            end += 1 + sign + exponent;
        }
    }
    let length = number.len() - unsigned.len() + end;
    std::str::from_utf8(&number[..length]).ok().and_then(|text| text.parse().ok()).unwrap_or(0.0)
}

fn skip_spaces(bytes: &[u8]) -> &[u8] {
    // sqlite3Isspace：空白、\t、\n、\v、\f、\r。
    let start = bytes.iter().position(|byte| !matches!(byte, b' ' | b'\t'..=b'\r')).unwrap_or(bytes.len());
    &bytes[start..]
}

fn split_sign(bytes: &[u8]) -> (bool, &[u8]) {
    match bytes {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, bytes),
    }
}
