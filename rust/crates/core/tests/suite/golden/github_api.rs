//! 整條路徑：狀態碼、標頭、內容 → `ApiResult`。

use std::sync::Arc;

use iigy_core::cancel::Cancel;
use iigy_core::github::{
    ActionsWriter, ApiResult, GitHubApi, GitHubClient, HttpCacheEntry, HttpCacheStore, RateLimitSnapshot, RepoPage,
    error_classifier,
};
use iigy_core::logging::{ApiLog, SecretRedactor};
use iigy_core::models::{RepoCategory, RepoInfo, RunInfo};
use iigy_core::time::DateTimeOffset;
use iigy_test_support::{FakeHttp, ManualClock, Reply};
use serde_json::{Map, Value, json};

use super::{assert_same, decode_base64, lines};

const DEFAULT_STATUS: u16 = 200;

#[tokio::test]
async fn 每個欄位換成別的值時和dotnet版的結果相同() {
    compare("github_items").await;
}

#[tokio::test]
async fn 內容與標頭的各種組合和dotnet版的結果相同() {
    compare("github_responses").await;
}

#[tokio::test]
async fn 時間的寫法和dotnet版的結果相同() {
    const NAME: &str = "github_times";
    let mut differences = Vec::new();
    for case in lines(NAME) {
        let text = case["text"].as_str().unwrap();
        let actual = match case["kind"].as_str().unwrap() {
            "http" => error_classifier::parse_http_date(Some(text)),
            _ => api_time(text).await,
        };
        let ticks = actual.map(DateTimeOffset::utc_ticks);
        if ticks != case["ticks"].as_i64() {
            differences.push(format!("{case}\n   Rust {ticks:?}"));
        }
    }
    assert_same(NAME, &differences);
}

/// 解析時間的函式不公開，經過 job 的 started_at（格式不對時是 `None`）取得結果。
async fn api_time(text: &str) -> Option<DateTimeOffset> {
    let body = json!({ "jobs": [{ "id": 1, "name": "n", "status": "s", "started_at": text }] }).to_string();
    let api = api(DEFAULT_STATUS, &[], body.as_bytes());
    let jobs = api.get_jobs(None, &repo(), 1, &Cancel::none()).await.unwrap().value.unwrap();
    jobs[0].started_at
}

/// JSON 函式庫不同造成的差異，C# 版接受、Rust 版當成 JSON 格式錯誤；GitHub 的回應不會有這些內容。
fn is_stricter_json(case: &Value) -> bool {
    /// serde_json 把 `-0` 讀成小數，整數欄位因此不接受；.NET 當成 0。
    const NEGATIVE_ZERO: &str = r#"{"id":-0,"login":"a"}"#;
    /// 不認得的欄位，名稱不是合法的 UTF-8；.NET 照樣略過。
    const INVALID_NAME_PREFIX: &[u8] = br#"{"id":1,"login":"a","z"#;

    let invalid_name = |bytes: &str| {
        decode_base64(bytes).strip_prefix(INVALID_NAME_PREFIX).is_some_and(|rest| rest.first() != Some(&b'"'))
    };
    case["endpoint"] == "user"
        && case["status"].is_null()
        && (case["body"] == NEGATIVE_ZERO || case["bytes"].as_str().is_some_and(invalid_name))
}

async fn compare(name: &str) {
    let mut differences = Vec::new();
    for case in lines(name) {
        let actual = Value::Object(run_case(&case).await);
        let expected = match is_stricter_json(&case) {
            true => json!({ "outcome": "ParseError", "message": "JSON 格式錯誤" }),
            false => case["result"].clone(),
        };
        if actual != expected {
            differences.push(format!("{case}\n   Rust {actual}"));
        }
    }
    assert_same(name, &differences);
}

struct NoCache;

impl HttpCacheStore for NoCache {
    fn get(&self, _: &str) -> iigy_core::Result<Option<HttpCacheEntry>> {
        Ok(None)
    }
}

