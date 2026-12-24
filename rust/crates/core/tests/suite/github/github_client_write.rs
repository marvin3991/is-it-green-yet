//! GitHubClient 的寫入請求（第二階段 spec §3.2、§3.3）。

use iigy_core::CoreError;
use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::github::{ApiOutcome, ApiResult, RateLimitKind, WriteRejectReason};
use iigy_core::http::{Method, TransportError};
use iigy_core::time::TimeSpan;
use iigy_core::tuning;
use iigy_test_support::{FAKE_TOKEN, FakeHttp, Reply, fixture};

use super::{DATE, FakeCacheStore, Setup, TOKEN, USER_AGENT, cache_entry, hanging, hanging_body, json, status};

const CANCEL_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9002/cancel";

const CANCEL_URL: &str = "https://api.github.com/repos/octo-org/sample-app/actions/runs/9002/cancel";

const RERUN_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9004/rerun-failed-jobs";

const RERUN_URL: &str = "https://api.github.com/repos/octo-org/sample-app/actions/runs/9004/rerun-failed-jobs";

const FORCE_CANCEL_PATH: &str = "/repos/octo-org/sample-app/actions/runs/9002/force-cancel";

const FORCE_CANCEL_URL: &str = "https://api.github.com/repos/octo-org/sample-app/actions/runs/9002/force-cancel";

async fn post(setup: &Setup, path: &str) -> ApiResult<()> {
    setup.client.post(TOKEN, path, &Cancel::none()).await.unwrap()
}

#[tokio::test]
async fn POST帶必要header而且不帶If_None_Match() {
    // 快取裡有同一個網址的 ETag，寫入也不能查、不能帶。
    let cache = FakeCacheStore::with([cache_entry(CANCEL_URL, Some("W/\"abc123\""), None, None)]);
    let http = FakeHttp::new(|_| Ok(status(202, &[])));
    let setup = Setup::with_cache(http.clone(), cache.clone());

    let result = post(&setup, CANCEL_PATH).await;

    assert_eq!(ApiOutcome::Ok, result.outcome);
    let requests = http.requests();
    assert_eq!(1, requests.len());
    // 沒有內容與 Content-Length: 0 由傳輸層保證（http.rs：POST 一律沒有內容）。
    assert_eq!(Method::Post, requests[0].method);
    assert_eq!(CANCEL_URL, requests[0].url.to_string());
    assert_eq!(Some("application/vnd.github+json"), requests[0].header("Accept"));
    assert_eq!(Some(USER_AGENT), requests[0].header("User-Agent"));
    assert_eq!(Some("2026-03-10"), requests[0].header("X-GitHub-Api-Version"));
    assert_eq!(Some(format!("Bearer {FAKE_TOKEN}").as_str()), requests[0].header("Authorization"));
    assert_eq!(None, requests[0].header("If-None-Match"));
    assert!(cache.lookups().is_empty());
    assert_eq!(None, result.cache_entry);
}

#[tokio::test]
async fn 各種2xx都算受理() {
    for code in [200, 201, 202, 204] {
        // 回應 schema 是空物件，不解析內容：就算內容不是 JSON、甚至讀不完也算受理。
        let garbage = Setup::new(FakeHttp::new(move |_| Ok(Reply::status(code).body("<not json>"))));
        let endless = Setup::new(FakeHttp::with_async(move |_| Box::pin(async move { Ok(hanging_body(code, &[])) })));
        let (task, _) =
            endless.start(|client, cancel| async move { client.post(TOKEN, RERUN_PATH, &cancel).await }).await;
        assert!(task.is_finished());

        for result in [post(&garbage, RERUN_PATH).await, task.await.unwrap().unwrap()] {
            assert_eq!(ApiOutcome::Ok, result.outcome);
            assert!(result.is_success());
            assert_eq!(i32::from(code), result.status_code);
            assert_eq!(None, result.write_rejected);
            assert_eq!(None, result.value);
            assert_eq!(None, result.cache_entry);
            assert!(result.dispatched);
        }
    }
}

/// 只有轉址的 Location 才是「位置改變」；201 也可以帶 Location。
#[tokio::test]
async fn 受理的回應帶Location時api_log不寫箭頭() {
    let setup = Setup::new(FakeHttp::new(|_| Ok(super::redirect(201, "https://api.github.com/x"))));

    post(&setup, RERUN_PATH).await;

    assert!(!setup.api_log()[0].contains('→'));
}

#[tokio::test]
async fn 任何3xx都不跟隨() {
    for code in [301, 302, 307, 308] {
        let http = FakeHttp::new(move |_| {
            Ok(super::redirect(code, "https://api.github.com/repositories/2001/actions/runs/9004/rerun-failed-jobs"))
        });
        let setup = Setup::new(http.clone());

        let result = post(&setup, RERUN_PATH).await;

        assert_eq!(1, http.requests().len());
        assert_eq!(ApiOutcome::OtherError, result.outcome);
        assert_eq!(Some(WriteRejectReason::Moved), result.write_rejected);
        assert_eq!(i32::from(code), result.status_code);
        // moved_to 代表「跟隨過的 301」，引擎會依它多算一個請求；沒跟隨就不能填。
        assert_eq!(None, result.moved_to);
    }
}

