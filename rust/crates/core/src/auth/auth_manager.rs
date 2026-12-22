//! 目前的 token 與認證狀態（AuthManager.cs；spec §13.2）。收到 401 只重取一次 token、值改變才重送一次，
//! 避免短時間內連續送出無效憑證，讓 GitHub 暫時擋掉這個使用者所有的驗證。
//!
//! 狀態規則：
//! - 沒有 token 一律是 Unauthorized（gh 沒裝、沒登入、尚未設定 PAT，spec §15 第一列）。
//! - 初始化取得 token 後是 Unknown；呼叫端用 E1 驗證成功、呼叫 [`AuthManager::mark_verified`] 才是 Ok。
//!   收到 401 後換到新 token 時狀態不變，由那一次重送的結果決定。
//! - 收到 401 的 token 記為「被拒絕」；之後重取或重新檢查拿回同一個值都不算改變，不會再用它送一次。
//! - 輪詢迴圈與使用者操作兩條工作都可能收到 401（spec §3.1），同一時間只做一個重取；
//!   另一條工作已經換上新 token 之後才到的舊 token 401，直接用新值重送，不再重取。
//! - 已經是 Unauthorized 時收到的 401 不重取、回 `false`；恢復只走 [`AuthManager::recheck`]＋E1（spec §13.2 第 3 點）。
//!
//! token 只放在記憶體；每次取得 token 都交給 [`SecretRedactor`]（spec §13.4）。

use std::fmt;
use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::MutexGuard;

use super::{AuthStatus, TokenProvider, TokenResult, TokenSource, token_text};
use crate::Result;
use crate::cancel::{Cancel, or_cancelled};
use crate::error::attempt_async;
use crate::logging::SecretRedactor;

pub struct AuthManager {
    provider: Arc<dyn TokenProvider>,
    redactor: Arc<SecretRedactor>,
    /// 重取 token（執行 gh 最多 `GH_TIMEOUT`）期間，另一條工作要排隊，不同時重取。
    refresh: tokio::sync::Mutex<()>,
    /// 讀寫都很短，不跨 `await`；一次拿到同一組值。
    state: Mutex<State>,
}

/// `rejected`：最近一次收到 401 的 token；重取或重新檢查拿回它時不算改變。
#[derive(Clone, Default)]
struct State {
    status: AuthStatus,
    token: Option<Arc<str>>,
    source: TokenSource,
    problem: Option<String>,
    rejected: Option<Arc<str>>,
}

/// 不印出 token，只印狀態與來源（spec §13.4）。
impl fmt::Debug for AuthManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state.lock();
        f.debug_struct("AuthManager").field("status", &state.status).field("source", &state.source).finish()
    }
}

impl AuthManager {
    pub fn new(provider: Arc<dyn TokenProvider>, redactor: Arc<SecretRedactor>) -> Self {
        Self { provider, redactor, refresh: tokio::sync::Mutex::default(), state: Mutex::default() }
    }

    pub fn status(&self) -> AuthStatus {
        self.state.lock().status
    }

    pub fn token(&self) -> Option<Arc<str>> {
        self.state.lock().token.clone()
    }

    pub fn source(&self) -> TokenSource {
        self.state.lock().source
    }

    pub fn problem(&self) -> Option<String> {
        self.state.lock().problem.clone()
    }

    pub async fn initialize(&self, cancel: &Cancel) -> Result<()> {
        let _refreshing = self.wait_refresh(cancel).await?;
        let result = match self.fetch(cancel).await {
            Ok(result) => result,
            Err(error) => {
                // 取 token 本身失敗（含取消）：當成沒有 token，不沿用舊值。
                *self.state.lock() = State { status: AuthStatus::Unauthorized, ..State::default() };
                return Err(error);
            }
        };

        let token = self.accept(&result);
        *self.state.lock() = if token.is_none() {
            State {
                status: AuthStatus::Unauthorized,
                token: None,
                source: result.source,
                problem: result.problem,
                rejected: None,
            }
        } else {
            State { status: AuthStatus::Unknown, token, source: result.source, problem: None, rejected: None }
        };
        Ok(())
    }

