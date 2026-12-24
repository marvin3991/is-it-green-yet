//! 假的 token 來源（AuthFakes.cs 的 FakeTokenProvider）：依序回傳測試排好的結果。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};

use iigy_core::auth::{TokenProvider, TokenResult, TokenSource};
use iigy_core::cancel::Cancel;
use iigy_core::{BoxFuture, CoreError, Result};
use parking_lot::Mutex;

#[derive(Default)]
pub struct FakeTokenProvider {
    next: Mutex<VecDeque<BoxFuture<'static, Result<TokenResult>>>>,
    calls: AtomicU32,
}

impl FakeTokenProvider {
    pub fn new() -> Self {
        Self::default()
    }

    /// 被呼叫過幾次。
    pub fn calls(&self) -> u32 {
        self.calls.load(Ordering::Relaxed)
    }

    /// 下一次取得這個 token（來源是 gh 存的）。
    pub fn returns(&self, token: &str) -> &Self {
        self.returns_from(token, TokenSource::GhStored)
    }

    pub fn returns_from(&self, token: &str, source: TokenSource) -> &Self {
        self.returns_result(TokenResult { token: Some(token.to_owned()), source, problem: None })
    }

    /// 下一次當成「gh 沒有登入」。
    pub fn returns_none(&self) -> &Self {
        let problem = Some("gh 沒有登入".to_owned());
        self.returns_result(TokenResult { token: None, source: TokenSource::None, problem })
    }

    pub fn returns_result(&self, result: TokenResult) -> &Self {
        self.waits(std::future::ready(Ok(result)))
    }

    /// 這一次呼叫等 `pending` 完成才回傳（取消也不提早結束）。
    pub fn waits(&self, pending: impl Future<Output = Result<TokenResult>> + Send + 'static) -> &Self {
        self.next.lock().push_back(Box::pin(pending));
        self
    }

    pub fn fails(&self, error: CoreError) -> &Self {
        self.waits(std::future::ready(Err(error)))
    }
}

impl TokenProvider for FakeTokenProvider {
    fn get_token<'a>(&'a self, cancel: &'a Cancel) -> BoxFuture<'a, Result<TokenResult>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if let Err(cancelled) = cancel.check() {
            return Box::pin(std::future::ready(Err(cancelled)));
        }

        self.next.lock().pop_front().unwrap_or_else(|| {
            let error = CoreError::InvalidOperation("測試沒有排好下一個 token 結果。".to_owned());
            Box::pin(std::future::ready(Err(error)))
        })
    }
}
