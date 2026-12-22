//! 401 流程（AuthTests.cs 的後半；spec §13.2）。

use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::auth::{AuthManager, AuthStatus, TokenResult, TokenSource};
use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::logging::SecretRedactor;
use iigy_test_support::{FAKE_TOKEN, settle};
use tokio::sync::oneshot;

use super::fakes::{FakeTokenProvider, no_token};

/// 換發後的第二把假 token：[`FAKE_TOKEN`] 後面多一碼。
const OTHER_FAKE_TOKEN: &str = "ghp_TESTTOKEN0000000000000000000000000000001";

/// 第三把假 token：[`FAKE_TOKEN`] 後面多一碼。
const THIRD_FAKE_TOKEN: &str = "ghp_TESTTOKEN0000000000000000000000000000002";

/// 不符合任何 token 樣式的假 token，確認 redactor 是靠精確比對遮掉，不是靠樣式。
const PLAIN_TOKEN_A: &str = "tok_TESTTOKEN00000000000000000000000000000A";
const PLAIN_TOKEN_B: &str = "tok_TESTTOKEN00000000000000000000000000000B";
const PLAIN_TOKEN_C: &str = "tok_TESTTOKEN00000000000000000000000000000C";

fn new_auth(provider: FakeTokenProvider) -> (AuthManager, Arc<FakeTokenProvider>) {
    let provider = Arc::new(provider);
    (AuthManager::new(provider.clone(), Arc::new(SecretRedactor::new())), provider)
}

/// 初始化並用 E1 驗證過（狀態是 Ok）的 [`AuthManager`]；佔用 provider 的第一個結果。
async fn verified_auth(provider: FakeTokenProvider) -> (AuthManager, Arc<FakeTokenProvider>) {
    let (auth, provider) = new_auth(provider);
    auth.initialize(&none()).await.unwrap();
    auth.mark_current_verified();
    assert_eq!(auth.status(), AuthStatus::Ok);
    (auth, provider)
}

fn none() -> Cancel {
    Cancel::none()
}

fn cancelled() -> Cancel {
    let source = CancellationToken::new();
    source.cancel();
    source.into()
}

fn broken() -> CoreError {
    CoreError::InvalidOperation("壞掉了".to_owned())
}

fn new_token() -> TokenResult {
    TokenResult { token: Some(OTHER_FAKE_TOKEN.to_owned()), source: TokenSource::GhStored, problem: None }
}

#[track_caller]
fn assert_token(auth: &AuthManager, expected: Option<&str>) {
    assert_eq!(auth.token().as_deref(), expected);
}

// ── 初始化與驗證 ──────────────────────────────────────────────────────

#[tokio::test]
async fn 初始化取不到token就是未登入() {
    let (auth, _) = new_auth(FakeTokenProvider::new().returns_result(no_token("沒有安裝 gh")));

    auth.initialize(&none()).await.unwrap();

    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    assert_token(&auth, None);
    assert_eq!(auth.source(), TokenSource::None);
    assert_eq!(auth.problem().as_deref(), Some("沒有安裝 gh"));
}

#[tokio::test]
async fn 初始化取得token後等e1驗證才算ok() {
    let (auth, _) = new_auth(FakeTokenProvider::new().returns_from(FAKE_TOKEN, TokenSource::GhEnvironment));

    assert_eq!(auth.status(), AuthStatus::Unknown);
    auth.initialize(&none()).await.unwrap();

    assert_eq!(auth.status(), AuthStatus::Unknown);
    assert_token(&auth, Some(FAKE_TOKEN));
    assert_eq!(auth.source(), TokenSource::GhEnvironment);
    assert_eq!(auth.problem(), None);

    auth.mark_current_verified();

    assert_eq!(auth.status(), AuthStatus::Ok);
}

#[tokio::test]
async fn 沒有token時mark_verified不會變成ok() {
    let (auth, _) = new_auth(FakeTokenProvider::new().returns(None));
    auth.initialize(&none()).await.unwrap();

    auth.mark_current_verified();
    assert!(!auth.mark_verified(None));

    assert_eq!(auth.status(), AuthStatus::Unauthorized);
}

