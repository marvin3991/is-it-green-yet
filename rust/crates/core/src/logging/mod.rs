//! api.log、error.log 與遮罩（Logging/*.cs；spec §13.4、§14.4）。

mod api_log;
mod error_log;
mod secret_redactor;

use std::fs::OpenOptions;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

pub use api_log::{ApiLog, ApiLogEntry};
pub use error_log::ErrorLog;
pub use secret_redactor::SecretRedactor;

/// 兩個 log 都用 Windows 的換行（C# 的 `Environment.NewLine`）。
const NEW_LINE: &str = "\r\n";

const BYTE_ORDER_MARK: &[u8] = "\u{FEFF}".as_bytes();

/// 沒有指定資料夾（空白）時整個不寫。
fn usable_directory(directory: PathBuf) -> Option<PathBuf> {
    (!crate::is_blank(&directory.to_string_lossy())).then_some(directory)
}

/// C# 的 `File.AppendAllText(path, text, Encoding.UTF8)`：新檔或空檔的開頭有 BOM，兩個版本輪流寫同一個檔案時格式才一致。
fn append_utf8(path: &Path, text: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().append(true).create(true).open(path)?;
    let mut bytes = Vec::with_capacity(BYTE_ORDER_MARK.len() + text.len());
    if file.metadata()?.len() == 0 {
        bytes.extend_from_slice(BYTE_ORDER_MARK);
    }
    bytes.extend_from_slice(text.as_bytes());
    file.write_all(&bytes)
}
