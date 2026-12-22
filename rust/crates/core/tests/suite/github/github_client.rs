use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use iigy_core::CoreError;
use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::github::{ApiOutcome, ApiResult, RateLimitKind, RateLimitSnapshot, ResponseBody};
use iigy_core::http::{Method, TransportError};
use iigy_core::time::TimeSpan;
use iigy_core::tuning;
use iigy_core::uri::Uri;
use iigy_test_support::{FAKE_TOKEN, FakeHttp, Reply, fixture};
use serde::Deserialize;

use super::{
    DATE, FakeCacheStore, Setup, TOKEN, USER_AGENT, cache_entry, hanging, hanging_body, json, now, redirect, status,
};

const RUNS_PATH: &str = "/repos/octo-org/sample-app/actions/runs?per_page=30";

const RUNS_URL: &str = "https://api.github.com/repos/octo-org/sample-app/actions/runs?per_page=30";

const USER_URL: &str = "https://api.github.com/user";

const JOB_LOG_URL: &str = "https://api.github.com/repos/octo-org/sample-app/actions/jobs/7002/logs";

const SIGNED_URL: &str =
    "https://pipelines.actions.githubusercontent.com/logs/7002?sig=FAKESIGNATURE&se=2026-10-24T02%3A08%3A33Z";

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Item {
    id: i64,
}

impl ResponseBody for Item {}

type Items = Vec<Item>;

fn ids(items: &Items) -> Vec<i64> {
    items.iter().map(|item| item.id).collect()
}