#[tokio::test]
async fn 用已經換掉的token驗證成功時不算驗證了目前的token() {
    // E1 還在路上時另一條工作換了 token：那次成功只證明舊 token 有效，新 token 仍要自己用 E1 驗證。
    let (auth, _) = new_auth(FakeTokenProvider::new().returns(FAKE_TOKEN).returns(OTHER_FAKE_TOKEN));
    auth.initialize(&none()).await.unwrap();
    assert!(auth.recheck(&none()).await.unwrap());

    assert!(!auth.mark_verified(Some(FAKE_TOKEN)));
    assert_eq!(auth.status(), AuthStatus::Unknown);

    assert!(auth.mark_verified(Some(OTHER_FAKE_TOKEN)));
    assert_eq!(auth.status(), AuthStatus::Ok);
}

#[tokio::test]
async fn 初始化丟例外時當成沒有token() {
    let (auth, _) = new_auth(FakeTokenProvider::new().fails(broken()));

    assert!(matches!(auth.initialize(&none()).await, Err(CoreError::InvalidOperation(_))));

    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    assert_token(&auth, None);
}

// ── 收到 401 ─────────────────────────────────────────────────────────

#[tokio::test]
async fn _401後token不同回true() {
    let (auth, provider) = verified_auth(FakeTokenProvider::new().returns(FAKE_TOKEN).returns(OTHER_FAKE_TOKEN)).await;

    let resend = auth.on_current_unauthorized(&none()).await.unwrap();

    assert!(resend);
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));
    assert_eq!(auth.status(), AuthStatus::Ok);
    assert_eq!(provider.calls(), 2);
}

#[tokio::test]
async fn _401後token相同回false且狀態未登入() {
    let provider = FakeTokenProvider::new()
        .returns_from(FAKE_TOKEN, TokenSource::GhEnvironment)
        .returns_from(FAKE_TOKEN, TokenSource::GhEnvironment);
    let (auth, _) = verified_auth(provider).await;

    let resend = auth.on_current_unauthorized(&none()).await.unwrap();

    assert!(!resend);
    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    assert_token(&auth, Some(FAKE_TOKEN));
    // 401 時的橫幅要依來源改文字（spec §10.2），來源要保留。
    assert_eq!(auth.source(), TokenSource::GhEnvironment);
}

#[tokio::test]
async fn 重送仍401就進入未登入() {
    // spec §13.2：用新值重送一次仍 401，就不再重試。
    let provider = FakeTokenProvider::new().returns(FAKE_TOKEN).returns(OTHER_FAKE_TOKEN).returns(OTHER_FAKE_TOKEN);
    let (auth, _) = verified_auth(provider).await;

    assert!(auth.on_current_unauthorized(&none()).await.unwrap());
    assert!(!auth.on_current_unauthorized(&none()).await.unwrap());

    assert_eq!(auth.status(), AuthStatus::Unauthorized);
}

#[tokio::test]
async fn 重送仍401時refuse直接進入未登入不再重取token() {
    // spec §13.2 第 2 點：用新值重送仍 401 就進入未登入；就算 gh 這時又能給出第三把，也不能接著送一把還沒驗證過的憑證。
    let provider = FakeTokenProvider::new().returns(FAKE_TOKEN).returns(OTHER_FAKE_TOKEN).returns(THIRD_FAKE_TOKEN);
    let (auth, provider) = verified_auth(provider).await;
    assert!(auth.on_unauthorized(Some(FAKE_TOKEN), &none()).await.unwrap());

    auth.refuse(Some(OTHER_FAKE_TOKEN), &none()).await.unwrap();

    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));
    assert_eq!(provider.calls(), 2);

    // 之後重新檢查換到不同的值，才交給呼叫端用 E1 驗證（第 3 點）。
    assert!(auth.recheck(&none()).await.unwrap());
    assert_token(&auth, Some(THIRD_FAKE_TOKEN));
}

#[tokio::test]
async fn refuse收到已經被換掉的token時不改狀態() {
    // 另一條工作已經換上新 token：舊值的重送失敗不能否定還沒試過的新值。
    let (auth, _) = verified_auth(FakeTokenProvider::new().returns(FAKE_TOKEN).returns(OTHER_FAKE_TOKEN)).await;
    assert!(auth.on_unauthorized(Some(FAKE_TOKEN), &none()).await.unwrap());

    auth.refuse(Some(FAKE_TOKEN), &none()).await.unwrap();

    assert_eq!(auth.status(), AuthStatus::Ok);
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));
}

