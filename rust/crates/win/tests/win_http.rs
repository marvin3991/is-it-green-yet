//! WinHTTP 傳輸層，對著測試自己開的本機伺服器。

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use iigy_core::http::{Headers, HttpRequest, HttpResponse, HttpTransport, Method, TransportError};
use iigy_core::uri::Uri;
use iigy_win::WinHttpTransport;
use support::{Connection, GENEROUS, TestServer, block_on, get, post, within};

/// 確認「還沒有結果」時等這麼久。
const STILL_WAITING: Duration = Duration::from_millis(200);

/// 伺服器收到的每一個請求。
type Received = Arc<Mutex<Vec<String>>>;

fn transport() -> WinHttpTransport {
    WinHttpTransport::new().expect("WinHTTP session")
}

async fn read_all(response: &mut HttpResponse) -> Result<Vec<u8>, TransportError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.body.chunk().await? {
        body.extend(chunk);
    }
    Ok(body)
}

/// 讀到湊滿 `length` 為止：一小段內容也可能分成幾段到。
async fn read_exactly(response: &mut HttpResponse, length: usize) -> Vec<u8> {
    let mut body = Vec::new();
    while body.len() < length {
        body.extend(response.body.chunk().await.unwrap().expect("more content"));
    }
    body
}

/// 送出並讀完內容。
async fn fetch(transport: &WinHttpTransport, request: HttpRequest) -> Result<(u16, Vec<u8>), TransportError> {
    let mut response = transport.send(request).await?;
    Ok((response.status, read_all(&mut response).await?))
}

fn error(message: &str) -> TransportError {
    TransportError::new(message)
}

/// 每個請求都回同一份內容，並記下收到的請求；連線可以重複使用。
fn replying(reply: impl AsRef<[u8]> + Send + Sync + 'static) -> (TestServer, Received) {
    let received = Received::default();
    let record = received.clone();
    let server = TestServer::start(move |mut connection| {
        while let Some(request) = connection.read_request() {
            record.lock().unwrap().push(request);
            connection.write(&reply);
        }
    });
    (server, received)
}

/// 讀一個請求、送出 `reply`，然後正常關閉或重設連線。
fn replying_then_closing(reply: &'static str, reset: bool) -> TestServer {
    TestServer::start(move |mut connection| {
        connection.read_request();
        connection.write(reply);
        if reset {
            // 讓已經送出的內容先到；RST 會丟掉對方還沒讀的資料。
            std::thread::sleep(Duration::from_millis(100));
            connection.reset();
        } else {
            connection.finish();
        }
    })
}

// ── 正常的請求 ────────────────────────────────────────────────────────

#[test]
fn 收到狀態碼標頭與內容() {
    let (server, received) =
        replying("HTTP/1.1 200 OK\r\nX-RateLimit-Remaining: 4870\r\nContent-Length: 5\r\nEmpty:\r\n\r\nhello");
    let transport = transport();

    block_on(within(GENEROUS, async {
        let mut response = transport.send(get(server.url("/repos/o/r?per_page=30&q=a%20b"))).await.unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.headers.get("x-ratelimit-remaining"), Some("4870"));
        assert_eq!(response.headers.get("Empty"), Some(""));
        assert_eq!(response.headers.get("X-Missing"), None);
        assert_eq!(read_all(&mut response).await.unwrap(), b"hello");
        // 讀完之後再問還是結束。
        assert_eq!(response.body.chunk().await, Ok(None));
    }));

    let request = received.lock().unwrap()[0].clone();
    assert!(request.starts_with("GET /repos/o/r?per_page=30&q=a%20b HTTP/1.1\r\n"), "{request}");
}