fn api(status: u16, headers: &[(String, String)], body: &[u8]) -> GitHubApi {
    let reply = headers.iter().fold(Reply::status(status).body(body), |reply, (name, value)| reply.header(name, value));
    let clock = ManualClock::new(DateTimeOffset::from_unix_seconds(0).unwrap());
    let log = Arc::new(ApiLog::new("", Arc::new(SecretRedactor::new()), clock.clone()));
    let http = FakeHttp::new(move |_| Ok(reply.clone()));
    GitHubApi::new(Arc::new(GitHubClient::new(http, Arc::new(NoCache), log, clock, "golden".to_owned())))
}

fn repo() -> RepoInfo {
    RepoInfo {
        id: 2001,
        full_name: "octo-org/sample-app".to_owned(),
        name: "sample-app".to_owned(),
        owner_id: 3001,
        owner_login: "octo-org".to_owned(),
        owner_type: "Organization".to_owned(),
        is_private: false,
        is_fork: false,
        is_archived: false,
        is_disabled: false,
        default_branch: "main".to_owned(),
        html_url: "https://github.com/octo-org/sample-app".to_owned(),
        pushed_at: None,
        category: RepoCategory::Organization,
    }
}

async fn run_case(case: &Value) -> Map<String, Value> {
    const TAIL_LINES: i32 = 5;
    let status = case["status"].as_u64().map_or(DEFAULT_STATUS, |status| u16::try_from(status).unwrap());
    let headers: Vec<(String, String)> = serde_json::from_value(case["headers"].clone()).unwrap_or_default();
    let body = match case["body"].as_str() {
        Some(body) => body.as_bytes().to_vec(),
        None => decode_base64(case["bytes"].as_str().unwrap()),
    };
    let api = api(status, &headers, &body);
    let repo = repo();
    let none = Cancel::none();
    match case["endpoint"].as_str().unwrap() {
        "user" => {
            let result = api.get_user(None, &none).await.unwrap();
            describe(result.map(|user| json!({ "UserId": user.user_id, "Login": user.login })))
        }
        "repos" => {
            let url = GitHubApi::repo_list_url(false, false);
            describe(api.get_repo_page(None, &url, &none).await.unwrap().map(|page| describe_repos(&page)))
        }
        "workflows" => {
            let result = api.get_workflows(None, &repo, &none).await.unwrap();
            describe_list(result, |item| {
                json!({
                    "RepoId": item.repo_id, "Id": item.id, "Name": item.name, "Path": item.path, "State": item.state,
                    "HtmlUrl": item.html_url,
                })
            })
        }
        "runs" => describe_list(api.get_runs(None, &repo, &none).await.unwrap(), describe_run),
        "run" => describe(api.get_run(None, &repo, 1, &none).await.unwrap().map(|run| describe_run(&run))),
        "pulls" => {
            let result = api.get_open_pull_requests(None, &repo, &none).await.unwrap();
            describe_list(result, |item| {
                json!({
                    "RepoId": item.repo_id, "Number": item.number, "HeadRepoId": item.head_repo_id,
                    "HeadRepoFullName": item.head_repo_full_name, "HeadRef": item.head_ref, "HeadSha": item.head_sha,
                    "HtmlUrl": item.html_url,
                })
            })
        }
        "jobs" => {
            let result = api.get_jobs(None, &repo, 1, &none).await.unwrap();
            describe_list(result, |item| {
                json!({
                    "Id": item.id, "Name": item.name, "Status": item.status, "Conclusion": item.conclusion,
                    "startedAt": ticks(item.started_at), "completedAt": ticks(item.completed_at),
                    "HtmlUrl": item.html_url,
                })
            })
        }
        "rate_limit" => describe(api.get_rate_limit(None, &none).await.unwrap().map(|quota| describe_quota(&quota))),
        "release" => {
            let result = api.get_latest_release(None, true, &none).await.unwrap();
            describe(result.map(|release| json!({ "TagName": release.tag_name, "HtmlUrl": release.html_url })))
        }
        "cancel" => describe(api.cancel_run(None, &repo, 1, &none).await.unwrap().map(|()| json!({}))),
        _ => {
            let (result, _) = api.get_job_log_tail(None, &repo, 1, TAIL_LINES, &none).await.unwrap();
            describe(result.map(|()| json!({})))
        }
    }
}

fn ticks(at: Option<DateTimeOffset>) -> Option<i64> {
    at.map(DateTimeOffset::utc_ticks)
}