#[tokio::test]
async fn _401後重取拿回更早被拒絕的token不算改變() {
    // 第一把被拒、換到第二把又被拒，gh 這時又給回第一把：不能再送一次已知無效的憑證。
    let provider = FakeTokenProvider::new().returns(FAKE_TOKEN).returns(OTHER_FAKE_TOKEN).returns(FAKE_TOKEN);
    let (auth, _) = verified_auth(provider).await;

    assert!(auth.on_current_unauthorized(&none()).await.unwrap());
    assert!(!auth.on_current_unauthorized(&none()).await.unwrap());

    assert_eq!(auth.status(), AuthStatus::Unauthorized);
}

#[tokio::test]
async fn _401後取不到token也進入未登入() {
    let (auth, _) = verified_auth(FakeTokenProvider::new().returns(FAKE_TOKEN).returns(None)).await;

    let resend = auth.on_current_unauthorized(&none()).await.unwrap();

    assert!(!resend);
    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    assert_token(&auth, None);
    assert_eq!(auth.source(), TokenSource::None);
    assert_eq!(auth.problem().as_deref(), Some("gh 沒有登入"));
}

#[tokio::test]
async fn _401後重取丟例外也進入未登入() {
    let (auth, _) = verified_auth(FakeTokenProvider::new().returns(FAKE_TOKEN).fails(broken())).await;

    let result = auth.on_current_unauthorized(&none()).await;

    assert!(matches!(result, Err(CoreError::InvalidOperation(_))));
    assert_eq!(auth.status(), AuthStatus::Unauthorized);
}

/// C# 的 `catch` 也攔得到程式錯誤；Rust 的 panic 要一樣處理，不能帶著收到 401 的 token 離開。
#[tokio::test]
async fn 取token時panic和丟例外一樣() {
    let (auth, _) = verified_auth(FakeTokenProvider::new().returns(FAKE_TOKEN).panics("壞掉了")).await;
    assert!(matches!(auth.on_current_unauthorized(&none()).await, Err(CoreError::Panic(_))));
    assert_eq!(auth.status(), AuthStatus::Unauthorized);

    let (auth, _) = new_auth(FakeTokenProvider::new().panics("壞掉了").returns(FAKE_TOKEN));
    assert!(matches!(auth.initialize(&none()).await, Err(CoreError::Panic(_))));
    assert_eq!(auth.status(), AuthStatus::Unauthorized);

    // 之後照樣可以重取，沒有卡在排隊。
    assert!(auth.recheck(&none()).await.unwrap());
}

#[tokio::test]
async fn _401後重取被取消也進入未登入() {
    let (auth, provider) = verified_auth(FakeTokenProvider::new().returns(FAKE_TOKEN).returns(OTHER_FAKE_TOKEN)).await;

    let result = auth.on_current_unauthorized(&cancelled()).await;

    assert!(matches!(result, Err(CoreError::Cancelled)));
    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    // 已經取消就不進入重取（.NET 的 SemaphoreSlim.WaitAsync 也是）。
    assert_eq!(provider.calls(), 1);
}

#[tokio::test]
async fn refuse被取消時沒人在重取才進入未登入() {
    let (auth, _) = verified_auth(FakeTokenProvider::new().returns(FAKE_TOKEN)).await;

    assert!(matches!(auth.refuse(Some(FAKE_TOKEN), &cancelled()).await, Err(CoreError::Cancelled)));

    assert_eq!(auth.status(), AuthStatus::Unauthorized);
}

// ── 兩條工作（spec §3.1）─────────────────────────────────────────────

#[tokio::test]
async fn 兩條工作同時收到401只重取一次() {
    // 輪詢與複製 log 兩條工作幾乎同時對舊 token 收到 401：
    // 只執行一次 gh，兩邊都用新值重送一次，不能讓第二個把狀態誤判成未登入。
    let (refetched, refetch) = oneshot::channel();
    let (auth, provider) = verified_auth(FakeTokenProvider::new().returns(FAKE_TOKEN).waits(refetch)).await;
    let auth = Arc::new(auth);
    let start = || {
        let auth = auth.clone();
        tokio::spawn(async move { auth.on_unauthorized(Some(FAKE_TOKEN), &Cancel::none()).await })
    };

    let polling = start();
    let user_action = start();
    settle().await;
    refetched.send(new_token()).unwrap();

    assert!(polling.await.unwrap().unwrap());
    assert!(user_action.await.unwrap().unwrap());
    assert_eq!(provider.calls(), 2);
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));
    assert_eq!(auth.status(), AuthStatus::Ok);
}

