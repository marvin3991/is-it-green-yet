//! 錯誤型別，以及「攔下例外繼續跑」的入口（C# 的 `catch (Exception ex)`）。

use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::future::poll_fn;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::task::Poll;

pub type Result<T> = std::result::Result<T, CoreError>;

/// Core 裡所有會往外傳的錯誤。
#[derive(Debug)]
pub enum CoreError {
    /// 操作被取消（C# 的 `OperationCanceledException`）。
    Cancelled,
    /// 引擎已經釋放（`ObjectDisposedException`）。
    Disposed,
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    /// JSON 格式或內容不符（`JsonException`）。
    Json(String),
    /// 資料內容的格式錯誤（`FormatException`、`InvalidDataException`）。
    Data(String),
    Argument(String),
    InvalidOperation(String),
    /// 作業系統呼叫失敗（`Win32Exception`）：錯誤碼與系統的說明。
    Os {
        code: i32,
        message: String,
    },
    /// 攔下來的 panic：索引超出範圍、溢位等程式錯誤，在 C# 是例外。
    Panic(String),
    /// 換一個給使用者看的訊息，保留原因（C# 的 `InnerException`）。
    Context {
        message: String,
        source: Box<CoreError>,
    },
}

/// SQLite 主要錯誤碼（<https://www.sqlite.org/rescode.html>）。
const SQLITE_BUSY: i32 = 5;
const SQLITE_LOCKED: i32 = 6;
const SQLITE_CORRUPT: i32 = 11;
const SQLITE_NOTADB: i32 = 26;
/// 延伸錯誤碼的低 8 位元是主要錯誤碼。
const PRIMARY_CODE_MASK: i32 = 0xFF;

impl CoreError {
    pub fn context(self, message: impl Into<String>) -> Self {
        Self::Context { message: message.into(), source: Box::new(self) }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    /// 寫進 error.log 與橫幅去重用的種類名稱；和 C# 的例外型別對應，兩個版本的紀錄看起來一樣。
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Cancelled => "OperationCanceledException",
            Self::Disposed => "ObjectDisposedException",
            Self::Sqlite(_) => "SqliteException",
            Self::Io(_) => "IOException",
            Self::Json(_) => "JsonException",
            Self::Data(_) => "FormatException",
            Self::Argument(_) => "ArgumentException",
            Self::InvalidOperation(_) | Self::Context { .. } => "InvalidOperationException",
            Self::Os { .. } => "Win32Exception",
            Self::Panic(_) => "Panic",
        }
    }

    /// 這個錯誤包著的錯誤。
    pub fn inner(&self) -> Option<&CoreError> {
        match self {
            Self::Context { source, .. } => Some(source),
            _ => None,
        }
    }

    /// SQLite 的主要錯誤碼；不是 SQLite 的錯誤時是 `None`。
    pub fn sqlite_code(&self) -> Option<i32> {
        match self {
            Self::Sqlite(rusqlite::Error::SqliteFailure(error, _)) => {
                Some(error.extended_code.get() & PRIMARY_CODE_MASK)
            }
            Self::Sqlite(rusqlite::Error::SqlInputError { error, .. }) => {
                Some(error.extended_code.get() & PRIMARY_CODE_MASK)
            }
            _ => None,
        }
    }

    /// 錯誤本身或它包著的錯誤是資料庫損毀（SQLITE_CORRUPT、SQLITE_NOTADB）。
    pub fn is_database_corruption(&self) -> bool {
        matches!(self.sqlite_code(), Some(SQLITE_CORRUPT | SQLITE_NOTADB))
            || self.inner().is_some_and(Self::is_database_corruption)
    }

    /// 別的連線佔著鎖（SQLITE_BUSY、SQLITE_LOCKED）。
    pub fn is_database_busy(&self) -> bool {
        matches!(self.sqlite_code(), Some(SQLITE_BUSY | SQLITE_LOCKED))
    }

    fn from_panic(payload: Box<dyn Any + Send>) -> Self {
        let text = payload
            .downcast_ref::<&'static str>()
            .map(|text| (*text).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".to_owned());
        let place = LAST_PANIC.with(|slot| slot.borrow_mut().take());
        Self::Panic(match place {
            Some(place) => format!("{text}（{place}）"),
            None => text,
        })
    }
}

/// 給使用者看或寫進記錄的訊息（C# 的 `Exception.Message`）。
impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("The operation was canceled."),
            Self::Disposed => f.write_str("Cannot access a disposed object."),
            Self::Sqlite(error) => error.fmt(f),
            Self::Io(error) => error.fmt(f),
            Self::Json(text)
            | Self::Data(text)
            | Self::Argument(text)
            | Self::InvalidOperation(text)
            | Self::Panic(text) => f.write_str(text),
            Self::Os { message, .. } => f.write_str(message),
            Self::Context { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for CoreError {}

impl From<rusqlite::Error> for CoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<std::io::Error> for CoreError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for CoreError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error.to_string())
    }
}

thread_local! {
    /// 這個執行緒最近一次 panic 的位置，由 [`install_panic_hook`] 記下、[`attempt`] 取走。
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// 讓 [`attempt`] 攔到的 panic 帶上程式位置。App 與命令列啟動時呼叫一次；沒有呼叫時照樣攔得到，只是沒有位置。
/// `forward`：沒有被攔下的 panic 會直接結束執行緒，要不要另外印出來由呼叫端決定。
pub fn install_panic_hook(forward: impl Fn(&str) + Send + Sync + 'static) {
    std::panic::set_hook(Box::new(move |info| {
        let place = info.location().map(|at| format!("{}:{}:{}", at.file(), at.line(), at.column()));
        forward(place.as_deref().unwrap_or("unknown"));
        LAST_PANIC.with(|slot| *slot.borrow_mut() = place);
    }));
}

/// 執行 `work`，把 panic 也變成 [`CoreError::Panic`]。C# 裡 `catch (Exception)` 的地方都要用這個（或 [`attempt_async`]）：
/// 索引超出範圍、時間溢位在 Rust 是 panic，只看 `Result` 會讓整個引擎停掉。
pub fn attempt<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|payload| Err(CoreError::from_panic(payload)))
}

/// 同 [`attempt`]，給非同步的工作用。
pub async fn attempt_async<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    let mut work = pin!(work);
    poll_fn(|cx| match catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(cx))) {
        Ok(poll) => poll,
        Err(payload) => Poll::Ready(Err(CoreError::from_panic(payload))),
    })
    .await
}
