//! IsItGreenYet 的核心：輪詢引擎、cache.db、GitHub API、通知與文字。
//!
//! 對應 C# 版的 `IsItGreenYet.Core`，檔案與名稱一對一，行為以 C# 版為準（`rust/ARCHITECTURE.md`）。
//! 這個 crate 不直接呼叫 Windows：HTTP、時鐘、認證存放處與執行 gh 都由外面傳入，Windows 的實作在 `iigy-win`。

pub mod app_paths;
pub mod auth;
pub mod cancel;
pub mod data;
pub mod discovery;
pub mod display;
pub mod embedded_notices;
pub mod engine;
pub mod error;
pub mod filtering;
pub mod github;
pub mod hooks;
pub mod http;
pub mod json;
pub mod localization;
pub mod logging;
pub mod models;
pub mod notifications;
pub mod polling;
pub mod settings;
pub mod status;
pub mod time;
pub mod tracking;
pub mod tuning;
pub mod updates;
pub mod uri;

pub use error::{CoreError, Result};

/// 會被放進 trait 物件的非同步結果。
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 這個平台的換行（`Environment.NewLine`）。寫進檔案與主控台的多行文字都用它，和 C# 版相同。
pub const NEW_LINE: &str = if cfg!(windows) { "\r\n" } else { "\n" };

/// C# 的 `string.IsNullOrWhiteSpace`（字串本身不是 null）。
pub(crate) fn is_blank(text: &str) -> bool {
    text.trim().is_empty()
}
