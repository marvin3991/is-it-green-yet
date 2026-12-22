//! 取不到 token 的原因（spec §13.1、§13.3）依傳入的語言；沒傳時用共用的目前語言（TokenProviderLanguageTests.cs）。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iigy_core::CoreError;
use iigy_core::auth::{GhCliTokenProvider, LanguageSource, PatTokenProvider, ProcessResult, TokenProvider};
use iigy_core::cancel::Cancel;
use iigy_core::localization::{self, AppLanguage};

use super::fakes::{FakeCredentialStore, FakeProcessRunner};

fn english() -> LanguageSource {
    Arc::new(|| AppLanguage::English)
}

fn gh(result: ProcessResult) -> GhCliTokenProvider {
    GhCliTokenProvider::new(FakeProcessRunner::returning([result]), false, Arc::new(|_| None))
}

fn result(started: bool, exit_code: i32, timed_out: bool) -> ProcessResult {
    ProcessResult { started, exit_code, standard_output: String::new(), timed_out }
}

async fn problem(provider: &dyn TokenProvider) -> String {
    provider.get_token(&Cancel::none()).await.unwrap().problem.expect("a problem")
}

#[tokio::test]
async fn gh的原因是英文() {
    for (result, expected) in [
        (result(false, -1, false), "gh isn't installed"),
        (result(true, 1, false), "gh isn't signed in"),
        (result(true, -1, true), "gh timed out"),
    ] {
        assert_eq!(problem(&gh(result).with_language(english())).await, expected);
    }
}

#[tokio::test]
async fn 沒傳語言時用共用的目前語言() {
    // 目前語言是整個程式共用的，不在這裡改它。
    let expected = localization::of(localization::current()).auth_gh_not_installed;
    assert_eq!(problem(&gh(result(false, -1, false))).await, expected);
}

#[tokio::test]
async fn 每次取token時才讀語言() {
    // App 的設定頁換語言後，下一次取 token 就用新的語言（不必重建 provider）。
    let use_english = Arc::new(AtomicBool::new(false));
    let switched = use_english.clone();
    let provider = PatTokenProvider::new(Arc::new(FakeCredentialStore::default())).with_language(Arc::new(move || {
        if switched.load(Ordering::SeqCst) { AppLanguage::English } else { AppLanguage::TraditionalChinese }
    }));

    assert_eq!(problem(&provider).await, "尚未設定 PAT");
    use_english.store(true, Ordering::SeqCst);
    assert_eq!(problem(&provider).await, "No PAT saved");
}

#[tokio::test]
async fn 認證管理員讀取失敗的英文說明帶錯誤碼() {
    let store = FakeCredentialStore::failing(|| CoreError::Os { code: 1312, message: "From Windows.".to_owned() });
    let provider = PatTokenProvider::new(Arc::new(store)).with_language(english());

    let expected = "Couldn't read Windows Credential Manager: From Windows. (error code 1312)";
    assert_eq!(problem(&provider).await, expected);
}

#[tokio::test]
async fn 非系統例外只寫型別名稱() {
    let store = FakeCredentialStore::failing(|| CoreError::InvalidOperation("not shown".to_owned()));
    let provider = PatTokenProvider::new(Arc::new(store)).with_language(english());

    let expected = "Couldn't read Windows Credential Manager: InvalidOperationException";
    assert_eq!(problem(&provider).await, expected);
}
