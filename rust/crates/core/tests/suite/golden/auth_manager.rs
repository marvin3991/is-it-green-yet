//! `AuthManager`：一連串操作，每一步之後的結果與狀態。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use iigy_core::auth::{AuthManager, TokenProvider, TokenResult, TokenSource};
use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::logging::SecretRedactor;
use iigy_core::{BoxFuture, CoreError, Result};
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::{assert_same, lines};

/// 每一步之前由測試放進下一個結果；null 是丟例外。
#[derive(Default)]
struct Provider {
    next: Mutex<Value>,
    calls: AtomicUsize,
}

impl TokenProvider for Provider {
    fn get_token<'a>(&'a self, cancel: &'a Cancel) -> BoxFuture<'a, Result<TokenResult>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            cancel.check()?;
            let next = self.next.lock().clone();
            if next.is_null() {
                return Err(CoreError::InvalidOperation("broken".to_owned()));
            }
            Ok(TokenResult {
                token: next[0].as_str().map(str::to_owned),
                source: match next[1].as_str().unwrap() {
                    "None" => TokenSource::None,
                    "GhStored" => TokenSource::GhStored,
                    "GhEnvironment" => TokenSource::GhEnvironment,
                    "Pat" => TokenSource::Pat,
                    other => panic!("{other}"),
                },
                problem: next[2].as_str().map(str::to_owned),
            })
        })
    }
}

#[tokio::test]
async fn 和dotnet版的結果相同() {
    let mut differences = Vec::new();
    for (number, line) in lines("auth_manager").iter().enumerate() {
        let provider = Arc::new(Provider::default());
        let redactor = Arc::new(SecretRedactor::new());
        let auth = AuthManager::new(provider.clone(), redactor.clone());
        for (index, step) in line["steps"].as_array().unwrap().iter().enumerate() {
            *provider.next.lock() = step[3].clone();
            let source = CancellationToken::new();
            if step[2] == 1 {
                source.cancel();
            }

            let returned = execute(&auth, step[0].as_str().unwrap(), step[1].as_str(), &source.into()).await;

            let actual = json!([
                returned,
                format!("{:?}", auth.status()),
                auth.token().as_deref(),
                format!("{:?}", auth.source()),
                auth.problem(),
                provider.calls.load(Ordering::SeqCst),
                redactor.redact("tokA tokB tokC"),
            ]);
            let expected = Value::Array(step.as_array().unwrap()[4..].to_vec());
            if actual != expected {
                differences.push(format!("第 {number} 行第 {index} 步 {step}\n  Rust {actual}"));
                break;
            }
        }
    }
    assert_same("auth_manager", &differences);
}

/// 回傳值；失敗時是種類名稱。
async fn execute(auth: &AuthManager, operation: &str, argument: Option<&str>, cancel: &Cancel) -> Value {
    let result = match operation {
        "initialize" => auth.initialize(cancel).await.map(|()| Value::Null),
        "unauthorized" => auth.on_unauthorized(argument, cancel).await.map(Value::Bool),
        "unauthorizedCurrent" => auth.on_current_unauthorized(cancel).await.map(Value::Bool),
        "refuse" => auth.refuse(argument, cancel).await.map(|()| Value::Null),
        "recheck" => auth.recheck(cancel).await.map(Value::Bool),
        "verified" => Ok(Value::Bool(auth.mark_verified(argument))),
        "verifiedCurrent" => {
            auth.mark_current_verified();
            Ok(Value::Null)
        }
        other => panic!("{other}"),
    };
    result.unwrap_or_else(|error| error.type_name().into())
}