fn ok() -> Reply {
    json(200, r#"{"id":1}"#, &[])
}

async fn get_item(setup: &Setup, url: &str) -> ApiResult<Item> {
    setup.client.get(TOKEN, url, None, true, &Cancel::none()).await.unwrap()
}

async fn get_items(setup: &Setup, url: &str) -> ApiResult<Items> {
    setup.client.get(TOKEN, url, Some(&ids), true, &Cancel::none()).await.unwrap()
}

async fn log_tail(setup: &Setup, tail_lines: i32) -> (ApiResult<()>, Vec<String>) {
    setup.client.download_job_log_tail(TOKEN, "octo-org/sample-app", 7002, tail_lines, &Cancel::none()).await.unwrap()
}

#[tokio::test]
async fn 帶必要header() {
    let http = FakeHttp::new(|_| Ok(ok()));
    let setup = Setup::new(http.clone());

    let result = get_item(&setup, "/user").await;

    assert_eq!(ApiOutcome::Ok, result.outcome);
    let requests = http.requests();
    assert_eq!(1, requests.len());
    assert_eq!(Method::Get, requests[0].method);
    assert_eq!(USER_URL, requests[0].url.to_string());
    assert_eq!(Some("application/vnd.github+json"), requests[0].header("Accept"));
    assert_eq!(Some(USER_AGENT), requests[0].header("User-Agent"));
    assert_eq!(Some("2026-03-10"), requests[0].header("X-GitHub-Api-Version"));
    assert_eq!(Some(format!("Bearer {FAKE_TOKEN}").as_str()), requests[0].header("Authorization"));
}

#[tokio::test]
async fn 只對api主機帶Authorization() {
    for (url, expect_authorization) in [
        ("https://api.github.com/user", true),
        ("https://API.GitHub.com/user", true),
        ("https://api.github.com.example.test/user", false),
        ("https://example.test/api.github.com/user", false),
        ("https://uploads.github.com/user", false),
        ("https://api.github.com:8443/user", false),
    ] {
        let http = FakeHttp::new(|_| Ok(ok()));
        let setup = Setup::new(http.clone());

        get_item(&setup, url).await;

        let requests = http.requests();
        assert_eq!(1, requests.len());
        assert_eq!(expect_authorization, requests[0].header("Authorization").is_some(), "{url}");
        // 其他共通標頭不分主機都帶（Global Constraints）。
        assert_eq!(Some("application/vnd.github+json"), requests[0].header("Accept"));
        assert_eq!(Some(USER_AGENT), requests[0].header("User-Agent"));
        assert_eq!(Some("2026-03-10"), requests[0].header("X-GitHub-Api-Version"));
    }
}

#[tokio::test]
async fn 沒有token時不帶Authorization() {
    for token in [None, Some(""), Some("  ")] {
        let http = FakeHttp::new(|_| Ok(ok()));
        let setup = Setup::new(http.clone());

        setup.client.get::<Item>(token, "/user", None, true, &Cancel::none()).await.unwrap();

        assert_eq!(None, http.requests()[0].header("Authorization"));
    }
}

#[tokio::test]
async fn 有ETag時帶If_None_Match() {
    let cache = FakeCacheStore::with([cache_entry(RUNS_URL, Some("W/\"abc123\""), None, Some(&[9001]))]);
    let http = FakeHttp::new(|_| Ok(status(304, &[])));
    let setup = Setup::with_cache(http.clone(), cache.clone());

    get_item(&setup, RUNS_PATH).await;

    // 相對路徑一律以完整網址當快取鍵；存下什麼就送什麼，不改寫。
    assert_eq!([RUNS_URL], *cache.lookups());
    assert_eq!(Some("W/\"abc123\""), http.requests()[0].header("If-None-Match"));
}

#[tokio::test]
async fn 不帶條件或快取沒有ETag時不送If_None_Match() {
    let cache = FakeCacheStore::with([
        cache_entry(RUNS_URL, Some("W/\"abc123\""), None, None),
        cache_entry(USER_URL, None, None, None),
    ]);
    let http = FakeHttp::new(|_| Ok(ok()));
    let setup = Setup::with_cache(http.clone(), cache.clone());

    setup.client.get::<Item>(TOKEN, RUNS_PATH, None, false, &Cancel::none()).await.unwrap();
    get_item(&setup, "/user").await;

    let requests = http.requests();
    assert_eq!(2, requests.len());
    assert!(requests.iter().all(|request| request.header("If-None-Match").is_none()));
    // 不帶條件時連快取都不查。
    assert_eq!([USER_URL], *cache.lookups());
}

#[tokio::test]
async fn 快取的ETag是空白時不送If_None_Match() {
    let cache = FakeCacheStore::with([cache_entry(USER_URL, Some(" "), None, None)]);
    let http = FakeHttp::new(|_| Ok(ok()));
    let setup = Setup::with_cache(http.clone(), cache);

    get_item(&setup, "/user").await;

    assert_eq!(None, http.requests()[0].header("If-None-Match"));
}

#[tokio::test]
async fn _304回NotModified並帶原快取項() {
    let cached = cache_entry(
        RUNS_URL,
        Some("W/\"abc123\""),
        Some("https://api.github.com/repos/octo-org/sample-app/actions/runs?per_page=30&page=2"),
        Some(&[9001, 9002]),
    );
    // 304 不保證帶 Link，這裡故意不帶。
    let http = FakeHttp::new(|_| Ok(status(304, &[("ETag", "W/\"abc123\"")])));
    let setup = Setup::with_cache(http, FakeCacheStore::with([cached.clone()]));

    let result = get_item(&setup, RUNS_PATH).await;

    assert_eq!(ApiOutcome::NotModified, result.outcome);
    assert!(result.is_success());
    assert_eq!(304, result.status_code);
    assert_eq!(Some(cached), result.cache_entry);
    assert_eq!(None, result.value);
}

#[tokio::test]
async fn _200回新的快取項含next與ids() {
    const PAGE1: &str = "https://api.github.com/user/repos?affiliation=owner,organization_member&per_page=100";
    const PAGE2: &str = "https://api.github.com/user/repos?affiliation=owner,organization_member&per_page=100&page=2";
    let http = FakeHttp::new(|_| {
        let link = format!("<{PAGE2}>; rel=\"next\", <{PAGE1}&page=3>; rel=\"last\"");
        Ok(json(200, r#"[{"id":2001},{"id":2002}]"#, &[("ETag", "W/\"page1v2\""), ("Link", &link)]))
    });
    let cache = FakeCacheStore::with([cache_entry(PAGE1, Some("W/\"page1v1\""), None, Some(&[2001]))]);
    let setup = Setup::with_cache(http, cache);

    let result = get_items(&setup, "/user/repos?affiliation=owner,organization_member&per_page=100").await;

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!([2001, 2002], *ids(&result.value.unwrap()));
    assert_eq!(Some(cache_entry(PAGE1, Some("W/\"page1v2\""), Some(PAGE2), Some(&[2001, 2002]))), result.cache_entry);
}

#[tokio::test]
async fn _200沒有ETag與Link時快取項只有網址() {
    let setup = Setup::new(FakeHttp::new(|_| Ok(ok())));

    let result = get_item(&setup, "/user").await;

    assert_eq!(Some(cache_entry(USER_URL, None, None, None)), result.cache_entry);
}

#[tokio::test]
async fn 完整網址照原樣當快取鍵() {
    const NEXT: &str = "https://api.github.com/user/repos?affiliation=owner,organization_member&per_page=100&page=2";
    let cache = FakeCacheStore::with([]);
    let http = FakeHttp::new(|_| Ok(json(200, "[]", &[("ETag", "\"p2\"")])));
    let setup = Setup::with_cache(http.clone(), cache.clone());

    let result = get_items(&setup, NEXT).await;

    assert_eq!([NEXT], *cache.lookups());
    assert_eq!(NEXT, result.cache_entry.unwrap().url);
    assert_eq!(NEXT, http.requests()[0].url.to_string());
}

/// 對 [`RUNS_URL`] 回轉址，其他網址回 `other`。
fn runs_redirected(status: u16, location: &'static str, other: Reply) -> Arc<FakeHttp> {
    FakeHttp::new(move |request| {
        Ok(if request.url.to_string() == RUNS_URL { redirect(status, location) } else { other.clone() })
    })
}

#[tokio::test]
async fn _301照Location重送一次並回報MovedTo() {
    const MOVED: &str = "https://api.github.com/repositories/2001/actions/runs?per_page=30";
    let http = runs_redirected(301, MOVED, json(200, r#"[{"id":9001}]"#, &[("ETag", "W/\"moved\"")]));
    let setup = Setup::new(http.clone());

    let result = get_items(&setup, RUNS_PATH).await;

    assert_eq!(ApiOutcome::Ok, result.outcome);
    let requests = http.requests();
    assert_eq!(2, requests.len());
    assert_eq!(MOVED, requests[1].url.to_string());
    assert_eq!(Some(format!("Bearer {FAKE_TOKEN}").as_str()), requests[1].header("Authorization"));
    assert_eq!(Uri::parse(MOVED), result.moved_to);
    // 不把 Location 存成之後的輪詢網址：快取鍵仍是原本的網址。
    let entry = result.cache_entry.unwrap();
    assert_eq!(RUNS_URL, entry.url);
    assert_eq!(Some("W/\"moved\""), entry.etag.as_deref());
}

#[tokio::test]
async fn _301跟隨時沿用If_None_Match且304回原快取項() {
    const MOVED: &str = "https://api.github.com/repositories/2001/actions/runs?per_page=30";
    let cached = cache_entry(RUNS_URL, Some("W/\"abc123\""), None, Some(&[9001]));
    let http = runs_redirected(301, MOVED, status(304, &[]));
    let setup = Setup::with_cache(http.clone(), FakeCacheStore::with([cached.clone()]));

    let result = get_items(&setup, RUNS_PATH).await;

    assert_eq!(ApiOutcome::NotModified, result.outcome);
    assert_eq!(Some(cached), result.cache_entry);
    assert_eq!(Uri::parse(MOVED), result.moved_to);
    let requests = http.requests();
    assert_eq!(2, requests.len());
    assert!(requests.iter().all(|request| request.header("If-None-Match") == Some("W/\"abc123\"")));
}

#[tokio::test]
async fn 其他轉址照樣跟隨但不回報MovedTo() {
    for code in [302, 307, 308] {
        let http = runs_redirected(
            code,
            "https://api.github.com/repos/octo-org/sample-app/actions/runs?per_page=30&x=1",
            json(200, "[]", &[]),
        );
        let setup = Setup::new(http.clone());

        let result = get_items(&setup, RUNS_PATH).await;

        assert_eq!(ApiOutcome::Ok, result.outcome);
        assert_eq!(2, http.requests().len());
        assert_eq!(None, result.moved_to);
    }
}

#[tokio::test]
async fn 相對的Location依請求網址解析() {
    let http = runs_redirected(301, "/repositories/2001/actions/runs?per_page=30", json(200, "[]", &[]));
    let setup = Setup::new(http.clone());

    let result = get_items(&setup, RUNS_PATH).await;

    let expected = "https://api.github.com/repositories/2001/actions/runs?per_page=30";
    assert_eq!(expected, http.requests()[1].url.to_string());
    assert_eq!(Uri::parse(expected), result.moved_to);
}

#[tokio::test]
async fn 轉到其他主機不帶Authorization() {
    let cache = FakeCacheStore::with([cache_entry(RUNS_URL, Some("W/\"abc123\""), None, None)]);
    let http = runs_redirected(307, "https://objects.example.test/runs/9001?token=FAKESIGNATURE", json(200, "[]", &[]));
    let setup = Setup::with_cache(http.clone(), cache);

    let result = get_items(&setup, RUNS_PATH).await;

    assert_eq!(ApiOutcome::Ok, result.outcome);
    let requests = http.requests();
    assert_eq!(2, requests.len());
    assert_eq!(Some(format!("Bearer {FAKE_TOKEN}").as_str()), requests[0].header("Authorization"));
    assert_eq!(None, requests[1].header("Authorization"));
    // ETag 屬於 api.github.com 的資源，也不送給其他主機。
    assert_eq!(None, requests[1].header("If-None-Match"));
}

#[tokio::test]
async fn 從其他主機轉回api主機時重新帶Authorization() {
    let http = FakeHttp::new(|request| {
        Ok(match request.url.to_string().as_str() {
            RUNS_URL => redirect(302, "https://objects.example.test/hop"),
            "https://objects.example.test/hop" => {
                redirect(302, "https://api.github.com/repositories/2001/actions/runs")
            }
            _ => json(200, "[]", &[]),
        })
    });
    let setup = Setup::new(http.clone());

    get_items(&setup, RUNS_PATH).await;

    let requests = http.requests();
    assert_eq!(3, requests.len());
    assert_eq!(None, requests[1].header("Authorization"));
    assert_eq!(Some(format!("Bearer {FAKE_TOKEN}").as_str()), requests[2].header("Authorization"));
}

/// 前 `redirects` 個請求都回轉址，之後回 200。
fn redirect_chain(redirects: usize) -> Arc<FakeHttp> {
    let count = AtomicUsize::new(0);
    FakeHttp::new(move |_| {
        let number = count.fetch_add(1, Ordering::Relaxed) + 1;
        Ok(if number <= redirects { redirect(302, &format!("https://api.github.com/hop/{number}")) } else { ok() })
    })
}

#[tokio::test]
async fn 超過3次轉址回RedirectError() {
    let http = redirect_chain(usize::MAX);
    let setup = Setup::new(http.clone());

    let result = get_item(&setup, "/user").await;

    assert_eq!(ApiOutcome::RedirectError, result.outcome);
    assert!(!result.is_success());
    assert_eq!(1 + tuning::MAX_REDIRECTS as usize, http.requests().len());
    assert_eq!(None, result.cache_entry);
}

#[tokio::test]
async fn 剛好3次轉址仍然成功() {
    let http = redirect_chain(tuning::MAX_REDIRECTS as usize);
    let setup = Setup::new(http.clone());

    let result = get_item(&setup, "/user").await;

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!(1 + tuning::MAX_REDIRECTS as usize, http.requests().len());
}

#[tokio::test]
async fn HTTPS轉HTTP回RedirectError() {
    for location in
        ["http://api.github.com/user", "http://objects.example.test/log?sig=FAKESIGNATURE", "ftp://api.github.com/user"]
    {
        let http = FakeHttp::new(move |_| Ok(redirect(302, location)));
        let setup = Setup::new(http.clone());

        let result = get_item(&setup, "/user").await;

        assert_eq!(ApiOutcome::RedirectError, result.outcome);
        assert_eq!(1, http.requests().len());
        assert!(!result.message.unwrap().contains("FAKESIGNATURE"));
    }
}

#[tokio::test]
async fn 轉址沒有Location回RedirectError() {
    // 空白的 Location 和沒有一樣，不能解析成「轉回自己」。
    for headers in [&[][..], &[("Location", "")], &[("Location", "  ")]] {
        let http = FakeHttp::new(move |_| Ok(status(302, headers)));
        let setup = Setup::new(http.clone());

        let result = get_item(&setup, "/user").await;

        assert_eq!(ApiOutcome::RedirectError, result.outcome);
        assert_eq!(1, http.requests().len());
    }
}

#[tokio::test]
async fn 不是HTTPS的網址不送出請求() {
    for url in ["http://api.github.com/user", "ftp://api.github.com/user", "user", "https://"] {
        let http = FakeHttp::new(|_| Ok(ok()));
        let setup = Setup::new(http.clone());

        let result = get_item(&setup, url).await;

        assert_eq!(ApiOutcome::OtherError, result.outcome, "{url}");
        assert!(!result.dispatched);
        assert!(http.requests().is_empty());
    }
}

#[tokio::test]
async fn 網址不可為空() {
    for url in ["", "   "] {
        let setup = Setup::new(FakeHttp::new(|_| Ok(ok())));

        let result = setup.client.get::<Item>(TOKEN, url, None, true, &Cancel::none()).await;

        assert!(matches!(result, Err(CoreError::Argument(_))));
    }
}

#[tokio::test]
async fn _204回空清單() {
    for (code, body) in [(204, ""), (200, ""), (200, "  \r\n ")] {
        let setup = Setup::new(FakeHttp::new(move |_| Ok(json(code, body, &[]))));

        let list = get_items(&setup, RUNS_PATH).await;

        assert_eq!(ApiOutcome::Ok, list.outcome);
        assert_eq!(Some(vec![]), list.value);
        assert_eq!(Some(cache_entry(RUNS_URL, None, None, Some(&[]))), list.cache_entry);
    }
}

#[tokio::test]
async fn 單一物件遇到空body回ParseError() {
    let setup = Setup::new(FakeHttp::new(|_| Ok(status(204, &[]))));

    let result = get_item(&setup, "/user").await;

    assert_eq!(ApiOutcome::ParseError, result.outcome);
    assert_eq!(None, result.cache_entry);
}

#[tokio::test]
async fn JSON格式錯誤回ParseError且不帶快取項() {
    for body in ["{", r#"{"id":"not a number"}"#, "null", "[\"x\",2]", "<html>oops</html>"] {
        let setup = Setup::new(FakeHttp::new(move |_| Ok(json(200, body, &[("ETag", "W/\"broken\"")]))));

        let result = get_item(&setup, "/user").await;

        assert_eq!(ApiOutcome::ParseError, result.outcome, "{body}");
        assert_eq!(200, result.status_code);
        // JSON 錯誤時丟棄回應、不更新 ETag（spec §15）。
        assert_eq!(None, result.cache_entry);
        assert_eq!(None, result.value);
        // 訊息會進 error.log，不可以帶回應裡的值。
        assert!(!result.message.unwrap().contains("not a number"));
    }
}

#[tokio::test]
async fn 逾時回NetworkError() {
    let setup = Setup::new(hanging());

    let (task, _) = setup
        .start(|client, cancel| async move { client.get::<Item>(TOKEN, "/user", None, true, &cancel).await })
        .await;
    assert_eq!([tuning::HTTP_TIMEOUT], *setup.clock.delays());
    setup.clock.inner.advance(tuning::HTTP_TIMEOUT);
    let result = task.await.unwrap().unwrap();

    assert_eq!(ApiOutcome::NetworkError, result.outcome);
    assert_eq!(0, result.status_code);
    assert_eq!(Some("逾時（30 秒）"), result.message.as_deref());
    // 逾時也是一個請求一行（spec §14.4）。
    let lines = setup.api_log();
    assert_eq!(1, lines.len());
    assert!(lines[0].ends_with("\t/user\t0\t-\t30000ms"), "{}", lines[0]);
}

#[tokio::test]
async fn 還沒到期時不算逾時() {
    let setup = Setup::new(hanging());
    let (task, cancellation) = setup
        .start(|client, cancel| async move { client.get::<Item>(TOKEN, "/user", None, true, &cancel).await })
        .await;

    setup.clock.inner.advance(tuning::HTTP_TIMEOUT - TimeSpan::from_ticks(1));
    iigy_test_support::settle().await;

    assert!(!task.is_finished());
    cancellation.cancel();
    assert!(matches!(task.await.unwrap(), Err(CoreError::Cancelled)));
}

#[tokio::test]
async fn 讀取body時逾時也回NetworkError() {
    let setup = Setup::new(FakeHttp::with_async(|_| Box::pin(async { Ok(hanging_body(200, &[])) })));

    let (task, _) = setup
        .start(|client, cancel| async move { client.get::<Item>(TOKEN, "/user", None, true, &cancel).await })
        .await;
    setup.clock.inner.advance(tuning::HTTP_TIMEOUT);
    let result = task.await.unwrap().unwrap();

    assert_eq!(ApiOutcome::NetworkError, result.outcome);
    assert_eq!(200, result.status_code);
    // 標頭與內容共用同一個期限。
    assert_eq!([tuning::HTTP_TIMEOUT], *setup.clock.delays());
    assert_eq!(1, setup.api_log().len());
}

#[tokio::test]
async fn 連線失敗回NetworkError() {
    let http = FakeHttp::new(|request| {
        Err(if request.url.path() == "/user" {
            TransportError::new(format!("No such host（{FAKE_TOKEN}）"))
        } else {
            TransportError::new("NameResolutionError")
        })
    });
    let setup = Setup::new(http);

    let unknown = get_item(&setup, "/user").await;
    let dns = get_item(&setup, RUNS_PATH).await;

    assert_eq!(ApiOutcome::NetworkError, unknown.outcome);
    assert_eq!(ApiOutcome::NetworkError, dns.outcome);
    // 傳輸層的訊息可能帶任何東西，不原樣放進結果；像分類名稱的才寫出來。
    assert_eq!(Some("連線失敗（Unknown）"), unknown.message.as_deref());
    assert_eq!(Some("連線失敗（NameResolutionError）"), dns.message.as_deref());
}

#[tokio::test]
async fn 讀取body時斷線回NetworkError() {
    let reply = json(200, r#"[{"id":1}"#, &[("ETag", "\"x\"")]).then_fails("ResponseEnded");
    let setup = Setup::new(FakeHttp::new(move |_| Ok(reply.clone())));

    let result = get_items(&setup, RUNS_PATH).await;

    assert_eq!(ApiOutcome::NetworkError, result.outcome);
    assert_eq!(200, result.status_code);
    assert_eq!(Some("連線失敗（ResponseEnded）"), result.message.as_deref());
    assert_eq!(None, result.cache_entry);
    assert_eq!(1, setup.api_log().len());
}

#[tokio::test]
async fn log下載到一半斷線回NetworkError而且不回部分內容() {
    let setup = Setup::new(job_log(Reply::status(200).body("a\nb\n").then_fails("ResponseEnded")));

    let (result, lines) = log_tail(&setup, 200).await;

    assert_eq!(ApiOutcome::NetworkError, result.outcome);
    assert_eq!(200, result.status_code);
    assert_eq!(Some("連線中斷"), result.message.as_deref());
    assert!(lines.is_empty());
    assert_eq!(2, setup.api_log().len());
}

#[tokio::test]
async fn 呼叫端取消時丟出OperationCanceledException() {
    let setup = Setup::new(hanging());

    let (task, cancellation) = setup
        .start(|client, cancel| async move { client.get::<Item>(TOKEN, "/user", None, true, &cancel).await })
        .await;
    cancellation.cancel();

    assert!(matches!(task.await.unwrap(), Err(CoreError::Cancelled)));
}

#[tokio::test]
async fn 呼叫端取消時仍寫一行api_log再丟出例外() {
    let setup = Setup::new(hanging());

    let (task, cancellation) = setup
        .start(|client, cancel| async move { client.get::<Item>(TOKEN, "/user", None, true, &cancel).await })
        .await;
    cancellation.cancel();

    assert!(matches!(task.await.unwrap(), Err(CoreError::Cancelled)));
    // 請求已經送出：沒有回應也照樣記一行，狀態碼記 0（spec §14.4 一個請求一行）。
    let lines = setup.api_log();
    assert_eq!(1, lines.len());
    assert!(lines[0].contains("\t/user\t0\t"));
}

#[tokio::test]
async fn 送出前已經取消時不送請求也不記錄() {
    let http = FakeHttp::new(|_| Ok(ok()));
    let setup = Setup::new(http.clone());
    let (task, cancellation) = setup.start(|_, cancel| async move { cancel }).await;
    cancellation.cancel();
    let cancel = task.await.unwrap();

    let result = setup.client.get::<Item>(TOKEN, "/user", None, true, &cancel).await;

    assert!(matches!(result, Err(CoreError::Cancelled)));
    assert!(http.requests().is_empty());
    assert!(setup.api_log().is_empty());
}

#[tokio::test]
async fn 讀取body時呼叫端取消也寫一行api_log() {
    let setup = Setup::new(FakeHttp::with_async(|_| {
        Box::pin(async { Ok(hanging_body(200, &[("x-ratelimit-resource", "core")])) })
    }));

    let (task, cancellation) = setup
        .start(|client, cancel| async move { client.get::<Item>(TOKEN, "/user", None, true, &cancel).await })
        .await;
    cancellation.cancel();

    assert!(matches!(task.await.unwrap(), Err(CoreError::Cancelled)));
    let lines = setup.api_log();
    assert_eq!(1, lines.len());
    assert!(lines[0].contains("\t/user\t200\tcore\t"));
}

/// 回應到的同時被取消、內容已經在緩衝區：不能因為「讀得到」就當成沒有取消。
#[tokio::test]
async fn 內容已經到了才取消時讀取也算取消() {
    let cancellation = CancellationToken::new();
    let http = {
        let cancellation = cancellation.clone();
        FakeHttp::new(move |_| {
            cancellation.cancel();
            Ok(ok())
        })
    };
    let setup = Setup::new(http);

    let result = setup.client.get::<Item>(TOKEN, "/user", None, true, &cancellation.into()).await;

    assert!(matches!(result, Err(CoreError::Cancelled)));
    let lines = setup.api_log();
    assert_eq!(1, lines.len());
    assert!(lines[0].contains("\t/user\t200\t"));
}

#[tokio::test]
async fn log下載中途取消時每個請求仍各寫一行api_log() {
    let http = FakeHttp::with_async(|request| {
        Box::pin(async move {
            Ok(if request.url.to_string() == JOB_LOG_URL {
                redirect(302, SIGNED_URL).into_response()
            } else {
                hanging_body(200, &[])
            })
        })
    });
    let setup = Setup::new(http.clone());

    let (task, cancellation) = setup
        .start(|client, cancel| async move {
            client.download_job_log_tail(TOKEN, "octo-org/sample-app", 7002, 200, &cancel).await
        })
        .await;
    cancellation.cancel();

    assert!(matches!(task.await.unwrap(), Err(CoreError::Cancelled)));
    let lines = setup.api_log();
    assert_eq!(http.requests().len(), lines.len());
    assert_eq!(2, lines.len());
    assert!(lines[0].ends_with("\t→ pipelines.actions.githubusercontent.com/logs/7002?***"));
    assert!(lines[1].contains("\tpipelines.actions.githubusercontent.com/logs/7002?***\t200\t"));
    assert!(!lines.join("\n").contains("FAKESIGNATURE"));
}

#[tokio::test]
async fn handler丟出非預期例外時仍寫一行api_log再原樣丟出() {
    let setup = Setup::new(FakeHttp::new(|_| panic!("handler 狀態錯誤")));

    // 不屬於連線層錯誤的 panic 不改成 NetworkError，照樣往外傳。
    let result = setup.client.get::<Item>(TOKEN, "/user", None, true, &Cancel::none()).await;

    assert!(matches!(result, Err(CoreError::Panic(message)) if message.contains("handler 狀態錯誤")));
    let lines = setup.api_log();
    assert_eq!(1, lines.len());
    assert!(lines[0].contains("\t/user\t0\t"));
}

#[tokio::test]
async fn 解析額度header與Date() {
    let setup = Setup::new(FakeHttp::new(|_| {
        Ok(json(
            200,
            r#"{"id":1}"#,
            &[
                ("x-ratelimit-limit", "5000"),
                ("x-ratelimit-remaining", "4870"),
                ("x-ratelimit-used", "130"),
                ("x-ratelimit-reset", "1792809000"),
                ("x-ratelimit-resource", "core"),
                ("Date", DATE),
            ],
        ))
    }));

    let result = get_item(&setup, "/user").await;

    assert_eq!(
        Some(RateLimitSnapshot {
            limit: Some(5000),
            remaining: Some(4870),
            used: Some(130),
            reset_epoch: Some(1_792_809_000),
            resource: Some("core".to_owned()),
            server_date: Some(now()),
        }),
        result.rate_limit
    );
}

#[tokio::test]
async fn 額度header缺值或格式錯誤時該欄為null() {
    let partial = Setup::new(FakeHttp::new(|_| {
        let headers =
            [("x-ratelimit-limit", "lots"), ("x-ratelimit-remaining", "12"), ("x-ratelimit-resource", "search")];
        Ok(json(200, r#"{"id":1}"#, &headers))
    }));
    let missing = Setup::new(FakeHttp::new(|_| Ok(ok())));

    assert_eq!(
        Some(RateLimitSnapshot {
            limit: None,
            remaining: Some(12),
            used: None,
            reset_epoch: None,
            resource: Some("search".to_owned()),
            server_date: None,
        }),
        get_item(&partial, "/user").await.rate_limit
    );
    assert_eq!(None, get_item(&missing, "/user").await.rate_limit);
}

#[tokio::test]
async fn Deprecation標記() {
    for (header, value, expected) in [
        ("Deprecation", "@1793000000", true),
        ("Sunset", "Fri, 10 Mar 2028 00:00:00 GMT", true),
        ("X-Other", "1", false),
    ] {
        let setup = Setup::new(FakeHttp::new(move |_| Ok(json(200, r#"{"id":1}"#, &[(header, value)]))));

        assert_eq!(expected, get_item(&setup, "/user").await.deprecated, "{header}");
    }
}

#[tokio::test]
async fn 解析poll_interval與SSO與權限header() {
    let setup = Setup::new(FakeHttp::new(|_| {
        Ok(json(
            200,
            r#"{"id":1}"#,
            &[
                ("x-poll-interval", "60"),
                ("X-GitHub-SSO", "partial-results; organizations=3001"),
                ("X-OAuth-Scopes", "repo, read:org"),
                ("X-Accepted-OAuth-Scopes", "repo"),
                ("X-Accepted-GitHub-Permissions", "actions=read"),
            ],
        ))
    }));

    let result = get_item(&setup, "/user").await;

    assert_eq!(Some(TimeSpan::from_secs(60)), result.poll_interval);
    assert_eq!(Some("partial-results; organizations=3001"), result.sso.as_deref());
    assert_eq!(Some("repo, read:org"), result.oauth_scopes.as_deref());
    assert_eq!(Some("repo"), result.accepted_oauth_scopes.as_deref());
    assert_eq!(Some("actions=read"), result.accepted_permissions.as_deref());
}

#[tokio::test]
async fn 權限不足的403帶出message與需要的權限() {
    let setup = Setup::new(FakeHttp::new(|_| {
        let headers = [("X-Accepted-GitHub-Permissions", "pull_requests=read"), ("x-ratelimit-remaining", "4000")];
        Ok(json(403, &fixture("error-not-accessible.json"), &headers))
    }));

    let result = get_items(&setup, "/repos/octo-org/sample-app/pulls?state=open&per_page=100").await;

    assert_eq!(ApiOutcome::Forbidden, result.outcome);
    assert!(result.insufficient_permission);
    assert_eq!(403, result.status_code);
    assert_eq!(Some("Resource not accessible by personal access token"), result.message.as_deref());
    assert_eq!(Some("pull_requests=read"), result.accepted_permissions.as_deref());
    assert_eq!(None, result.cache_entry);
}

#[tokio::test]
async fn 次級限流的訊息回RateLimited() {
    let setup = Setup::new(FakeHttp::new(|_| {
        Ok(json(403, &fixture("error-secondary.json"), &[("x-ratelimit-remaining", "4000")]))
    }));

    let result = get_item(&setup, "/user").await;

    assert_eq!(ApiOutcome::RateLimited, result.outcome);
    assert_eq!(Some(RateLimitKind::Secondary), result.limit_kind);
    assert_eq!(None, result.retry_wait);
    assert!(!result.has_retry_after);
}

#[tokio::test]
async fn 主額度用完回等待時間() {
    let setup = Setup::new(FakeHttp::new(|_| {
        let headers = [
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-limit", "5000"),
            ("x-ratelimit-reset", "1792807753"),
            ("Date", DATE),
        ];
        Ok(json(403, r#"{"message":"API rate limit exceeded"}"#, &headers))
    }));

    let result = get_item(&setup, "/user").await;

    assert_eq!(ApiOutcome::RateLimited, result.outcome);
    assert_eq!(Some(RateLimitKind::Primary), result.limit_kind);
    assert_eq!(Some(TimeSpan::from_secs(105)), result.retry_wait);
    assert_eq!(Some("API rate limit exceeded"), result.message.as_deref());
}

#[tokio::test]
async fn 錯誤body不是JSON時message為null() {
    let setup = Setup::new(FakeHttp::new(|_| Ok(Reply::status(502).body("<html>bad gateway</html>"))));

    let result = get_item(&setup, "/user").await;

    assert_eq!(ApiOutcome::ServerError, result.outcome);
    assert_eq!(502, result.status_code);
    assert_eq!(None, result.message);
}

#[tokio::test]
async fn 其他主機的錯誤不經過分類() {
    let setup = Setup::new(FakeHttp::new(|request| {
        Ok(if request.url.host() == "api.github.com" {
            redirect(302, "https://objects.example.test/x")
        } else {
            status(429, &[("retry-after", "60")])
        })
    }));

    let result = get_item(&setup, "/user").await;

    assert_eq!(ApiOutcome::OtherError, result.outcome);
    assert_eq!(429, result.status_code);
    assert_eq!(None, result.limit_kind);
}

#[tokio::test]
async fn api_log每個請求一行且無token() {
    let cache = FakeCacheStore::with([cache_entry(RUNS_URL, Some("W/\"abc123\""), None, None)]);
    let http = FakeHttp::new(|request| {
        Ok(match request.url.to_string().as_str() {
            USER_URL => json(
                200,
                r#"{"id":1}"#,
                &[("x-ratelimit-resource", "core"), ("x-ratelimit-remaining", "4999"), ("x-ratelimit-limit", "5000")],
            ),
            RUNS_URL => status(304, &[]),
            "https://api.github.com/user/emails" => json(401, r#"{"message":"Bad credentials"}"#, &[]),
            "https://api.github.com/repos/octo-org/sample-app/actions/workflows?per_page=100" => {
                redirect(301, "https://api.github.com/repositories/2001/actions/workflows?per_page=100")
            }
            "https://api.github.com/repositories/2001/actions/workflows?per_page=100" => json(200, r#"{"id":2}"#, &[]),
            JOB_LOG_URL => redirect(302, SIGNED_URL),
            SIGNED_URL => Reply::status(200).body("line 1\nline 2\n"),
            _ => return Err(TransportError::new(format!("connection refused, token {FAKE_TOKEN}"))),
        })
    });
    let setup = Setup::with_cache(http.clone(), cache);

    get_item(&setup, "/user").await;
    get_item(&setup, RUNS_PATH).await;
    get_item(&setup, "/user/emails").await;
    get_item(&setup, "/repos/octo-org/sample-app/actions/workflows?per_page=100").await;
    get_item(&setup, "/rate_limit").await;
    log_tail(&setup, 10).await;

    let lines = setup.api_log();
    let requests = http.requests();
    assert_eq!(requests.len(), lines.len());
    assert_eq!(8, lines.len());
    assert!(requests.iter().all(|request| request.method == Method::Get));
    assert!(lines.iter().all(|line| line.split('\t').nth(1) == Some("GET")));
    assert!(lines[0].contains("\t/user\t200\tcore 4999/5000\t"));
    assert!(lines[1].contains("\t/repos/octo-org/sample-app/actions/runs?per_page=30\t304\t"));
    assert!(lines[2].contains("\t/user/emails\t401\t"));
    assert!(lines[3].ends_with("\t→ /repositories/2001/actions/workflows?per_page=100"));
    assert!(lines[5].contains("\t/rate_limit\t0\t"));
    assert!(lines[6].ends_with("\t→ pipelines.actions.githubusercontent.com/logs/7002?***"));
    assert!(lines[7].contains("\tpipelines.actions.githubusercontent.com/logs/7002?***\t200\t"));
    let content = lines.join("\n");
    for secret in [FAKE_TOKEN, "FAKESIGNATURE", "sig=", "Bearer"] {
        assert!(!content.contains(secret), "{secret}");
    }
}

const CORE_QUOTA: [(&str, &str); 3] =
    [("x-ratelimit-resource", "core"), ("x-ratelimit-remaining", "4998"), ("x-ratelimit-limit", "5000")];

/// E9 回 302 到簽名網址（帶額度），簽名網址回 `download`。
fn job_log(download: Reply) -> Arc<FakeHttp> {
    FakeHttp::new(move |request| {
        Ok(if request.url.to_string() == JOB_LOG_URL {
            super::with_headers(redirect(302, SIGNED_URL), &CORE_QUOTA)
        } else {
            download.clone()
        })
    })
}

#[tokio::test]
async fn log下載的302不帶token且403不分類() {
    // 這組標頭若經過 error_classifier 會被當成限流，但下載主機的錯誤不分類。
    let http = job_log(status(403, &[("retry-after", "60"), ("x-ratelimit-remaining", "0")]));
    let setup = Setup::new(http.clone());

    let (result, lines) = log_tail(&setup, 200).await;

    let requests = http.requests();
    assert_eq!(2, requests.len());
    assert_eq!(Some(format!("Bearer {FAKE_TOKEN}").as_str()), requests[0].header("Authorization"));
    assert_eq!(SIGNED_URL, requests[1].url.to_string());
    assert_eq!(None, requests[1].header("Authorization"));
    assert!(requests.iter().all(|request| request.header("If-None-Match").is_none()));
    assert_eq!(ApiOutcome::OtherError, result.outcome);
    assert_eq!(403, result.status_code);
    assert_eq!(None, result.limit_kind);
    assert_eq!(None, result.retry_wait);
    assert!(!result.has_retry_after);
    assert!(lines.is_empty());
}

#[tokio::test]
async fn log下載只回最後N行並帶API的額度() {
    let setup = Setup::new(job_log(Reply::status(200).body(
        "2026-10-24T01:42:05Z step 1\r\n2026-10-24T01:43:00Z step 2\n2026-10-24T01:44:59Z ##[error]Process completed with exit code 1.",
    )));

    let (result, lines) = log_tail(&setup, 2).await;

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!(200, result.status_code);
    assert_eq!(
        ["2026-10-24T01:43:00Z step 2", "2026-10-24T01:44:59Z ##[error]Process completed with exit code 1."],
        *lines
    );
    assert_eq!(Some(4998), result.rate_limit.unwrap().remaining);
    assert_eq!(None, result.value);
    assert_eq!(None, result.cache_entry);
}

#[tokio::test]
async fn log下載的API錯誤照常分類() {
    let http = FakeHttp::new(|_| Ok(json(403, &fixture("error-not-accessible.json"), &[])));
    let setup = Setup::new(http.clone());

    let (result, lines) = log_tail(&setup, 200).await;

    assert_eq!(ApiOutcome::Forbidden, result.outcome);
    assert!(result.insufficient_permission);
    assert_eq!(1, http.requests().len());
    assert!(lines.is_empty());
}

#[tokio::test]
async fn log下載的API直接回200時也取尾端() {
    let setup = Setup::new(FakeHttp::new(|_| Ok(Reply::status(200).body("a\nb\nc\n"))));

    let (result, lines) = log_tail(&setup, 2).await;

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!(["b", "c"], *lines);
}

#[tokio::test]
async fn log下載的轉址網址是HTTP時回RedirectError() {
    let http = FakeHttp::new(|_| {
        Ok(redirect(302, "http://pipelines.actions.githubusercontent.com/logs/7002?sig=FAKESIGNATURE"))
    });
    let setup = Setup::new(http.clone());

    let (result, lines) = log_tail(&setup, 200).await;

    assert_eq!(ApiOutcome::RedirectError, result.outcome);
    assert_eq!(
        Some("不跟隨 HTTPS 以外的轉址：pipelines.actions.githubusercontent.com/logs/7002?***"),
        result.message.as_deref()
    );
    assert_eq!(1, http.requests().len());
    assert!(lines.is_empty());
}

#[tokio::test]
async fn log下載的連線失敗回NetworkError() {
    let http = FakeHttp::new(|request| {
        if request.url.to_string() == JOB_LOG_URL {
            Ok(redirect(302, SIGNED_URL))
        } else {
            Err(TransportError::new("ConnectionError"))
        }
    });
    let setup = Setup::new(http);

    let (result, lines) = log_tail(&setup, 200).await;

    assert_eq!(ApiOutcome::NetworkError, result.outcome);
    assert!(lines.is_empty());
}

#[tokio::test]
async fn log下載的逾時分別用HttpTimeout與LogDownloadTimeout() {
    let setup = Setup::new(job_log(Reply::status(200).body("x\n")));

    log_tail(&setup, 200).await;

    assert_eq!([tuning::HTTP_TIMEOUT, tuning::LOG_DOWNLOAD_TIMEOUT], *setup.clock.delays());
}

#[tokio::test]
async fn log下載的網址依repo與job組成() {
    let http = FakeHttp::new(|_| Ok(Reply::status(200).body("x\n")));
    let setup = Setup::new(http.clone());

    setup
        .client
        .download_job_log_tail(TOKEN, "fork-user/sample-app", 123_456_789_012, 5, &Cancel::none())
        .await
        .unwrap();

    assert_eq!(
        "https://api.github.com/repos/fork-user/sample-app/actions/jobs/123456789012/logs",
        http.requests()[0].url.to_string()
    );
}

#[tokio::test]
async fn log下載的參數不合法時丟出例外且不送請求() {
    for (repo_full_name, tail_lines) in [
        ("octo-org/sample-app", 0),
        ("octo-org/sample-app", -1),
        ("sample-app", 10),
        ("octo-org/sample-app/extra", 10),
        ("/sample-app", 10),
        ("", 10),
    ] {
        let http = FakeHttp::new(|_| Ok(Reply::status(200).body("x\n")));
        let setup = Setup::new(http.clone());

        let result = setup.client.download_job_log_tail(TOKEN, repo_full_name, 7002, tail_lines, &Cancel::none()).await;

        assert!(matches!(result, Err(CoreError::Argument(_))), "{repo_full_name} {tail_lines}");
        assert!(http.requests().is_empty());
    }
}

#[tokio::test]
async fn 查快取失敗時不送請求() {
    struct BrokenCache;
    impl iigy_core::github::HttpCacheStore for BrokenCache {
        fn get(&self, _: &str) -> iigy_core::Result<Option<iigy_core::github::HttpCacheEntry>> {
            Err(CoreError::Data("壞掉的資料".to_owned()))
        }
    }
    let http = FakeHttp::new(|_| Ok(ok()));
    let setup = Setup::new(http.clone());
    let log = Arc::new(iigy_core::logging::ApiLog::new(
        "",
        Arc::new(iigy_core::logging::SecretRedactor::new()),
        setup.clock.clone(),
    ));
    let client = iigy_core::github::GitHubClient::new(
        http.clone(),
        Arc::new(BrokenCache),
        log,
        setup.clock.clone(),
        USER_AGENT.to_owned(),
    );

    let result = client.get::<Item>(TOKEN, "/user", None, true, &Cancel::none()).await;

    assert!(matches!(result, Err(CoreError::Data(_))));
    assert!(http.requests().is_empty());
}
