//! gh／PAT 取 token（AuthTests.cs 的前半；spec §13.1、§13.3）。

use std::sync::Arc;

use iigy_core::auth::{
    CredentialStore, EnvironmentReader, GhCliTokenProvider, PatTokenProvider, ProcessResult, TokenProvider,
    TokenResult, TokenSource,
};
use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::localization::AppLanguage;
use iigy_core::time::TimeSpan;
use iigy_core::{CoreError, tuning};
use iigy_test_support::FAKE_TOKEN;

use super::fakes::{FakeCredentialStore, FakeProcessRunner, no_token};

/// 換發後的第二把假 token：[`FAKE_TOKEN`] 後面多一碼。
const OTHER_FAKE_TOKEN: &str = "ghp_TESTTOKEN0000000000000000000000000000001";

const TOKEN_VARIABLES: [&str; 2] = ["GH_TOKEN", "GITHUB_TOKEN"];

fn no_environment() -> EnvironmentReader {
    Arc::new(|_| None)
}

fn environment_with(variable: &'static str, value: &'static str) -> EnvironmentReader {
    Arc::new(move |name| (name == variable).then(|| value.to_owned()))
}

fn chinese(provider: GhCliTokenProvider) -> GhCliTokenProvider {
    provider.with_language(Arc::new(|| AppLanguage::TraditionalChinese))
}

fn gh_provider(runner: &Arc<FakeProcessRunner>) -> GhCliTokenProvider {
    chinese(GhCliTokenProvider::new(runner.clone(), false, no_environment()))
}

fn pat_provider(store: &Arc<FakeCredentialStore>) -> PatTokenProvider {
    PatTokenProvider::new(store.clone()).with_language(Arc::new(|| AppLanguage::TraditionalChinese))
}

fn stored(secret: &str) -> Arc<FakeCredentialStore> {
    let store = FakeCredentialStore::default();
    store.write(tuning::CREDENTIAL_TARGET, secret).unwrap();
    Arc::new(store)
}

fn token(token: &str, source: TokenSource) -> TokenResult {
    TokenResult { token: Some(token.to_owned()), source, problem: None }
}

async fn get(provider: &dyn TokenProvider) -> TokenResult {
    provider.get_token(&Cancel::none()).await.unwrap()
}

// ── GhCliTokenProvider ───────────────────────────────────────────────

#[tokio::test]
async fn gh沒安裝() {
    let runner = FakeProcessRunner::returning([ProcessResult {
        started: false,
        exit_code: -1,
        standard_output: String::new(),
        timed_out: false,
    }]);

    assert_eq!(get(&gh_provider(&runner)).await, no_token("沒有安裝 gh"));
}

#[tokio::test]
async fn gh退出碼1算沒登入() {
    let runner = FakeProcessRunner::returning([ProcessResult { exit_code: 1, ..FakeProcessRunner::output("") }]);

    assert_eq!(get(&gh_provider(&runner)).await, no_token("gh 沒有登入"));
}

#[tokio::test]
async fn gh其他非0退出碼也算沒登入且不採用輸出() {
    // 退出碼非 0 時，就算 stdout 剛好有像 token 的文字也不採用。
    for exit_code in [2, 4, -1] {
        let output = FakeProcessRunner::output(format!("{FAKE_TOKEN}\n"));
        let runner = FakeProcessRunner::returning([ProcessResult { exit_code, ..output }]);

        assert_eq!(get(&gh_provider(&runner)).await, no_token("gh 沒有登入"), "{exit_code}");
    }
}

#[tokio::test]
async fn 正常取得並去掉結尾換行() {
    for line_ending in ["\n", "\r\n", ""] {
        let runner = FakeProcessRunner::returning([FakeProcessRunner::output(format!("{FAKE_TOKEN}{line_ending}"))]);

        assert_eq!(get(&gh_provider(&runner)).await, token(FAKE_TOKEN, TokenSource::GhStored), "{line_ending:?}");
    }
}

#[tokio::test]
async fn 用固定參數執行gh並套用gh_timeout() {
    let runner = FakeProcessRunner::returning([FakeProcessRunner::output(format!("{FAKE_TOKEN}\n"))]);

    get(&gh_provider(&runner)).await;

    let call = runner.single_call();
    assert_eq!(call.file_name, "gh");
    // spec §13.1：gh auth token --hostname github.com。
    assert_eq!(call.arguments, ["auth", "token", "--hostname", "github.com"]);
    // spec 附錄 B：GhTimeout 10 秒。
    assert_eq!(call.timeout, TimeSpan::from_secs(10));
    assert_eq!(call.timeout, tuning::GH_TIMEOUT);
    // 沒有開「忽略環境變數」時照 gh 的規則，不動子行程的環境（Q32）。
    assert!(call.removed_variables.is_empty());
}

