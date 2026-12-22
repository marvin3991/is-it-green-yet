//! 認證（Auth/*.cs）。這裡是和外面的介面（AuthContracts.cs）；ProcessRunner.cs 的實作在 `iigy-win`。

mod auth_manager;
mod token_providers;
pub mod token_text;

use std::collections::BTreeSet;
use std::fmt;

use crate::cancel::Cancel;
use crate::time::TimeSpan;
use crate::{BoxFuture, Result};

pub use auth_manager::AuthManager;
pub use token_providers::{EnvironmentReader, GhCliTokenProvider, LanguageSource, PatTokenProvider};

/// 執行外部程式的結果。沒有啟動或沒有結束碼時 `exit_code` 是 -1。
#[derive(Clone, PartialEq, Eq)]
pub struct ProcessResult {
    pub started: bool,
    pub exit_code: i32,
    pub standard_output: String,
    pub timed_out: bool,
}

/// gh 的 stdout 就是 token，除錯輸出只標示有沒有內容（spec §13.4）。
impl fmt::Debug for ProcessResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProcessResult")
            .field("started", &self.started)
            .field("exit_code", &self.exit_code)
            .field("standard_output", &mask(Some(&self.standard_output)))
            .field("timed_out", &self.timed_out)
            .finish()
    }
}

/// 執行外部程式（gh）。Windows 的實作在 `iigy-win`，測試用假的。
pub trait ProcessRunner: Send + Sync {
    /// `remove_environment_variables`：子行程環境中要移除的變數（Q32 忽略 GH_TOKEN／GITHUB_TOKEN）。
    /// 取消時先結束子行程（含它的子行程）再回 `CoreError::Cancelled`。
    fn run<'a>(
        &'a self,
        file_name: &'a str,
        arguments: &'a [&'a str],
        remove_environment_variables: &'a BTreeSet<&'a str>,
        timeout: TimeSpan,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ProcessResult>>;
}

/// PAT 的存放處（Windows 認證管理員）。沒有這一筆時 `read` 回 `None`，其他失敗回錯誤。
pub trait CredentialStore: Send + Sync {
    fn read(&self, target: &str) -> Result<Option<String>>;
    fn write(&self, target: &str, secret: &str) -> Result<()>;
    fn delete(&self, target: &str) -> Result<()>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TokenSource {
    #[default]
    None,
    GhStored,
    GhEnvironment,
    Pat,
}

/// `problem`：取不到 token 時給使用者看的原因。
#[derive(Clone, PartialEq, Eq)]
pub struct TokenResult {
    pub token: Option<String>,
    pub source: TokenSource,
    pub problem: Option<String>,
}

/// 不印出 token（spec §13.4）。
impl fmt::Debug for TokenResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenResult")
            .field("token", &mask(self.token.as_deref()))
            .field("source", &self.source)
            .field("problem", &self.problem)
            .finish()
    }
}

pub trait TokenProvider: Send + Sync {
    fn get_token<'a>(&'a self, cancel: &'a Cancel) -> BoxFuture<'a, Result<TokenResult>>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthStatus {
    #[default]
    Unknown,
    Ok,
    Unauthorized,
}

/// 可能含 token 的值在文字表示裡的寫法：有內容寫成 `***`，沒有就是空的。
pub(crate) fn mask(value: Option<&str>) -> &'static str {
    if value.is_none_or(str::is_empty) { "" } else { "***" }
}