#[tokio::test]
async fn 另一條工作換到新token後才到的401直接用新token重送() {
    // 兩條工作都用第一把送出；輪詢先收到 401 並換到第二把，使用者操作那條的 401 這時才到。
    // 對那個請求來說新值和送出時不同，要用新值重送一次（spec §13.2 第 1 點），不能把第二把記成被拒。
    let provider = FakeTokenProvider::new().returns(FAKE_TOKEN).returns(OTHER_FAKE_TOKEN).returns(OTHER_FAKE_TOKEN);
    let (auth, provider) = verified_auth(provider).await;
    assert!(auth.on_unauthorized(Some(FAKE_TOKEN), &none()).await.unwrap());

    let resend = auth.on_unauthorized(Some(FAKE_TOKEN), &none()).await.unwrap();

    assert!(resend);
    // 已經有新值，不再執行 gh。
    assert_eq!(provider.calls(), 2);
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));
    assert_eq!(auth.status(), AuthStatus::Ok);

    // 之後用第二把重送仍 401，才進入未登入。
    assert!(!auth.on_unauthorized(Some(OTHER_FAKE_TOKEN), &none()).await.unwrap());
    assert_eq!(auth.status(), AuthStatus::Unauthorized);
}

#[tokio::test]
async fn 已經未登入後才到的舊token401不重取也不改狀態() {
    // 第一把被拒、換到第二把重送也被拒，已經是未登入；這時另一條工作用第一把送出的 401 才到。
    // 恢復交給 recheck（spec §13.2 第 3 點）：不再執行 gh，也不能把記下的被拒 token 換回第一把。
    let provider = FakeTokenProvider::new()
        .returns(FAKE_TOKEN)
        .returns(OTHER_FAKE_TOKEN)
        .returns(OTHER_FAKE_TOKEN)
        .returns(None)
        .returns(OTHER_FAKE_TOKEN);
    let (auth, provider) = verified_auth(provider).await;
    assert!(auth.on_unauthorized(Some(FAKE_TOKEN), &none()).await.unwrap());
    assert!(!auth.on_unauthorized(Some(OTHER_FAKE_TOKEN), &none()).await.unwrap());

    assert!(!auth.on_unauthorized(Some(FAKE_TOKEN), &none()).await.unwrap());

    assert_eq!(provider.calls(), 3);
    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));

    // gh 一度取不到、之後又給回第二把：第二把仍記為被拒，不算改變。
    assert!(!auth.recheck(&none()).await.unwrap());
    assert!(!auth.recheck(&none()).await.unwrap());
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));
}

#[tokio::test]
async fn 已經未登入後才到的同一把token401不重取並交給重新檢查() {
    // 兩條工作都用第一把送出；輪詢先收到 401、gh 給回同一把，已經是未登入。使用者操作那條的 401 這時才到，
    // 而 gh 剛好已經刷新成第二把（spec §13.1）。這裡換到第二把就會被這次重送用掉，之後重新檢查看不出改變，
    // 狀態停在未登入。恢復只交給 recheck＋E1（spec §13.2 第 3 點）：不執行 gh、回 false。
    let provider = FakeTokenProvider::new().returns(FAKE_TOKEN).returns(FAKE_TOKEN).returns(OTHER_FAKE_TOKEN);
    let (auth, provider) = verified_auth(provider).await;
    assert!(!auth.on_unauthorized(Some(FAKE_TOKEN), &none()).await.unwrap());

    assert!(!auth.on_unauthorized(Some(FAKE_TOKEN), &none()).await.unwrap());

    assert_eq!(provider.calls(), 2);
    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    assert_token(&auth, Some(FAKE_TOKEN));

    // 重新檢查拿到第二把才算改變；呼叫端用 E1 驗證，成功才恢復。
    assert!(auth.recheck(&none()).await.unwrap());
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));
    assert_eq!(auth.status(), AuthStatus::Unauthorized);

    auth.mark_current_verified();

    assert_eq!(auth.status(), AuthStatus::Ok);
}

#[tokio::test]
async fn 還沒取得token就未登入時收到401也不執行gh() {
    // 啟動時 gh 沒有登入；未登入期間不論哪一條工作收到 401，都只靠 recheck 恢復（spec §13.2 第 3 點）。
    let (auth, provider) = new_auth(FakeTokenProvider::new().returns(None).returns(FAKE_TOKEN));
    auth.initialize(&none()).await.unwrap();

    assert!(!auth.on_current_unauthorized(&none()).await.unwrap());

    assert_eq!(provider.calls(), 1);
    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    assert_token(&auth, None);
    assert_eq!(auth.problem().as_deref(), Some("gh 沒有登入"));

    assert!(auth.recheck(&none()).await.unwrap());
    assert_token(&auth, Some(FAKE_TOKEN));
}