#[tokio::test]
async fn 逾時算失敗() {
    // 逾時被結束的行程，就算 stdout 已經寫出 token、退出碼看起來是 0，也不採用。
    let output = FakeProcessRunner::output(format!("{FAKE_TOKEN}\n"));
    let runner = FakeProcessRunner::returning([ProcessResult { timed_out: true, ..output }]);

    assert_eq!(get(&gh_provider(&runner)).await, no_token("執行 gh 逾時"));
}

#[tokio::test]
async fn 退出碼0但沒有輸出算沒登入() {
    for output in ["", "\r\n", "   \n"] {
        let runner = FakeProcessRunner::returning([FakeProcessRunner::output(output)]);

        assert_eq!(get(&gh_provider(&runner)).await, no_token("gh 沒有登入"), "{output:?}");
    }
}

#[tokio::test]
async fn 輸出夾著換行空白或非ascii字元時不採用() {
    // 這種值不能放進 Authorization 標頭，直接當成沒有可用的 token。
    for output in [
        format!("{FAKE_TOKEN}\n{OTHER_FAKE_TOKEN}\n"),
        format!("warning: token expires soon\n{FAKE_TOKEN}\n"),
        format!("{FAKE_TOKEN} {FAKE_TOKEN}\n"),
        format!("{FAKE_TOKEN}\t{FAKE_TOKEN}\n"),
        format!("{FAKE_TOKEN}測試\n"),
    ] {
        let runner = FakeProcessRunner::returning([FakeProcessRunner::output(output)]);

        let result = get(&gh_provider(&runner)).await;

        assert_eq!(result, no_token("gh 沒有登入"));
        assert!(!format!("{result:?}").contains(FAKE_TOKEN));
    }
}

#[tokio::test]
async fn 偵測到gh_token標示來源() {
    for variable in TOKEN_VARIABLES {
        let runner = FakeProcessRunner::returning([FakeProcessRunner::output(format!("{FAKE_TOKEN}\n"))]);
        let provider = GhCliTokenProvider::new(runner.clone(), false, environment_with(variable, FAKE_TOKEN));

        assert_eq!(get(&provider).await, token(FAKE_TOKEN, TokenSource::GhEnvironment), "{variable}");
        assert!(runner.single_call().removed_variables.is_empty());
    }
}

#[tokio::test]
async fn 空字串的環境變數不算有值() {
    // gh 的規則：變數值是空字串時當成沒有設定，改用 gh 自己存的憑證。
    let runner = FakeProcessRunner::returning([FakeProcessRunner::output(format!("{FAKE_TOKEN}\n"))]);
    let provider = GhCliTokenProvider::new(runner, false, environment_with("GH_TOKEN", ""));

    assert_eq!(get(&provider).await.source, TokenSource::GhStored);
}

#[tokio::test]
async fn 忽略環境變數時要求移除兩個變數() {
    let runner = FakeProcessRunner::returning([FakeProcessRunner::output(format!("{OTHER_FAKE_TOKEN}\n"))]);
    let environment: EnvironmentReader =
        Arc::new(|name| TOKEN_VARIABLES.contains(&name).then(|| FAKE_TOKEN.to_owned()));
    let provider = GhCliTokenProvider::new(runner.clone(), true, environment);

    let result = get(&provider).await;

    assert_eq!(runner.single_call().removed_variables, TOKEN_VARIABLES);
    // 子行程看不到環境變數，拿到的是 gh 自己存的憑證，來源不能標成環境變數。
    assert_eq!(result, token(OTHER_FAKE_TOKEN, TokenSource::GhStored));
}

#[tokio::test]
async fn 取消時往外丟() {
    let runner = FakeProcessRunner::returning([FakeProcessRunner::output(format!("{FAKE_TOKEN}\n"))]);
    let source = CancellationToken::new();
    source.cancel();

    let result = gh_provider(&runner).get_token(&source.into()).await;

    assert!(matches!(result, Err(CoreError::Cancelled)));
}

// ── PatTokenProvider ─────────────────────────────────────────────────

