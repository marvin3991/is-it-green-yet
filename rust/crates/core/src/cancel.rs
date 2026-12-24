//! 取消（C# 的 `CancellationToken` 與 `CreateLinkedTokenSource`）。
//!
//! 規則：**不要用丟掉 future 的方式取消一個操作**。操作自己拿著 [`Cancel`]，在等待的地方看到取消後做完收尾再回傳
//! （一行 api.log、歸還名額、把「可能已經生效」的寫入記下來）。[`race`] 只用在最底層的等待：計時器、名額、交給傳輸層的請求。

use std::future::{pending, poll_fn};
use std::pin::pin;
use std::task::Poll;

pub use tokio_util::sync::CancellationToken;

use crate::{CoreError, Result};

/// 幾個取消來源合在一起，任何一個取消就算取消。
#[derive(Clone, Debug, Default)]
pub struct Cancel {
    tokens: Vec<CancellationToken>,
}

impl Cancel {
    /// 永遠不會取消（C# 的 `CancellationToken.None`）。
    pub fn none() -> Self {
        Self::default()
    }

    /// 再連結一個來源（C# 的 linked token source）。
    pub fn link(&self, token: &CancellationToken) -> Self {
        let mut tokens = self.tokens.clone();
        tokens.push(token.clone());
        Self { tokens }
    }

    pub fn is_cancelled(&self) -> bool {
        self.tokens.iter().any(CancellationToken::is_cancelled)
    }

    /// `ThrowIfCancellationRequested`。
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() { Err(CoreError::Cancelled) } else { Ok(()) }
    }

    /// 等到任何一個來源取消；沒有來源時永遠不完成。
    pub async fn cancelled(&self) {
        if self.tokens.is_empty() {
            return pending().await;
        }
        let mut waits: Vec<_> = self.tokens.iter().map(|token| Box::pin(token.cancelled())).collect();
        poll_fn(|cx| {
            if waits.iter_mut().any(|wait| wait.as_mut().poll(cx).is_ready()) { Poll::Ready(()) } else { Poll::Pending }
        })
        .await;
    }
}

impl From<CancellationToken> for Cancel {
    fn from(token: CancellationToken) -> Self {
        Self { tokens: vec![token] }
    }
}

/// [`race`] 的結果。
#[derive(Debug, PartialEq, Eq)]
pub enum Raced<T> {
    Done(T),
    /// `cancel` 先取消。
    Cancelled,
    /// `deadline` 先到。
    TimedOut,
}

/// 等 `work`，直到它完成、被取消或到期。同時成立時依這個順序：完成、取消、到期。
/// 沒有完成時 `work` 會被丟掉，所以只能傳最底層的等待。
pub async fn race<T>(work: impl Future<Output = T>, cancel: &Cancel, deadline: impl Future<Output = ()>) -> Raced<T> {
    let mut work = pin!(work);
    let mut cancelled = pin!(cancel.cancelled());
    let mut deadline = pin!(deadline);
    poll_fn(|cx| {
        if let Poll::Ready(value) = work.as_mut().poll(cx) {
            return Poll::Ready(Raced::Done(value));
        }
        if cancelled.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Raced::Cancelled);
        }
        if deadline.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Raced::TimedOut);
        }
        Poll::Pending
    })
    .await
}

/// 等 `work`，取消時回 [`CoreError::Cancelled`]。同 [`race`]，只能傳最底層的等待。
pub async fn or_cancelled<T>(work: impl Future<Output = T>, cancel: &Cancel) -> Result<T> {
    match race(work, cancel, pending()).await {
        Raced::Done(value) => Ok(value),
        Raced::Cancelled | Raced::TimedOut => Err(CoreError::Cancelled),
    }
}
