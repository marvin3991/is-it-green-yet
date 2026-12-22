//! 假的行程執行器、token 來源與認證管理員（AuthFakes.cs）：不會執行真正的 gh，也不會讀這台電腦的 Windows 認證管理員。

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use iigy_core::auth::{CredentialStore, ProcessResult, ProcessRunner, TokenProvider, TokenResult, TokenSource};
use iigy_core::cancel::Cancel;
use iigy_core::time::TimeSpan;
use iigy_core::{BoxFuture, CoreError, Result};
use parking_lot::Mutex;
use tokio::sync::oneshot;

/// 一次 [`ProcessRunner::run`] 呼叫的參數。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessCall {
    pub file_name: String,
    pub arguments: Vec<String>,
    pub removed_variables: Vec<String>,
    pub timeout: TimeSpan,
}

/// 記錄每次呼叫並依序回傳排好的結果，不會啟動任何行程。
#[derive(Default)]
pub struct FakeProcessRunner {
    next: Mutex<VecDeque<ProcessResult>>,
    calls: Mutex<Vec<ProcessCall>>,
}

impl FakeProcessRunner {
    pub fn returning(results: impl IntoIterator<Item = ProcessResult>) -> Arc<Self> {
        Arc::new(Self { next: Mutex::new(results.into_iter().collect()), calls: Mutex::default() })
    }

    /// gh 正常結束、stdout 是 `standard_output`。
    pub fn output(standard_output: impl Into<String>) -> ProcessResult {
        ProcessResult { started: true, exit_code: 0, standard_output: standard_output.into(), timed_out: false }
    }

    pub fn calls(&self) -> Vec<ProcessCall> {
        self.calls.lock().clone()
    }

    pub fn single_call(&self) -> ProcessCall {
        let calls = self.calls();
        assert_eq!(calls.len(), 1);
        calls.into_iter().next().unwrap()
    }
}

impl ProcessRunner for FakeProcessRunner {
    fn run<'a>(
        &'a self,
        file_name: &'a str,
        arguments: &'a [&'a str],
        remove_environment_variables: &'a BTreeSet<&'a str>,
        timeout: TimeSpan,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ProcessResult>> {
        Box::pin(async move {
            self.calls.lock().push(ProcessCall {
                file_name: file_name.to_owned(),
                arguments: arguments.iter().map(|argument| (*argument).to_owned()).collect(),
                removed_variables: remove_environment_variables.iter().map(|name| (*name).to_owned()).collect(),
                timeout,
            });
            cancel.check()?;
            self.next
                .lock()
                .pop_front()
                .ok_or_else(|| CoreError::InvalidOperation("測試沒有排好下一個行程結果。".to_owned()))
        })
    }
}

enum NextToken {
    Ready(Result<TokenResult>),
    Waits(oneshot::Receiver<TokenResult>),
    Panics(&'static str),
}

/// 依序回傳排好的結果，可以讓某一次呼叫停住等測試放行。
#[derive(Default)]
pub struct FakeTokenProvider {
    next: Mutex<VecDeque<NextToken>>,
    calls: AtomicUsize,
}

impl FakeTokenProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn push(self, next: NextToken) -> Self {
        self.next.lock().push_back(next);
        self
    }

    /// 取得 token；`None` 當成「gh 沒有登入」。
    pub fn returns<'a>(self, token: impl Into<Option<&'a str>>) -> Self {
        self.returns_from(token, TokenSource::GhStored)
    }

    pub fn returns_from<'a>(self, token: impl Into<Option<&'a str>>, source: TokenSource) -> Self {
        self.returns_result(match token.into() {
            None => no_token("gh 沒有登入"),
            Some(token) => TokenResult { token: Some(token.to_owned()), source, problem: None },
        })
    }

    pub fn returns_result(self, result: TokenResult) -> Self {
        self.push(NextToken::Ready(Ok(result)))
    }

    /// 這一次呼叫等 `pending` 完成才回傳。
    pub fn waits(self, pending: oneshot::Receiver<TokenResult>) -> Self {
        self.push(NextToken::Waits(pending))
    }

    pub fn fails(self, error: CoreError) -> Self {
        self.push(NextToken::Ready(Err(error)))
    }

    pub fn panics(self, message: &'static str) -> Self {
        self.push(NextToken::Panics(message))
    }
}

impl TokenProvider for FakeTokenProvider {
    fn get_token<'a>(&'a self, cancel: &'a Cancel) -> BoxFuture<'a, Result<TokenResult>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            cancel.check()?;
            let next = self.next.lock().pop_front();
            match next {
                None => Err(CoreError::InvalidOperation("測試沒有排好下一個 token 結果。".to_owned())),
                Some(NextToken::Ready(result)) => result,
                Some(NextToken::Waits(pending)) => Ok(pending.await.expect("the test answers")),
                Some(NextToken::Panics(message)) => panic!("{message}"),
            }
        })
    }
}

pub fn no_token(problem: &str) -> TokenResult {
    TokenResult { token: None, source: TokenSource::None, problem: Some(problem.to_owned()) }
}

type ReadFailure = Box<dyn Fn() -> CoreError + Send + Sync>;

/// 只存在記憶體，不會讀寫這台電腦的 Windows 認證管理員。
#[derive(Default)]
pub struct FakeCredentialStore {
    secrets: Mutex<HashMap<String, String>>,
    read_targets: Mutex<Vec<String>>,
    /// 設定後每次讀取都回這個錯誤。
    read_failure: Option<ReadFailure>,
}

impl FakeCredentialStore {
    pub fn failing(failure: impl Fn() -> CoreError + Send + Sync + 'static) -> Self {
        Self { read_failure: Some(Box::new(failure)), ..Self::default() }
    }

    pub fn read_targets(&self) -> Vec<String> {
        self.read_targets.lock().clone()
    }
}

impl CredentialStore for FakeCredentialStore {
    fn read(&self, target: &str) -> Result<Option<String>> {
        self.read_targets.lock().push(target.to_owned());
        match &self.read_failure {
            Some(failure) => Err(failure()),
            None => Ok(self.secrets.lock().get(target).cloned()),
        }
    }

    fn write(&self, target: &str, secret: &str) -> Result<()> {
        self.secrets.lock().insert(target.to_owned(), secret.to_owned());
        Ok(())
    }

    fn delete(&self, target: &str) -> Result<()> {
        self.secrets.lock().remove(target);
        Ok(())
    }
}