#[tokio::test]
async fn pat讀不到算尚未設定() {
    let store = Arc::new(FakeCredentialStore::default());

    assert_eq!(get(&pat_provider(&store)).await, no_token("尚未設定 PAT"));

    // spec §13.3：目標名稱 IsItGreenYet:github.com。
    assert_eq!(store.read_targets(), ["IsItGreenYet:github.com"]);
    assert_eq!(store.read_targets(), [tuning::CREDENTIAL_TARGET]);
}

#[tokio::test]
async fn 可以換一個目標名稱() {
    let store = stored(FAKE_TOKEN);
    let provider = pat_provider(&store).with_target("IsItGreenYet-Preview:github.com");

    assert_eq!(get(&provider).await, no_token("尚未設定 PAT"));
    assert_eq!(store.read_targets(), ["IsItGreenYet-Preview:github.com"]);
}

#[tokio::test]
async fn 讀到pat標示來源() {
    assert_eq!(get(&pat_provider(&stored(FAKE_TOKEN))).await, token(FAKE_TOKEN, TokenSource::Pat));
}

#[tokio::test]
async fn 空白pat算尚未設定() {
    for secret in ["", "   ", "\r\n"] {
        assert_eq!(get(&pat_provider(&stored(secret))).await, no_token("尚未設定 PAT"), "{secret:?}");
    }
}

#[tokio::test]
async fn pat前後空白會去掉() {
    let store = stored(&format!("  {FAKE_TOKEN}\r\n"));

    assert_eq!(get(&pat_provider(&store)).await.token.as_deref(), Some(FAKE_TOKEN));
}

#[tokio::test]
async fn 認證管理員讀取失敗時顯示明確的錯誤() {
    // spec §13.3：ERROR_NO_SUCH_LOGON_SESSION（1312）要顯示明確的錯誤，不能當成「尚未設定 PAT」。
    let store =
        Arc::new(FakeCredentialStore::failing(|| CoreError::Os { code: 1312, message: "系統的說明".to_owned() }));

    assert_eq!(get(&pat_provider(&store)).await, no_token("讀取 Windows 認證管理員失敗：系統的說明（錯誤碼 1312）"));
}

#[tokio::test]
async fn 認證管理員的非系統例外訊息不帶進problem() {
    // 其他錯誤的訊息內容無法保證，只寫種類；panic 也一樣，不能讓引擎停住。
    let failing: [fn() -> CoreError; 2] =
        [|| CoreError::InvalidOperation(format!("壞掉了 {FAKE_TOKEN}")), || panic!("壞掉了 {FAKE_TOKEN}")];
    for (failure, name) in failing.into_iter().zip(["InvalidOperationException", "Panic"]) {
        let store = Arc::new(FakeCredentialStore::failing(failure));

        let expected = no_token(&format!("讀取 Windows 認證管理員失敗：{name}"));
        assert_eq!(get(&pat_provider(&store)).await, expected);
    }
}

#[tokio::test]
async fn 讀pat時已經取消就往外丟() {
    let source = CancellationToken::new();
    source.cancel();
    let store = stored(FAKE_TOKEN);

    assert!(matches!(pat_provider(&store).get_token(&source.into()).await, Err(CoreError::Cancelled)));
    assert!(store.read_targets().is_empty());

    // 讀取途中的取消也照樣往外傳，不變成給使用者看的錯誤文字。
    let store = Arc::new(FakeCredentialStore::failing(|| CoreError::Cancelled));
    assert!(matches!(pat_provider(&store).get_token(&Cancel::none()).await, Err(CoreError::Cancelled)));
}

// ── 文字表示不含 token（spec §13.4）──────────────────────────────────

#[test]
fn token_result的文字表示不含token() {
    let text = format!("{:?}", token(FAKE_TOKEN, TokenSource::GhStored));
    assert_eq!(text, r#"TokenResult { token: "***", source: GhStored, problem: None }"#);
    assert_eq!(
        format!("{:?}", no_token("gh 沒有登入")),
        r#"TokenResult { token: "", source: None, problem: Some("gh 沒有登入") }"#
    );
}

#[test]
fn process_result的文字表示不含輸出() {
    let text = format!("{:?}", FakeProcessRunner::output(format!("{FAKE_TOKEN}\n")));
    assert_eq!(text, r#"ProcessResult { started: true, exit_code: 0, standard_output: "***", timed_out: false }"#);
}