#[tokio::test]
async fn 重新檢查換到的token用e1驗證仍401時記為被拒() {
    // 未登入期間重新檢查換到第二把，E1 用它驗證仍 401：不執行 gh、不重送（E1 只送一次，spec §13.2 第 3 點），
    // 第二把記為被拒。之後 gh 一度取不到、又給回第二把，也不能再用 E1 送一次已知無效的憑證。
    let provider = FakeTokenProvider::new()
        .returns(FAKE_TOKEN)
        .returns(FAKE_TOKEN)
        .returns(OTHER_FAKE_TOKEN)
        .returns(None)
        .returns(OTHER_FAKE_TOKEN);
    let (auth, provider) = verified_auth(provider).await;
    assert!(!auth.on_unauthorized(Some(FAKE_TOKEN), &none()).await.unwrap());
    assert!(auth.recheck(&none()).await.unwrap());

    assert!(!auth.on_unauthorized(Some(OTHER_FAKE_TOKEN), &none()).await.unwrap());

    assert_eq!(provider.calls(), 3);
    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));

    assert!(!auth.recheck(&none()).await.unwrap());
    assert!(!auth.recheck(&none()).await.unwrap());
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));
    assert_eq!(auth.status(), AuthStatus::Unauthorized);
}

#[tokio::test]
async fn 排隊等重取時被取消不影響另一條工作換到的新token() {
    // 輪詢正在執行 gh 重取，使用者操作那條排隊時被取消：被取消的呼叫端不會再送出，狀態交給正在重取的那條決定。
    let (refetched, refetch) = oneshot::channel();
    let (auth, provider) = verified_auth(FakeTokenProvider::new().returns(FAKE_TOKEN).waits(refetch)).await;
    let auth = Arc::new(auth);
    let source = CancellationToken::new();
    let start = |cancel: Cancel| {
        let auth = auth.clone();
        tokio::spawn(async move { auth.on_unauthorized(Some(FAKE_TOKEN), &cancel).await })
    };

    let polling = start(Cancel::none());
    settle().await;
    let user_action = start(source.clone().into());
    settle().await;
    source.cancel();
    assert!(matches!(user_action.await.unwrap(), Err(CoreError::Cancelled)));

    assert_eq!(auth.status(), AuthStatus::Ok);

    refetched.send(new_token()).unwrap();

    assert!(polling.await.unwrap().unwrap());
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));
    assert_eq!(auth.status(), AuthStatus::Ok);
    assert_eq!(provider.calls(), 2);
}

#[tokio::test]
async fn 已取消的舊token401不會讓已換上的新token進入未登入() {
    // 換到第二把之後，另一條工作用第一把送出的 401 才到，而它已經被取消。
    let (auth, provider) = verified_auth(FakeTokenProvider::new().returns(FAKE_TOKEN).returns(OTHER_FAKE_TOKEN)).await;
    assert!(auth.on_unauthorized(Some(FAKE_TOKEN), &none()).await.unwrap());

    let result = auth.on_unauthorized(Some(FAKE_TOKEN), &cancelled()).await;

    assert!(matches!(result, Err(CoreError::Cancelled)));
    assert_eq!(auth.status(), AuthStatus::Ok);
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));
    assert_eq!(provider.calls(), 2);
}

// ── 未登入期間的重新檢查 ──────────────────────────────────────────────

#[tokio::test]
async fn 未登入期間token沒變不回true() {
    let provider =
        FakeTokenProvider::new().returns(FAKE_TOKEN).returns(FAKE_TOKEN).returns(FAKE_TOKEN).returns(FAKE_TOKEN);
    let (auth, _) = verified_auth(provider).await;
    assert!(!auth.on_current_unauthorized(&none()).await.unwrap());

    assert!(!auth.recheck(&none()).await.unwrap());
    assert!(!auth.recheck(&none()).await.unwrap());

    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    assert_token(&auth, Some(FAKE_TOKEN));
}

#[tokio::test]
async fn 未登入期間token改變回true但要等e1驗證才恢復() {
    let provider = FakeTokenProvider::new().returns(FAKE_TOKEN).returns(FAKE_TOKEN).returns(OTHER_FAKE_TOKEN);
    let (auth, _) = verified_auth(provider).await;
    assert!(!auth.on_current_unauthorized(&none()).await.unwrap());

    assert!(auth.recheck(&none()).await.unwrap());

    // spec §13.2：token 改變時才用 E1 驗證一次，成功才恢復輪詢。
    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    assert_token(&auth, Some(OTHER_FAKE_TOKEN));

    auth.mark_current_verified();

    assert_eq!(auth.status(), AuthStatus::Ok);
}