fn describe_repos(page: &RepoPage) -> Value {
    page.repos
        .iter()
        .map(|repo| {
            json!({
                "Id": repo.id, "FullName": repo.full_name, "Name": repo.name, "OwnerId": repo.owner_id,
                "OwnerLogin": repo.owner_login, "OwnerType": repo.owner_type, "IsPrivate": repo.is_private,
                "IsFork": repo.is_fork, "IsArchived": repo.is_archived, "IsDisabled": repo.is_disabled,
                "DefaultBranch": repo.default_branch, "HtmlUrl": repo.html_url, "pushedAt": ticks(repo.pushed_at),
                "canPush": page.can_push[&repo.id],
            })
        })
        .collect()
}

fn describe_run(run: &RunInfo) -> Value {
    json!({
        "Id": run.id, "RepoId": run.repo_id, "WorkflowId": run.workflow_id, "WorkflowName": run.workflow_name,
        "Path": run.path, "RunNumber": run.run_number, "RunAttempt": run.run_attempt,
        "DisplayTitle": run.display_title, "Event": run.event, "Status": run.status, "Conclusion": run.conclusion,
        "HeadBranch": run.head_branch, "HeadSha": run.head_sha, "HeadRepoId": run.head_repo_id,
        "HeadRepoFullName": run.head_repo_full_name, "HeadRepoHtmlUrl": run.head_repo_html_url,
        "ActorId": run.actor_id, "ActorLogin": run.actor_login, "TriggeringActorLogin": run.triggering_actor_login,
        "PullRequestNumbers": run.pull_request_numbers, "runStartedAt": ticks(run.run_started_at),
        "createdAt": run.created_at.utc_ticks(), "updatedAt": run.updated_at.utc_ticks(), "HtmlUrl": run.html_url,
    })
}

fn describe_quota(quota: &RateLimitSnapshot) -> Value {
    json!({
        "Limit": quota.limit, "Remaining": quota.remaining, "Used": quota.used, "ResetEpoch": quota.reset_epoch,
        "Resource": quota.resource, "serverDate": ticks(quota.server_date),
    })
}

fn describe_list<T>(result: ApiResult<Vec<T>>, item: impl Fn(&T) -> Value) -> Map<String, Value> {
    describe(result.map(|list| list.iter().map(item).collect()))
}

/// 只留不是預設值的欄位，同產生器的寫法。
fn describe(result: ApiResult<Value>) -> Map<String, Value> {
    let flag = |value: bool| value.then_some(true);
    let message = result.message.map(|message| match message.starts_with("JSON 格式錯誤") {
        true => "JSON 格式錯誤".to_owned(),
        false => message,
    });
    let cache_entry = result.cache_entry.map(
        |entry| json!({ "Url": entry.url, "ETag": entry.etag, "NextUrl": entry.next_url, "ItemIds": entry.item_ids }),
    );
    let fields = json!({
        "outcome": format!("{:?}", result.outcome),
        "value": result.value,
        "statusCode": (result.status_code != i32::from(DEFAULT_STATUS)).then_some(result.status_code),
        "rateLimit": result.rate_limit.as_ref().map(describe_quota),
        "cacheEntry": cache_entry,
        "movedTo": result.moved_to.map(|url| url.to_string()),
        "limitKind": result.limit_kind.map(|kind| format!("{kind:?}")),
        "retryWait": result.retry_wait.map(|wait| wait.ticks()),
        "hasRetryAfter": flag(result.has_retry_after),
        "insufficientPermission": flag(result.insufficient_permission),
        "acceptedPermissions": result.accepted_permissions,
        "oauthScopes": result.oauth_scopes,
        "acceptedOauthScopes": result.accepted_oauth_scopes,
        "message": message,
        "pollInterval": result.poll_interval.map(|wait| wait.ticks()),
        "deprecated": flag(result.deprecated),
        "sso": result.sso,
        "writeRejected": result.write_rejected.map(|reason| format!("{reason:?}")),
        "notDispatched": flag(!result.dispatched),
    });
    let Value::Object(fields) = fields else { unreachable!("an object") };
    fields.into_iter().filter(|(_, value)| !value.is_null()).collect()
}