#[test]
fn 只送要求的標頭() {
    let (server, received) = replying("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
    let transport = transport();
    let headers: Headers = [
        ("Accept", "application/vnd.github+json"),
        ("User-Agent", "IsItGreenYet/0.0.0"),
        ("Authorization", "Bearer fake"),
        ("If-None-Match", "W/\"abc\""),
    ]
    .into_iter()
    .collect();

    block_on(within(GENEROUS, async {
        fetch(&transport, HttpRequest { method: Method::Get, url: server.url("/"), headers }).await.unwrap();
        fetch(&transport, get(server.url("/"))).await.unwrap();
    }));

    let received = received.lock().unwrap();
    let mut with_headers: Vec<&str> = received[0].trim_end().split("\r\n").skip(1).collect();
    with_headers.sort_unstable();
    let host = format!("Host: 127.0.0.1:{}", server.url("/").port());
    let mut expected = vec![
        "Accept: application/vnd.github+json",
        "Authorization: Bearer fake",
        // WinHTTP 自己加的，HTTP/1.1 本來就是這個意思。
        "Connection: Keep-Alive",
        host.as_str(),
        "If-None-Match: W/\"abc\"",
        "User-Agent: IsItGreenYet/0.0.0",
    ];
    expected.sort_unstable();
    assert_eq!(with_headers, expected);
    // 沒有給就不送：不自己帶 User-Agent、Accept、Accept-Encoding（C# 版也沒有要求壓縮），GET 沒有 Content-Length。
    let mut without: Vec<&str> = received[1].trim_end().split("\r\n").skip(1).collect();
    without.sort_unstable();
    assert_eq!(without, ["Connection: Keep-Alive", host.as_str()]);
}

#[test]
fn 標頭含換行或非ascii字元時不送出() {
    let (server, received) = replying("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
    let transport = transport();

    for (name, value) in
        [("X", "a\r\nEvil: b"), ("X", "a\nb"), ("X", "測試"), ("X\r\nEvil", "a"), ("X:", "a"), ("", "a")]
    {
        let headers = [(name, value)].into_iter().collect();
        let request = HttpRequest { method: Method::Get, url: server.url("/"), headers };
        assert!(block_on(within(GENEROUS, transport.send(request))).is_err(), "{name:?}: {value:?}");
    }

    assert!(received.lock().unwrap().is_empty());
}

#[test]
fn post沒有內容並送出長度0() {
    let (server, received) = replying("HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\n{}");
    let transport = transport();

    let result = block_on(within(GENEROUS, fetch(&transport, post(server.url("/rerun")))));

    assert_eq!(result, Ok((201, b"{}".to_vec())));
    let request = received.lock().unwrap()[0].clone();
    assert!(request.starts_with("POST /rerun HTTP/1.1\r\n"), "{request}");
    assert!(request.contains("\r\nContent-Length: 0\r\n"), "{request}");
}

#[test]
fn 所有的標頭都有而且同名的保留順序() {
    let (server, _) = replying("HTTP/1.1 200 OK\r\nLink: <a>\r\nX: 1\r\nlink: <b>, <c>\r\nContent-Length: 0\r\n\r\n");
    let transport = transport();

    let response = block_on(within(GENEROUS, transport.send(get(server.url("/"))))).unwrap();

    assert_eq!(response.headers.get_all("Link").collect::<Vec<_>>(), ["<a>", "<b>, <c>"]);
    // WinHTTP 會把它認得的標頭（Content-Length）排到前面，不同名的順序沒有意義。
    let mut names: Vec<&str> = response.headers.iter().map(|(name, _)| name).collect();
    names.sort_unstable();
    assert_eq!(names, ["Content-Length", "Link", "X", "link"]);
}

#[test]
fn 不跟隨轉址也不自動登入或記住cookie() {
    let (server, received) = replying(
        "HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nSet-Cookie: session=1; Path=/\r\n\
         WWW-Authenticate: Negotiate\r\nContent-Length: 0\r\n\r\n",
    );
    let (unauthorized, unauthorized_received) = replying(
        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Negotiate\r\nWWW-Authenticate: Basic realm=\"x\"\r\n\
         Content-Length: 0\r\n\r\n",
    );
    let transport = transport();

    block_on(within(GENEROUS, async {
        for _ in 0..2 {
            let mut response = transport.send(get(server.url("/start"))).await.unwrap();
            assert_eq!(response.status, 302);
            assert_eq!(response.headers.get("Location"), Some("/elsewhere"));
            read_all(&mut response).await.unwrap();
        }
        assert_eq!(fetch(&transport, get(unauthorized.url("/"))).await, Ok((401, Vec::new())));
    }));

    let received = received.lock().unwrap();
    assert_eq!(received.len(), 2);
    assert!(received.iter().all(|request| request.starts_with("GET /start ")));
    assert!(!received[1].contains("Cookie"), "{}", received[1]);
    assert_eq!(unauthorized_received.lock().unwrap().len(), 1);
}

#[test]
fn 沒有內容的回應就算寫了長度也不當成中斷() {
    for status in ["304 Not Modified", "204 No Content"] {
        let (server, _) = replying(format!("HTTP/1.1 {status}\r\nETag: \"x\"\r\nContent-Length: 10\r\n\r\n"));
        let transport = transport();

        let (_, body) = block_on(within(GENEROUS, fetch(&transport, get(server.url("/"))))).expect(status);

        assert!(body.is_empty());
    }
}

// ── 內容 ─────────────────────────────────────────────────────────────

#[test]
fn chunked的內容去掉分段標記() {
    let (server, _) = replying(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\nTrailer: x\r\n\r\n",
    );
    let transport = transport();

    // 送兩次：連線要停在正確的位置才能再用。
    for _ in 0..2 {
        let result = block_on(within(GENEROUS, fetch(&transport, get(server.url("/")))));
        assert_eq!(result, Ok((200, b"hello world".to_vec())));
    }
}

#[test]
fn 很慢的內容到了就先給() {
    let (release, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let server = TestServer::start(move |mut connection| {
        connection.read_request();
        connection.write("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nfirst");
        wait.lock().unwrap().recv().unwrap();
        connection.write("later");
        connection.wait_closed();
    });
    let transport = transport();

    block_on(within(GENEROUS, async {
        let mut response = transport.send(get(server.url("/"))).await.unwrap();
        assert_eq!(read_exactly(&mut response, 5).await, b"first");

        // 還沒到：等待途中丟掉 future，之後再呼叫一次照樣拿得到，不會漏也不會重複。
        for _ in 0..3 {
            assert!(tokio::time::timeout(STILL_WAITING, response.body.chunk()).await.is_err());
        }
        release.send(()).unwrap();
        assert_eq!(read_all(&mut response).await, Ok(b"later".to_vec()));
    }));
}

#[test]
fn 大的內容分段讀而且每段有上限() {
    const SIZE: usize = 5 * 1024 * 1024;
    const LIMIT: usize = 64 * 1024;
    // 用質數當週期，錯位時內容就對不上。
    const PERIOD: usize = 251;
    let content: Vec<u8> = (0..SIZE).map(|index| (index % PERIOD) as u8).collect();
    let expected = content.clone();
    let mut reply = format!("HTTP/1.1 200 OK\r\nContent-Length: {SIZE}\r\n\r\n").into_bytes();
    reply.extend(content);
    let (server, _) = replying(reply);
    let transport = transport();

    block_on(within(GENEROUS, async {
        let mut response = transport.send(get(server.url("/"))).await.unwrap();
        let mut body = Vec::with_capacity(SIZE);
        while let Some(chunk) = response.body.chunk().await.unwrap() {
            assert!(!chunk.is_empty() && chunk.len() <= LIMIT, "{}", chunk.len());
            body.extend(chunk);
        }
        assert!(body == expected);
    }));
}

// ── 失敗 ─────────────────────────────────────────────────────────────

/// 分類的名稱是拿同樣的回應實測 .NET 的 `SocketsHttpHandler` 得到的 `HttpRequestError`。
#[test]
fn 內容沒有收完是錯誤() {
    const LENGTH: &str = "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhello";
    const CHUNKED: &str = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n";
    const CHUNKED_MIDDLE: &str = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel";
    const UNTIL_CLOSE: &str = "HTTP/1.1 200 OK\r\n\r\nhello";
    for (reply, reset, expected) in [
        (LENGTH, false, Err("ResponseEnded")),
        (LENGTH, true, Err("Unknown")),
        (CHUNKED, false, Err("ResponseEnded")),
        (CHUNKED, true, Err("Unknown")),
        (CHUNKED_MIDDLE, false, Err("ResponseEnded")),
        (UNTIL_CLOSE, false, Ok(b"hello".to_vec())),
        (UNTIL_CLOSE, true, Err("Unknown")),
    ] {
        let server = replying_then_closing(reply, reset);
        let transport = transport();
        block_on(within(GENEROUS, async {
            let mut response = transport.send(get(server.url("/"))).await.unwrap();
            let body = read_all(&mut response).await;
            assert_eq!(body, expected.clone().map_err(error), "{reply:?} reset={reset}");
            if body.is_err() {
                // 失敗之後再問還是同一個錯誤，不會變成正常結束。
                assert_eq!(response.body.chunk().await, Err(error(expected.unwrap_err())));
            }
        }));
    }
}

#[test]
fn 沒有收到完整的標頭是錯誤() {
    for (reply, reset, expected) in [
        ("", false, "ResponseEnded"),
        ("HTTP/1.1 200 OK\r\nContent-Le", false, "ResponseEnded"),
        ("", true, "Unknown"),
        // .NET 分得出來（InvalidResponse），WinHTTP 分不出來。
        ("garbage\r\n\r\n", false, "ResponseEnded"),
    ] {
        let server = replying_then_closing(reply, reset);
        let transport = transport();

        let result = block_on(within(GENEROUS, transport.send(get(server.url("/")))));

        assert_eq!(result.map(|response| response.status), Err(error(expected)), "{reply:?} reset={reset}");
    }
}

#[test]
fn 連不上是連線錯誤() {
    // 先佔一個連接埠再放掉，就是沒有人聽的。
    let unused = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap();
    let url = Uri::parse(&format!("http://{unused}/")).unwrap();

    let result = block_on(within(GENEROUS, transport().send(get(url))));

    assert_eq!(result.map(|response| response.status), Err(error("ConnectionError")));
}

#[test]
fn 對方不是tls時是安全連線錯誤() {
    let server = TestServer::start(|mut connection| {
        connection.write("HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        connection.wait_closed();
    });

    let result = block_on(within(GENEROUS, transport().send(get(server.https_url("/")))));

    assert_eq!(result.map(|response| response.status), Err(error("SecureConnectionError")));
}

/// 第一個請求正常回應，之後每收到一個請求就斷線。回傳第一個之後又收到幾個。
fn count_after_disconnect(method: Method, reset: bool) -> usize {
    let received = Arc::new(AtomicUsize::new(0));
    let count = received.clone();
    let server = TestServer::start(move |mut connection: Connection| {
        while connection.read_request().is_some() {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                connection.write("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
            } else if reset {
                return connection.reset();
            } else {
                return;
            }
        }
    });
    let transport = transport();
    block_on(within(GENEROUS, async {
        fetch(&transport, get(server.url("/"))).await.unwrap();
        let request = HttpRequest { method, url: server.url("/"), headers: Headers::new() };
        transport.send(request).await.err().expect("disconnected");
    }));
    received.load(Ordering::SeqCst) - 1
}

#[test]
fn 寫入在重複使用的連線上中斷時不自動重送() {
    // 重跑、取消送兩次可能生效兩次。.NET 也不重送 POST（同樣的伺服器實測都是 1 次）。
    assert_eq!(count_after_disconnect(Method::Post, false), 1);
    assert_eq!(count_after_disconnect(Method::Post, true), 1);
}

#[test]
fn 讀取沒有收到回應就斷線時換一條連線重送() {
    // 次數同 .NET：正常關閉時 1＋3 次，連線被重設時不重送。
    assert_eq!(count_after_disconnect(Method::Get, false), 4);
    assert_eq!(count_after_disconnect(Method::Get, true), 1);

    // 閒置的連線剛好在送出請求時被對方關掉：每條連線只回第一個請求，收到第二個才關閉。
    let server = TestServer::start(|mut connection| {
        connection.read_request();
        connection.write("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        connection.read_request();
    });
    let transport = transport();
    block_on(within(GENEROUS, async {
        for _ in 0..3 {
            assert_eq!(fetch(&transport, get(server.url("/"))).await, Ok((200, b"ok".to_vec())));
        }
    }));
}

#[test]
fn 閒置時被對方關掉的連線不影響下一個請求() {
    // 伺服器回完一個就關；下一個請求（含寫入）要換一條新的連線。
    let server = TestServer::start(|mut connection| {
        if connection.read_request().is_some() {
            connection.write("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        }
    });
    let transport = transport();

    block_on(within(GENEROUS, async {
        for request in [get(server.url("/")), post(server.url("/")), get(server.url("/")), post(server.url("/"))] {
            assert_eq!(fetch(&transport, request).await, Ok((200, b"ok".to_vec())));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }));
}

// ── 中止 ─────────────────────────────────────────────────────────────

/// 伺服器看到連線關閉時送出通知。`reply` 之後就不再回應。
fn stalling(reply: &'static str) -> (TestServer, mpsc::Receiver<&'static str>) {
    let (events, received) = mpsc::channel();
    let server = TestServer::start(move |mut connection| {
        if connection.read_request().is_none() {
            return;
        }
        connection.write(reply);
        let _ = events.send("request");
        connection.wait_closed();
        let _ = events.send("closed");
    });
    (server, received)
}

#[test]
fn 還沒poll就丟掉時什麼都不送() {
    let (server, events) = stalling("");
    let transport = transport();

    drop(transport.send(get(server.url("/"))));

    assert!(events.recv_timeout(STILL_WAITING).is_err());
}

#[test]
fn 等標頭時丟掉會中止連線() {
    let (server, events) = stalling("");
    let transport = transport();

    block_on(within(GENEROUS, async {
        let mut response = transport.send(get(server.url("/")));
        // 第一個請求要先查代理設定，等到伺服器真的收到才丟掉。
        while events.try_recv() != Ok("request") {
            assert!(tokio::time::timeout(Duration::from_millis(20), &mut response).await.is_err());
        }
    }));

    assert_eq!(events.recv_timeout(GENEROUS), Ok("closed"));
}

#[test]
fn 收到標頭後丟掉回應會中止連線() {
    let (server, events) = stalling("HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\nhello");
    let transport = transport();

    let response = block_on(within(GENEROUS, transport.send(get(server.url("/"))))).unwrap();
    assert_eq!(events.recv_timeout(GENEROUS), Ok("request"));
    drop(response);

    assert_eq!(events.recv_timeout(GENEROUS), Ok("closed"));
}

#[test]
fn 讀內容途中丟掉會中止連線() {
    let (server, events) = stalling("HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\nhello");
    let transport = transport();

    block_on(within(GENEROUS, async {
        let mut response = transport.send(get(server.url("/"))).await.unwrap();
        assert_eq!(read_exactly(&mut response, 5).await, b"hello");
        assert!(tokio::time::timeout(STILL_WAITING, response.body.chunk()).await.is_err());
    }));

    assert_eq!(events.recv_timeout(GENEROUS), Ok("request"));
    assert_eq!(events.recv_timeout(GENEROUS), Ok("closed"));
}

#[test]
fn 進行中丟掉傳輸層請求照樣完成() {
    let (release, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let server = TestServer::start(move |mut connection| {
        connection.read_request();
        wait.lock().unwrap().recv().unwrap();
        connection.write("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        connection.wait_closed();
    });
    let transport = transport();

    block_on(within(GENEROUS, async {
        let mut response = transport.send(get(server.url("/")));
        assert!(tokio::time::timeout(STILL_WAITING, &mut response).await.is_err());
        drop(transport);
        release.send(()).unwrap();
        assert_eq!(read_all(&mut response.await.unwrap()).await, Ok(b"ok".to_vec()));
    }));
}

#[test]
fn 兩個請求可以同時進行() {
    // 輪詢與使用者操作各一個（`tuning::MAX_CONCURRENT_REQUESTS`）。第一個一直沒有回應時，第二個照樣完成。
    let server = TestServer::start(|mut connection| {
        while let Some(request) = connection.read_request() {
            if request.starts_with("GET /slow") {
                return connection.wait_closed();
            }
            connection.write("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        }
    });
    let transport = transport();

    block_on(within(GENEROUS, async {
        let mut slow = transport.send(get(server.url("/slow")));
        assert!(tokio::time::timeout(STILL_WAITING, &mut slow).await.is_err());
        assert_eq!(fetch(&transport, get(server.url("/fast"))).await, Ok((200, b"ok".to_vec())));
    }));
}

// ── 真的連到網路（預設不跑）──────────────────────────────────────────

/// 不帶任何認證，只讀一句公開的文字。`cargo test -p iigy-win --test win_http -- --ignored`
#[test]
#[ignore = "要連到網路"]
fn 連得到github() {
    let transport = transport();
    let headers: Headers = [("User-Agent", "IsItGreenYet-transport-test")].into_iter().collect();
    let url = Uri::parse("https://api.github.com/zen").unwrap();

    let (status, body) =
        block_on(within(GENEROUS, fetch(&transport, HttpRequest { method: Method::Get, url, headers }))).unwrap();

    println!("{status} {}", String::from_utf8_lossy(&body));
    assert_eq!(status, 200);
    assert!(!body.is_empty());
}

#[test]
#[ignore = "要連到網路"]
fn 主機名稱不存在是名稱解析錯誤() {
    // RFC 6761：.invalid 保證不存在。
    let url = Uri::parse("https://no-such-host.invalid/").unwrap();

    let result = block_on(within(GENEROUS, transport().send(get(url))));

    assert_eq!(result.map(|response| response.status), Err(error("NameResolutionError")));
}