    /// 同 [`Self::on_unauthorized`]，把呼叫當下的 [`Self::token`] 當成收到 401 的 token。
    /// 另一條工作可能已經先換過 token 時（spec §3.1 的兩條工作），要用 [`Self::on_unauthorized`] 傳入送出時的 token。
    pub async fn on_current_unauthorized(&self, cancel: &Cancel) -> Result<bool> {
        let current = self.token();
        self.on_unauthorized(current.as_deref(), cancel).await
    }

    /// 收到 401。`rejected_token` 是送出那個請求時用的 token（送出前讀到的 [`Self::token`]）。
    ///
    /// 要用目前的 [`Self::token`] 重送一次時回 `true`：重取到不同的值，或另一條工作已經換成新值；
    /// 否則狀態是 Unauthorized 並回 `false`（已經是 Unauthorized 時不重取）。
    ///
    /// `MonitorEngine` 的輪詢與使用者操作兩條工作都用這個。另一條工作換到新 token 之後才到的 401，
    /// 只有靠送出時的 token 才分得出是舊值被拒（用新值重送，spec §13.2 第 1 點）還是新值重送仍被拒（未登入，第 2 點）。
    pub async fn on_unauthorized(&self, rejected_token: Option<&str>, cancel: &Cancel) -> Result<bool> {
        let _refreshing = match self.wait_refresh(cancel).await {
            Ok(guard) => guard,
            Err(error) => {
                // 被取消的呼叫端不會再送出。排隊中代表另一條工作正在重取，狀態由它決定，這裡不改；
                // 沒人在重取時才由這裡進入未登入，不能再用收到 401 的 token 繼續送。
                self.refuse_if_idle(rejected_token);
                return Err(error);
            }
        };

        let waited = self.state.lock().clone();
        if waited.status == AuthStatus::Unauthorized {
            // 目前的狀態本來就是未登入（可能是排隊時另一條工作剛判定的）：恢復只交給 recheck＋E1（spec §13.2 第 3 點），
            // 不執行 gh，也不請呼叫端重送。在這裡換到的新值會被這次重送用掉，之後重新檢查看不出改變，狀態就停在未登入。
            // 收到 401 的就是目前的 token 時記為被拒（例如重新檢查換到的 token 用 E1 驗證仍 401）；舊 token 的 401 不改記下的值。
            self.refuse_current(rejected_token);
            return Ok(false);
        }

        if waited.token.is_some() && waited.token.as_deref() != rejected_token {
            // 收到 401 的是已經換掉的 token（另一條工作重取過）：目前的 token 沒有被這次 401 否定，
            // 請呼叫端用它重送一次，不再執行 gh。
            return Ok(true);
        }

        // 以下是收到 401 的就是目前的 token（或還沒初始化、沒有任何 token）：重取。
        let result = match self.fetch(cancel).await {
            Ok(result) => result,
            Err(error) => {
                // 重取失敗（含取消）也不能再用收到 401 的 token 繼續送（spec §13.2）。
                self.refuse_current(rejected_token);
                return Err(error);
            }
        };

        let token = self.accept(&result);
        let mut state = self.state.lock();
        let new_value = token.as_deref().is_some_and(|token| Some(token) != rejected_token);
        let changed = new_value && token != state.rejected;
        let rejected = rejected_token.map(Arc::from).or_else(|| state.rejected.clone());

        // 換到新值：狀態維持原樣，由這一次重送的結果決定；同一個值、被拒過的值或取不到：未登入（spec §13.2 第 2 點）。
        *state = if changed {
            State { status: state.status, token, source: result.source, problem: None, rejected }
        } else {
            State { status: AuthStatus::Unauthorized, token, source: result.source, problem: result.problem, rejected }
        };
        Ok(changed)
    }

    /// 用重取到的新 token 重送仍收到 401（spec §13.2 第 2 點）：不再重取 token，直接進入未登入，記下被拒的 token。
    /// 之後由 [`Self::recheck`] 換到不同的值、再用 E1 驗證一次才恢復（第 3 點）。`rejected_token` 是重送時用的 token。
    ///
    /// 不能再呼叫 [`Self::on_unauthorized`]：它在 gh 又給出不同的值時會回 `true`、維持原本的狀態，
    /// 呼叫端接著就會用一把還沒驗證過的 token 送出第三個請求。另一條工作已經換上別的 token 時不改狀態（那把還沒被否定）。
    pub async fn refuse(&self, rejected_token: Option<&str>, cancel: &Cancel) -> Result<()> {
        match self.wait_refresh(cancel).await {
            Ok(_refreshing) => {
                self.refuse_current(rejected_token);
                Ok(())
            }
            Err(error) => {
                self.refuse_if_idle(rejected_token);
                Err(error)
            }
        }
    }

