//! `GhCliTokenProvider` 與 `PatTokenProvider` 對每一種結果的判斷。

use std::collections::BTreeSet;
use std::sync::Arc;

use iigy_core::auth::{
    CredentialStore, GhCliTokenProvider, LanguageSource, PatTokenProvider, ProcessResult, ProcessRunner, TokenProvider,
};
use iigy_core::cancel::Cancel;
use iigy_core::localization::AppLanguage;
use iigy_core::time::TimeSpan;
use iigy_core::{BoxFuture, CoreError, Result};
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::{assert_same, lines};

/// 記下呼叫的內容，格式同產生資料的程式。
struct Runner {
    result: ProcessResult,
    call: Mutex<String>,
}

impl ProcessRunner for Runner {
    fn run<'a>(
        &'a self,
        file_name: &'a str,
        arguments: &'a [&'a str],
        remove_environment_variables: &'a BTreeSet<&'a str>,
        timeout: TimeSpan,
        _cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ProcessResult>> {
        let removed: Vec<&str> = remove_environment_variables.iter().copied().collect();
        *self.call.lock() = format!("{file_name} {} -[{}] {}", arguments.join(" "), removed.join(","), timeout.ticks());
        Box::pin(std::future::ready(Ok(self.result.clone())))
    }
}

struct Store(Value);

impl CredentialStore for Store {
    fn read(&self, _target: &str) -> Result<Option<String>> {
        let text = |name: &str| self.0[name].as_str().map(str::to_owned);
        match (self.0["code"].as_i64(), text("message")) {
            (Some(code), message) => Err(CoreError::Os { code: code as i32, message: message.unwrap_or_default() }),
            (None, Some(message)) => Err(CoreError::InvalidOperation(message)),
            (None, None) => Ok(text("stored")),
        }
    }

    fn write(&self, _target: &str, _secret: &str) -> Result<()> {
        unreachable!("providers only read")
    }

    fn delete(&self, _target: &str) -> Result<()> {
        unreachable!("providers only read")
    }
}

#[tokio::test]
async fn 和dotnet版的結果相同() {
    let mut differences = Vec::new();
    for line in lines("token_providers") {
        let actual = if line["kind"] == "gh" { gh(&line).await } else { pat(&line).await };
        let expected = json!([line["call"], line["token"], line["source"], line["problem"]]);
        if actual != expected {
            differences.push(format!("{line}\n  Rust {actual}"));
        }
    }
    assert_same("token_providers", &differences);
}

fn language(line: &Value) -> LanguageSource {
    let language = if line["language"] == "English" { AppLanguage::English } else { AppLanguage::TraditionalChinese };
    Arc::new(move || language)
}

async fn gh(line: &Value) -> Value {
    let runner = Arc::new(Runner {
        result: ProcessResult {
            started: line["started"].as_bool().unwrap(),
            exit_code: line["exitCode"].as_i64().unwrap() as i32,
            standard_output: line["output"].as_str().unwrap().to_owned(),
            timed_out: line["timedOut"].as_bool().unwrap(),
        },
        call: Mutex::default(),
    });
    let variable = |name: &str| line[name].as_str().map(str::to_owned);
    let (gh, github) = (variable("gh"), variable("github"));
    let environment = Arc::new(move |name: &str| match name {
        "GH_TOKEN" => gh.clone(),
        "GITHUB_TOKEN" => github.clone(),
        _ => Some("unexpected".to_owned()),
    });
    let provider = GhCliTokenProvider::new(runner.clone(), line["ignore"].as_bool().unwrap(), environment)
        .with_language(language(line));
    let call = |result: Value| json!([*runner.call.lock(), result[0], result[1], result[2]]);
    call(result(&provider).await)
}

async fn pat(line: &Value) -> Value {
    let provider = PatTokenProvider::new(Arc::new(Store(line.clone()))).with_language(language(line));
    let result = result(&provider).await;
    json!([null, result[0], result[1], result[2]])
}

async fn result(provider: &dyn TokenProvider) -> Value {
    let result = provider.get_token(&Cancel::none()).await.unwrap();
    json!([result.token, format!("{:?}", result.source), result.problem])
}
