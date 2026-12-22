//! 取得 token 的兩種來源：gh 與 PAT（TokenProviders.cs）。

use std::collections::BTreeSet;
use std::sync::Arc;

use super::{CredentialStore, ProcessRunner, TokenProvider, TokenResult, TokenSource, token_text};
use crate::cancel::Cancel;
use crate::error::attempt;
use crate::localization::{self, AppLanguage, TextTable};
use crate::{BoxFuture, CoreError, Result, tuning};

/// 讀環境變數；測試換成假的。
pub type EnvironmentReader = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// 取不到 token 的原因要用的語言；每次取 token 時才讀，設定頁換語言後不必重建。
pub type LanguageSource = Arc<dyn Fn() -> AppLanguage + Send + Sync>;

const GH_FILE_NAME: &str = "gh";

/// gh 找到 token 時的退出碼；找不到 token 時是 1（spec §13.1）。
const SUCCESS_EXIT_CODE: i32 = 0;

/// gh 對 github.com 依序看這兩個變數；有值就優先回傳（spec §13.1、Q32）。
const TOKEN_VARIABLES: [&str; 2] = ["GH_TOKEN", "GITHUB_TOKEN"];

const ARGUMENTS: [&str; 4] = ["auth", "token", "--hostname", tuning::WEB_HOST];

/// 執行 `gh auth token --hostname github.com`（spec §13.1）。
/// 環境變數 GH_TOKEN／GITHUB_TOKEN 會蓋過 gh 自己存的憑證；`ignore_environment` 為 `true` 時從子行程移除。
///
/// 判斷順序：沒啟動（找不到 gh）→ 逾時 → 退出碼非 0 → stdout 不是可用的 token。
/// stderr 由 [`ProcessRunner`] 丟棄，這裡完全看不到（新版 gh 可能在 stderr 印到期警告）。
/// 只用 gh 2.102.0 就有的旗標。
/// 取不到 token 的原因（[`TokenResult::problem`]）預設用共用的目前語言（[`localization::current`]）。
/// spec 沒有給逾時的文字，沿用「gh 沒有登入」會誤導，另外寫明「執行 gh 逾時」。
pub struct GhCliTokenProvider {
    runner: Arc<dyn ProcessRunner>,
    ignore_environment: bool,
    environment: EnvironmentReader,
    language: LanguageSource,
}

impl GhCliTokenProvider {
    pub fn new(runner: Arc<dyn ProcessRunner>, ignore_environment: bool, environment: EnvironmentReader) -> Self {
        Self { runner, ignore_environment, environment, language: Arc::new(localization::current) }
    }

    pub fn with_language(self, language: LanguageSource) -> Self {
        Self { language, ..self }
    }

    async fn read_token(&self, cancel: &Cancel) -> Result<TokenResult> {
        let remove = if self.ignore_environment { BTreeSet::from(TOKEN_VARIABLES) } else { BTreeSet::new() };
        let result = self.runner.run(GH_FILE_NAME, &ARGUMENTS, &remove, tuning::GH_TIMEOUT, cancel).await?;
        let text = localization::of((self.language)());

        if !result.started {
            return Ok(failed(text.auth_gh_not_installed));
        }

        // 逾時被結束的行程，stdout 就算已經有內容也不完整，不採用。
        if result.timed_out {
            return Ok(failed(text.auth_gh_timed_out));
        }

        if result.exit_code != SUCCESS_EXIT_CODE {
            return Ok(failed(text.auth_gh_not_logged_in));
        }

        // 退出碼 0 卻沒有可用的 token（空的、多行、夾著空白）：一樣當成沒有登入，不猜哪一行才是 token。
        let Some(token) = token_text::normalize(Some(&result.standard_output)) else {
            return Ok(failed(text.auth_gh_not_logged_in));
        };

        let source = if self.token_is_from_environment() { TokenSource::GhEnvironment } else { TokenSource::GhStored };
        Ok(TokenResult { token: Some(token.to_owned()), source, problem: None })
    }

    /// 子行程看得到 GH_TOKEN 或 GITHUB_TOKEN（gh 的規則：空字串不算有值）。忽略環境變數時一律不是。
    fn token_is_from_environment(&self) -> bool {
        !self.ignore_environment
            && TOKEN_VARIABLES.iter().any(|name| (self.environment)(name).is_some_and(|value| !value.is_empty()))
    }
}

impl TokenProvider for GhCliTokenProvider {
    fn get_token<'a>(&'a self, cancel: &'a Cancel) -> BoxFuture<'a, Result<TokenResult>> {
        Box::pin(self.read_token(cancel))
    }
}

/// 從 Windows 認證管理員讀 PAT（目標名稱預設是 `tuning::CREDENTIAL_TARGET`）。
///
/// [`CredentialStore::read`] 讀不到（ERROR_NOT_FOUND）回 `None`，視為「尚未設定 PAT」；
/// 其他讀取失敗（例如 ERROR_NO_SUCH_LOGON_SESSION）回錯誤，這裡轉成明確的錯誤文字（spec §13.3、§15）。
/// spec §15「Credential Manager 讀寫失敗：顯示錯誤」沒有給文字，用 §13.3 的「認證管理員」稱呼。
/// 原因的語言同 [`GhCliTokenProvider`]。
pub struct PatTokenProvider {
    store: Arc<dyn CredentialStore>,
    target: String,
    language: LanguageSource,
}

impl PatTokenProvider {
    pub fn new(store: Arc<dyn CredentialStore>) -> Self {
        Self { store, target: tuning::CREDENTIAL_TARGET.to_owned(), language: Arc::new(localization::current) }
    }

    pub fn with_language(self, language: LanguageSource) -> Self {
        Self { language, ..self }
    }

    /// 換一個目標名稱（並排試用的版本用自己的，不碰正式的那一筆）。
    pub fn with_target(self, target: impl Into<String>) -> Self {
        Self { target: target.into(), ..self }
    }

    fn read_token(&self, cancel: &Cancel) -> Result<TokenResult> {
        cancel.check()?;
        let text = localization::of((self.language)());

        let stored = match attempt(|| self.store.read(&self.target)) {
            Ok(stored) => stored,
            Err(error) if error.is_cancelled() => return Err(error),
            Err(error) => {
                return Ok(failed(&localization::format(text.auth_credential_read_failed, &[&describe(&error, text)])));
            }
        };

        Ok(match token_text::normalize(stored.as_deref()) {
            None => failed(text.auth_pat_not_configured),
            Some(token) => TokenResult { token: Some(token.to_owned()), source: TokenSource::Pat, problem: None },
        })
    }
}

impl TokenProvider for PatTokenProvider {
    fn get_token<'a>(&'a self, cancel: &'a Cancel) -> BoxFuture<'a, Result<TokenResult>> {
        Box::pin(async move { self.read_token(cancel) })
    }
}

/// 系統錯誤用 Windows 的錯誤說明加錯誤碼；其他錯誤的訊息內容無法保證（可能夾帶讀到的內容），只寫種類名稱。
fn describe(error: &CoreError, text: &TextTable) -> String {
    match error {
        CoreError::Os { code, message } => localization::format(text.common_error_code, &[message, &code.to_string()]),
        _ => error.type_name().to_owned(),
    }
}

fn failed(problem: &str) -> TokenResult {
    TokenResult { token: None, source: TokenSource::None, problem: Some(problem.to_owned()) }
}