    /// 未登入期間重取 token，值改變時回 `true`（呼叫端再用 E1 驗證）。
    ///
    /// 只在本機重取 token，不打 API。值改變也不會直接恢復 Ok，要等 E1 驗證成功（spec §13.2 第 3 點）。
    /// 重取失敗（含取消）時狀態不變。
    pub async fn recheck(&self, cancel: &Cancel) -> Result<bool> {
        let _refreshing = self.wait_refresh(cancel).await?;
        let result = self.fetch(cancel).await?;
        let token = self.accept(&result);

        let mut state = self.state.lock();
        if token.is_none() {
            *state = State {
                status: AuthStatus::Unauthorized,
                token: None,
                source: result.source,
                problem: result.problem,
                rejected: state.rejected.take(),
            };
            return Ok(false);
        }

        let changed = token != state.token && token != state.rejected;
        state.token = token;
        state.source = result.source;
        state.problem = None;
        Ok(changed)
    }

    /// E1 驗證成功後呼叫。沒有 token 時 E1 不可能成功，這次呼叫不改變狀態。
    pub fn mark_current_verified(&self) {
        let mut state = self.state.lock();
        if state.token.is_some() {
            state.verified();
        }
    }

    /// 用 `verified_token` 送出的 E1 驗證成功後呼叫：目前的 token 仍是那一把時才算驗證，標成 Ok 並回 `true`。
    ///
    /// E1 還在路上時另一條工作可能換了 token（spec §3.1 的兩條工作，例如輪詢的「重新檢查」）：那次成功只證明舊 token 有效，
    /// 新 token 要自己用 E1 驗證（spec §13.2），所以這時不改狀態、回 `false`。比對與改狀態在同一個鎖裡。
    pub fn mark_verified(&self, verified_token: Option<&str>) -> bool {
        let mut state = self.state.lock();
        if verified_token.is_none() || state.token.as_deref() != verified_token {
            return false;
        }
        state.verified();
        true
    }

    /// 等另一條工作重取完。已經取消時就算沒有人在重取也不進入，同 .NET 的 `SemaphoreSlim.WaitAsync`。
    async fn wait_refresh(&self, cancel: &Cancel) -> Result<MutexGuard<'_, ()>> {
        cancel.check()?;
        or_cancelled(self.refresh.lock(), cancel).await
    }

    async fn fetch(&self, cancel: &Cancel) -> Result<TokenResult> {
        attempt_async(self.provider.get_token(cancel)).await
    }

    /// 整理取到的 token，有可用的值就交給 redactor。
    /// 取不到時不清掉 redactor 目前的 token：被拒的 token 可能還留在進行中的請求或錯誤訊息裡，要繼續遮。
    fn accept(&self, result: &TokenResult) -> Option<Arc<str>> {
        let token = token_text::normalize(result.token.as_deref())?;
        self.redactor.set_active_token(Some(token));
        Some(token.into())
    }

    /// 沒有別的工作正在重取時，才由被取消的呼叫端進入未登入。
    fn refuse_if_idle(&self, rejected: Option<&str>) {
        if let Ok(_refreshing) = self.refresh.try_lock() {
            self.refuse_current(rejected);
        }
    }

    /// 收到 401 後沒能換到新 token：進入未登入，記下被拒的 token。
    /// 要在 `refresh` 裡呼叫。目前的 token 已經不是被拒的那把（另一條工作換過）時不改狀態。
    fn refuse_current(&self, rejected: Option<&str>) {
        let mut state = self.state.lock();
        if state.token.as_deref() != rejected {
            return;
        }
        state.status = AuthStatus::Unauthorized;
        if state.token.is_some() {
            state.rejected = state.token.clone();
        }
    }
}

impl State {
    fn verified(&mut self) {
        self.status = AuthStatus::Ok;
        self.problem = None;
        self.rejected = None;
    }
}
