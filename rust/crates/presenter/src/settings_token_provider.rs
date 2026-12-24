//! 依目前的設定選 gh 或 PAT（AppHost.cs 的 SettingsTokenProvider）。

use std::sync::Arc;

use iigy_core::auth::{
    CredentialStore, EnvironmentReader, GhCliTokenProvider, LanguageSource, PatTokenProvider, ProcessRunner,
    TokenProvider, TokenResult,
};
use iigy_core::cancel::Cancel;
use iigy_core::localization::AppLanguage;
use iigy_core::models::{AppSettings, AuthMode};
use iigy_core::{BoxFuture, Result};
use parking_lot::Mutex;

/// 取 token 時要看的設定。C# 版和 App 共用同一個設定物件；這裡只共用這幾個值，由 `AppHost::change_settings` 更新。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenSettings {
    pub auth_mode: AuthMode,
    /// 「忽略環境變數」（Q32）。
    pub ignore_gh_token_env: bool,
    /// 取不到 token 的原因用這個語言。
    pub language: AppLanguage,
}

impl From<&AppSettings> for TokenSettings {
    fn from(settings: &AppSettings) -> Self {
        Self {
            auth_mode: settings.auth_mode,
            ignore_gh_token_env: settings.ignore_gh_token_env,
            language: settings.language,
        }
    }
}

/// 每次取 token 時依「目前」設定的認證方式，選 [`GhCliTokenProvider`] 或 [`PatTokenProvider`]（spec §13.1、§13.3）。
/// 設定頁改了認證方式或「忽略環境變數」之後，引擎下一次取 token 就照新的設定，不必重新啟動。
/// 取不到 token 的原因用設定裡的語言（引擎跑在自己的執行緒，明確傳入，不讀 UI 執行緒的目前語言）。
pub struct SettingsTokenProvider {
    settings: Arc<Mutex<TokenSettings>>,
    runner: Arc<dyn ProcessRunner>,
    environment: EnvironmentReader,
    language: LanguageSource,
    pat: PatTokenProvider,
}

impl SettingsTokenProvider {
    /// `credential_target`：PAT 在認證管理員的目標名稱，正式的是 `tuning::CREDENTIAL_TARGET`。
    pub fn new(
        settings: Arc<Mutex<TokenSettings>>,
        runner: Arc<dyn ProcessRunner>,
        credentials: Arc<dyn CredentialStore>,
        credential_target: &str,
    ) -> Self {
        let language: LanguageSource = {
            let settings = settings.clone();
            Arc::new(move || settings.lock().language)
        };
        Self {
            settings,
            runner,
            environment: Arc::new(read_environment),
            pat: PatTokenProvider::new(credentials).with_target(credential_target).with_language(language.clone()),
            language,
        }
    }

    /// 測試時換成假的環境變數。
    pub fn with_environment(self, environment: EnvironmentReader) -> Self {
        Self { environment, ..self }
    }

    async fn read_token(&self, cancel: &Cancel) -> Result<TokenResult> {
        let settings = *self.settings.lock();
        if settings.auth_mode == AuthMode::Pat {
            return self.pat.get_token(cancel).await;
        }

        GhCliTokenProvider::new(self.runner.clone(), settings.ignore_gh_token_env, self.environment.clone())
            .with_language(self.language.clone())
            .get_token(cancel)
            .await
    }
}

impl TokenProvider for SettingsTokenProvider {
    fn get_token<'a>(&'a self, cancel: &'a Cancel) -> BoxFuture<'a, Result<TokenResult>> {
        Box::pin(self.read_token(cancel))
    }
}

/// 內容不是合法文字時也算有值（只用來判斷 token 是不是來自環境變數）。
fn read_environment(name: &str) -> Option<String> {
    std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}