#[tokio::test]
async fn 權限不足的403標成InsufficientPermission並帶需要的權限() {
    let setup = Setup::new(FakeHttp::new(|_| {
        let headers = [("X-Accepted-GitHub-Permissions", "actions=write"), ("x-ratelimit-remaining", "4000")];
        Ok(json(403, &fixture("error-not-accessible.json"), &headers))
    }));

    let result = post(&setup, CANCEL_PATH).await;

    assert_eq!(ApiOutcome::Forbidden, result.outcome);
    assert!(result.insufficient_permission);
    assert_eq!(Some(WriteRejectReason::InsufficientPermission), result.write_rejected);
    assert_eq!(403, result.status_code);
    assert_eq!(Some("Resource not accessible by personal access token"), result.message.as_deref());
    assert_eq!(Some("actions=write"), result.accepted_permissions.as_deref());
}

#[tokio::test]
async fn _409是狀態衝突() {
    let setup = Setup::new(FakeHttp::new(|_| {
        Ok(json(409, r#"{"message":"Cannot cancel a workflow run that is completed."}"#, &[]))
    }));

    let result = post(&setup, CANCEL_PATH).await;

    assert_eq!(ApiOutcome::OtherError, result.outcome);
    assert_eq!(Some(WriteRejectReason::Conflict), result.write_rejected);
    assert_eq!(409, result.status_code);
    assert_eq!(Some("Cannot cancel a workflow run that is completed."), result.message.as_deref());
}

#[tokio::test]
async fn _422是無法處理() {
    let setup =
        Setup::new(FakeHttp::new(|_| Ok(json(422, r#"{"message":"Unable to retry this workflow run."}"#, &[]))));

    let result = post(&setup, RERUN_PATH).await;

    assert_eq!(ApiOutcome::Unprocessable, result.outcome);
    assert_eq!(Some(WriteRejectReason::Unprocessable), result.write_rejected);
    assert_eq!(422, result.status_code);
    assert_eq!(Some("Unable to retry this workflow run."), result.message.as_deref());
}

#[tokio::test]
async fn _400與410不是版本錯誤() {
    for code in [400, 410] {
        let setup = Setup::new(FakeHttp::new(move |_| Ok(json(code, r#"{"message":"Bad request"}"#, &[]))));

        let result = post(&setup, RERUN_PATH).await;

        assert_eq!(ApiOutcome::OtherError, result.outcome);
        assert_eq!(Some(WriteRejectReason::Other), result.write_rejected);
        assert_eq!(Some("Bad request"), result.message.as_deref());
    }
}

#[tokio::test]
async fn 限流時回RateLimited與等待時間() {
    let setup = Setup::new(FakeHttp::new(|_| {
        let headers = [
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-limit", "5000"),
            ("x-ratelimit-reset", "1792807753"),
            ("Date", DATE),
        ];
        Ok(json(403, r#"{"message":"API rate limit exceeded"}"#, &headers))
    }));

    let result = post(&setup, CANCEL_PATH).await;

    assert_eq!(ApiOutcome::RateLimited, result.outcome);
    assert_eq!(Some(WriteRejectReason::RateLimited), result.write_rejected);
    assert_eq!(Some(RateLimitKind::Primary), result.limit_kind);
    // reset − Date = 100 秒，加上 RATE_LIMIT_RESET_MARGIN 5 秒。
    assert_eq!(Some(TimeSpan::from_secs(105)), result.retry_wait);
    assert_eq!(Some(0), result.rate_limit.unwrap().remaining);
}

#[tokio::test]
async fn 逾時回NetworkError而且Dispatched() {
    let setup = Setup::new(hanging());

    let (task, _) = setup.start(|client, cancel| async move { client.post(TOKEN, CANCEL_PATH, &cancel).await }).await;
    assert_eq!([tuning::HTTP_TIMEOUT], *setup.clock.delays());
    setup.clock.inner.advance(tuning::HTTP_TIMEOUT);
    let result = task.await.unwrap().unwrap();

    assert_eq!(ApiOutcome::NetworkError, result.outcome);
    assert!(result.dispatched);
    assert_eq!(None, result.write_rejected);
    assert_eq!(0, result.status_code);
    assert_eq!(1, setup.api_log().len());
}

#[tokio::test]
async fn 送出後呼叫端取消回NetworkError不丟例外() {
    let setup = Setup::new(hanging());

    let (task, cancellation) =
        setup.start(|client, cancel| async move { client.post(TOKEN, CANCEL_PATH, &cancel).await }).await;
    cancellation.cancel();
    let result = task.await.unwrap().unwrap();

    // 請求可能已經送到伺服器：引擎要當成「結果不確定」，不能當成沒送出（第二階段 spec §5.2）。
    assert_eq!(ApiOutcome::NetworkError, result.outcome);
    assert!(result.dispatched);
    assert_eq!(None, result.write_rejected);
    assert_eq!(Some("送出後被取消"), result.message.as_deref());
    let lines = setup.api_log();
    assert_eq!(1, lines.len());
    assert!(lines[0].contains(&format!("\tPOST\t{CANCEL_PATH}\t0\t")));
}

#[tokio::test]
async fn 讀取錯誤內容時被取消或逾時也回NetworkError而且Dispatched() {
    for by_timeout in [false, true] {
        let setup = Setup::new(FakeHttp::with_async(|_| Box::pin(async { Ok(hanging_body(409, &[])) })));

        let (task, cancellation) =
            setup.start(|client, cancel| async move { client.post(TOKEN, CANCEL_PATH, &cancel).await }).await;
        if by_timeout {
            setup.clock.inner.advance(tuning::HTTP_TIMEOUT);
        } else {
            cancellation.cancel();
        }
        let result = task.await.unwrap().unwrap();

        assert_eq!(ApiOutcome::NetworkError, result.outcome);
        assert!(result.dispatched);
        assert_eq!(409, result.status_code);
        let lines = setup.api_log();
        assert_eq!(1, lines.len());
        assert!(lines[0].contains(&format!("\tPOST\t{CANCEL_PATH}\t409\t")));
    }
}

#[tokio::test]
async fn 送出前呼叫端取消丟OperationCanceledException而且沒有請求() {
    let http = FakeHttp::new(|_| Ok(status(202, &[])));
    let setup = Setup::new(http.clone());
    let cancellation = CancellationToken::new();
    cancellation.cancel();

    let result = setup.client.post(TOKEN, CANCEL_PATH, &cancellation.into()).await;

    assert!(matches!(result, Err(CoreError::Cancelled)));
    assert!(http.requests().is_empty());
    // 請求沒有離開本機，api.log 也不記。
    assert!(setup.api_log().is_empty());
}

#[tokio::test]
async fn 連線失敗回NetworkError而且Dispatched() {
    let setup = Setup::new(FakeHttp::new(|_| Err(TransportError::new(format!("connection refused（{FAKE_TOKEN}）")))));

    let result = post(&setup, CANCEL_PATH).await;

    assert_eq!(ApiOutcome::NetworkError, result.outcome);
    assert!(result.dispatched);
    assert!(!result.message.unwrap().contains(FAKE_TOKEN));
}

#[tokio::test]
async fn 寫入只接受斜線開頭的路徑而且不送請求() {
    for path in [
        "",
        "  ",
        "repos/octo-org/sample-app/actions/runs/9002/cancel",
        "https://api.github.com/repos/octo-org/sample-app/actions/runs/9002/cancel",
    ] {
        let http = FakeHttp::new(|_| Ok(status(202, &[])));
        let setup = Setup::new(http.clone());

        let result = setup.client.post(TOKEN, path, &Cancel::none()).await;

        assert!(matches!(result, Err(CoreError::Argument(_))), "{path}");
        assert!(http.requests().is_empty());
    }
}

#[tokio::test]
async fn api_log的方法欄是POST而且沒有token() {
    let http = FakeHttp::new(|request| {
        Ok(match request.url.to_string().as_str() {
            CANCEL_URL => status(
                202,
                &[("x-ratelimit-resource", "core"), ("x-ratelimit-remaining", "4999"), ("x-ratelimit-limit", "5000")],
            ),
            RERUN_URL => {
                super::redirect(301, "https://api.github.com/repositories/2001/actions/runs/9004/rerun-failed-jobs")
            }
            FORCE_CANCEL_URL => json(409, r#"{"message":"Conflict"}"#, &[]),
            _ => return Err(TransportError::new(format!("connection refused, token {FAKE_TOKEN}"))),
        })
    });
    let setup = Setup::new(http.clone());

    for path in [CANCEL_PATH, RERUN_PATH, FORCE_CANCEL_PATH, "/repos/octo-org/sample-app/actions/runs/9002/rerun"] {
        post(&setup, path).await;
    }

    let lines = setup.api_log();
    let requests = http.requests();
    assert_eq!(requests.len(), lines.len());
    assert_eq!(4, lines.len());
    assert!(requests.iter().all(|request| request.method == Method::Post));
    assert!(lines.iter().all(|line| line.split('\t').nth(1) == Some("POST")));
    assert!(lines[0].contains(&format!("\t{CANCEL_PATH}\t202\tcore 4999/5000\t")));
    // 沒有跟隨，下一行就是下一個請求；新位置照樣記下來方便查原因。
    assert!(lines[1].contains(&format!("\t{RERUN_PATH}\t301\t")));
    assert!(lines[1].ends_with("\t→ /repositories/2001/actions/runs/9004/rerun-failed-jobs"));
    assert!(lines[2].contains(&format!("\t{FORCE_CANCEL_PATH}\t409\t")));
    assert!(lines[3].contains("\t/repos/octo-org/sample-app/actions/runs/9002/rerun\t0\t"));
    let content = lines.join("\n");
    assert!(!content.contains(FAKE_TOKEN));
    assert!(!content.contains("Bearer"));
}