#[tokio::test]
async fn 未登入期間拿回被拒絕的token不算改變() {
    // 401 後 gh 一度取不到 token，之後又給回同一把被拒的 token：不用 E1 再送一次無效憑證。
    let provider =
        FakeTokenProvider::new().returns(FAKE_TOKEN).returns(None).returns(FAKE_TOKEN).returns(OTHER_FAKE_TOKEN);
    let (auth, _) = verified_auth(provider).await;
    assert!(!auth.on_current_unauthorized(&none()).await.unwrap());

    assert!(!auth.recheck(&none()).await.unwrap());
    assert!(auth.recheck(&none()).await.unwrap());

    assert_token(&auth, Some(OTHER_FAKE_TOKEN));
}

#[tokio::test]
async fn 從沒取得token時重新檢查拿到token回true() {
    // 啟動時 gh 還沒登入，之後執行了 gh auth login。
    let (auth, _) = new_auth(FakeTokenProvider::new().returns(None).returns(None).returns(FAKE_TOKEN));
    auth.initialize(&none()).await.unwrap();

    assert!(!auth.recheck(&none()).await.unwrap());
    assert_eq!(auth.problem().as_deref(), Some("gh 沒有登入"));
    assert!(auth.recheck(&none()).await.unwrap());

    assert_token(&auth, Some(FAKE_TOKEN));
    assert_eq!(auth.problem(), None);
    assert_eq!(auth.status(), AuthStatus::Unauthorized);
}

#[tokio::test]
async fn 重新檢查丟例外時狀態不變() {
    let provider = FakeTokenProvider::new().returns(FAKE_TOKEN).returns(FAKE_TOKEN).fails(broken());
    let (auth, _) = verified_auth(provider).await;
    assert!(!auth.on_current_unauthorized(&none()).await.unwrap());

    assert!(matches!(auth.recheck(&none()).await, Err(CoreError::InvalidOperation(_))));

    assert_eq!(auth.status(), AuthStatus::Unauthorized);
    assert_token(&auth, Some(FAKE_TOKEN));
}

// ── 遮罩（spec §13.4）────────────────────────────────────────────────

#[tokio::test]
async fn 新token會交給redactor() {
    // 用不符合 token 樣式的值，確認是 set_active_token 的精確比對遮掉的。
    let redactor = Arc::new(SecretRedactor::new());
    let provider = FakeTokenProvider::new()
        .returns(PLAIN_TOKEN_A)
        .returns(PLAIN_TOKEN_B)
        .returns(PLAIN_TOKEN_B)
        .returns(PLAIN_TOKEN_C);
    let auth = AuthManager::new(Arc::new(provider), redactor.clone());

    auth.initialize(&none()).await.unwrap();
    assert_eq!(redactor.redact(&format!("x {PLAIN_TOKEN_A} y")), "x *** y");

    assert!(auth.on_current_unauthorized(&none()).await.unwrap());
    assert_eq!(redactor.redact(&format!("x {PLAIN_TOKEN_B} y")), "x *** y");

    assert!(!auth.on_current_unauthorized(&none()).await.unwrap());
    assert!(auth.recheck(&none()).await.unwrap());
    assert_eq!(redactor.redact(&format!("x {PLAIN_TOKEN_C} y")), "x *** y");
}

#[tokio::test]
async fn 取不到token時redactor仍遮最後一把token() {
    // 被拒的 token 可能還留在進行中的請求或錯誤訊息裡，不因為取不到新值就停止遮罩。
    let redactor = Arc::new(SecretRedactor::new());
    let provider = FakeTokenProvider::new().returns(PLAIN_TOKEN_A).returns(None);
    let auth = AuthManager::new(Arc::new(provider), redactor.clone());
    auth.initialize(&none()).await.unwrap();

    assert!(!auth.on_current_unauthorized(&none()).await.unwrap());

    assert_eq!(redactor.redact(&format!("x {PLAIN_TOKEN_A} y")), "x *** y");
}

#[tokio::test]
async fn 文字表示不含token() {
    let (auth, _) = verified_auth(FakeTokenProvider::new().returns(FAKE_TOKEN)).await;
    assert_eq!(format!("{auth:?}"), "AuthManager { status: Ok, source: GhStored }");
}
