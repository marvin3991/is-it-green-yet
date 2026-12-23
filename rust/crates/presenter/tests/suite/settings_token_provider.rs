//! AppHost.cs 的 SettingsTokenProvider（C# 版沒有單獨的測試）；spec §13.1、§13.3。

use std::collections::BTreeSet;
use std::sync::Arc;

use iigy_core::auth::{CredentialStore, ProcessResult, ProcessRunner, TokenProvider, TokenSource};
use iigy_core::cancel::Cancel;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::models::{AppSettings, AuthMode};
use iigy_core::time::TimeSpan;
use iigy_core::{BoxFuture, Result};
use iigy_presenter::settings_token_provider::{SettingsTokenProvider, TokenSettings};
use iigy_test_support::FAKE_TOKEN;
use parking_lot::Mutex;

const TARGET: &str = "iigy-tests:github.com";

/// 每次都印出同一段輸出；記下要移除的環境變數。
struct Gh {
    output: String,
    removed: Mutex<Vec<Vec<String>>>,
    before_exit: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl ProcessRunner for Gh {
    fn run<'a>(
        &'a self,
        _: &'a str,
        _: &'a [&'a str],
        remove: &'a BTreeSet<&'a str>,
        _: TimeSpan,
        _: &'a Cancel,
    ) -> BoxFuture<'a, Result<ProcessResult>> {
        self.removed.lock().push(remove.iter().map(|name| (*name).to_owned()).collect());
        if let Some(work) = &*self.before_exit.lock() {
            work();
        }
        let exit_code = if self.output.is_empty() { 1 } else { 0 };
        let result = ProcessResult { started: true, exit_code, standard_output: self.output.clone(), timed_out: false };
        Box::pin(std::future::ready(Ok(result)))
    }
}

struct Store(Option<String>);

impl CredentialStore for Store {
    fn read(&self, target: &str) -> Result<Option<String>> {
        assert_eq!(target, TARGET);
        Ok(self.0.clone())
    }

    fn write(&self, _: &str, _: &str) -> Result<()> {
        unreachable!("only reads")
    }

    fn delete(&self, _: &str) -> Result<()> {
        unreachable!("only reads")
    }
}

struct Harness {
    settings: Arc<Mutex<TokenSettings>>,
    gh: Arc<Gh>,
    provider: SettingsTokenProvider,
}

fn harness(gh_output: &str, pat: Option<&str>) -> Harness {
    let settings = Arc::new(Mutex::new(TokenSettings::from(&AppSettings::default())));
    let gh = Arc::new(Gh { output: gh_output.to_owned(), removed: Mutex::default(), before_exit: Mutex::default() });
    let store = Arc::new(Store(pat.map(str::to_owned)));
    let provider = SettingsTokenProvider::new(settings.clone(), gh.clone(), store, TARGET)
        .with_environment(Arc::new(|name| (name == "GH_TOKEN").then(|| "from-environment".to_owned())));
    Harness { settings, gh, provider }
}

#[tokio::test]
async fn 每次都照目前的認證方式() {
    let pat = FAKE_TOKEN.replace('0', "2");
    let h = harness(FAKE_TOKEN, Some(&pat));

    let from_gh = h.provider.get_token(&Cancel::none()).await.unwrap();
    assert_eq!(from_gh.token.as_deref(), Some(FAKE_TOKEN));

    h.settings.lock().auth_mode = AuthMode::Pat;
    let from_store = h.provider.get_token(&Cancel::none()).await.unwrap();
    assert_eq!((from_store.token.as_deref(), from_store.source), (Some(pat.as_str()), TokenSource::Pat));
    assert_eq!(h.gh.removed.lock().len(), 1, "PAT 不執行 gh");
}

#[tokio::test]
async fn 忽略環境變數的設定立刻生效() {
    let h = harness(FAKE_TOKEN, None);

    let before = h.provider.get_token(&Cancel::none()).await.unwrap();
    h.settings.lock().ignore_gh_token_env = true;
    let after = h.provider.get_token(&Cancel::none()).await.unwrap();

    assert_eq!((before.source, after.source), (TokenSource::GhEnvironment, TokenSource::GhStored));
    assert_eq!(*h.gh.removed.lock(), [vec![], vec!["GH_TOKEN".to_owned(), "GITHUB_TOKEN".to_owned()]]);
}

#[tokio::test]
async fn 取不到的原因用設定的語言_不是目前語言() {
    let h = harness("", None);
    let english = localization::of(AppLanguage::English);
    h.settings.lock().language = AppLanguage::English;

    let gh = h.provider.get_token(&Cancel::none()).await.unwrap();
    h.settings.lock().auth_mode = AuthMode::Pat;
    let pat = h.provider.get_token(&Cancel::none()).await.unwrap();

    assert_eq!(gh.problem.as_deref(), Some(english.auth_gh_not_logged_in));
    assert_eq!(pat.problem.as_deref(), Some(english.auth_pat_not_configured));
    assert_eq!(localization::current(), AppLanguage::TraditionalChinese);
}

#[tokio::test]
async fn 執行gh的期間換了語言_用換過的() {
    let h = harness("", None);
    let settings = h.settings.clone();
    *h.gh.before_exit.lock() = Some(Box::new(move || settings.lock().language = AppLanguage::English));

    let result = h.provider.get_token(&Cancel::none()).await.unwrap();

    assert_eq!(result.problem.as_deref(), Some(localization::of(AppLanguage::English).auth_gh_not_logged_in));
}
