//! 假 GitHub 與假 token 自己的行為：引擎的測試都靠它們，錯了會讓測試靜靜地測不到東西。

use iigy_core::auth::TokenProvider;
use iigy_core::cancel::Cancel;
use iigy_core::http::{Headers, HttpRequest, HttpResponse, HttpTransport, Method, TransportError};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::uri::Uri;
use iigy_test_support::fake_github::{API_BASE, http_date};
use iigy_test_support::{FakeGitHub, FakeTokenProvider, ManualClock, fake_data, settle};
use serde_json::Value;

const RUNS_PATH: &str = "/repos/octo-org/sample-app/actions/runs?per_page=30";
const LIST_PATH: &str = "/user/repos?affiliation=owner,organization_member&per_page=1";

fn start() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO)
}

fn create() -> std::sync::Arc<FakeGitHub> {
    let github = FakeGitHub::new(ManualClock::new(start()));
    let main = github.add_repo(fake_data::repo(fake_data::REPO_ID, fake_data::REPO_NAME, Some(start())));
    main.runs.lock().push(fake_data::run(9001, 42, "in_progress", None, start()));
    github
}

fn request(method: Method, path: &str, headers: &[(&str, &str)]) -> HttpRequest {
    let headers = headers.iter().copied().collect::<Headers>();
    HttpRequest { method, url: Uri::parse(&format!("{API_BASE}{path}")).unwrap(), headers }
}

async fn get(github: &FakeGitHub, path: &str) -> Result<HttpResponse, TransportError> {
    github.send(request(Method::Get, path, &[])).await
}

async fn json(mut response: HttpResponse) -> Value {
    let mut body = Vec::new();
    while let Some(chunk) = response.body.chunk().await.unwrap() {
        body.extend(chunk);
    }
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn 內容沒變時回304而改過就回200() {
    let github = create();
    let first = get(&github, RUNS_PATH).await.unwrap();
    let etag = first.headers.get("ETag").unwrap().to_owned();
    assert_eq!(json(first).await["workflow_runs"][0]["status"], "in_progress");

    let conditional = || github.send(request(Method::Get, RUNS_PATH, &[("If-None-Match", &etag)]));
    assert_eq!(conditional().await.unwrap().status, 304);

    // 加進去之後還可以改同一個 run。
    let run = github.world(fake_data::REPO_NAME).runs.lock()[0].clone();
    fake_data::complete(&run, "success", start());
    assert_eq!(conditional().await.unwrap().status, 200);
    assert_eq!(github.responses().iter().map(|(_, status)| *status).collect::<Vec<_>>(), [200, 304, 200]);
}

#[tokio::test]
async fn 清單分頁與改名轉址() {
    let github = create();
    github.add_repo(fake_data::repo(2002, "octo-org/second", None));

    let page = get(&github, LIST_PATH).await.unwrap();
    let next = format!("<{API_BASE}{LIST_PATH}&page=2>; rel=\"next\"");
    assert_eq!(page.headers.get("Link"), Some(next.as_str()));
    let last = get(&github, &format!("{LIST_PATH}&page=2")).await.unwrap();
    assert_eq!(last.headers.get("Link"), None);
    assert_eq!(json(last).await[0]["id"], 2002);

    github.rename(fake_data::REPO_NAME, "octo-org/renamed");
    let moved = get(&github, RUNS_PATH).await.unwrap();
    assert_eq!(moved.status, 301);
    let location = format!("{API_BASE}/repos/octo-org/renamed/actions/runs?per_page=30");
    assert_eq!(moved.headers.get("Location"), Some(location.as_str()));
}

#[tokio::test]
async fn 覆寫只用指定的次數而且寫入不改run() {
    let github = create();
    github.override_times(RUNS_PATH, 1, |github, _| Ok(github.error(502, "Bad Gateway", &[("Retry-After", "7")])));

    let error = get(&github, RUNS_PATH).await.unwrap();
    assert_eq!((error.status, error.headers.get("Retry-After")), (502, Some("7")));
    assert_eq!(get(&github, RUNS_PATH).await.unwrap().status, 200);

    let cancel = "/repos/octo-org/sample-app/actions/runs/9001/cancel";
    assert_eq!(github.send(request(Method::Post, cancel, &[])).await.unwrap().status, 202);
    assert_eq!(get(&github, cancel).await.unwrap().status, 404);
    assert_eq!(github.posts(), [cancel]);

    github.set_network_down(true);
    assert!(get(&github, RUNS_PATH).await.is_err());
}

#[tokio::test]
async fn 擋住的請求等放行才有回應() {
    let github = create();
    let hold = github.hold_path(RUNS_PATH);
    let pending = tokio::spawn(github.send(request(Method::Get, RUNS_PATH, &[])));

    hold.seen().await;
    settle().await;
    assert!(!pending.is_finished());
    assert_eq!(get(&github, "/user").await.unwrap().status, 200);

    hold.release();
    assert_eq!(pending.await.unwrap().unwrap().status, 200);
}

#[tokio::test]
async fn token依排好的順序回傳() {
    let tokens = FakeTokenProvider::new();
    tokens.returns("first").returns_none();

    let cancel = Cancel::none();
    assert_eq!(tokens.get_token(&cancel).await.unwrap().token.as_deref(), Some("first"));
    assert_eq!(tokens.get_token(&cancel).await.unwrap().token, None);
    assert!(tokens.get_token(&cancel).await.is_err());
    assert_eq!(tokens.calls(), 3);
}

#[test]
fn http日期同dotnet的r格式() {
    assert_eq!(http_date(start()), "Sat, 24 Oct 2026 02:00:00 GMT");
    assert_eq!(
        http_date(DateTimeOffset::new((2028, 2, 29), (23, 59, 59), TimeSpan::ZERO)),
        "Tue, 29 Feb 2028 23:59:59 GMT"
    );
}
