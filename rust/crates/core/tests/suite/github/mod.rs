//! GitHub/*Tests.cs。這裡是共用的假物件（GitHubTestDoubles.cs）。
#![allow(non_snake_case)]

use std::collections::HashMap;
use std::sync::Arc;

use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::github::{GitHubClient, HttpCacheEntry, HttpCacheStore};
use iigy_core::http::{Headers, HttpBody, HttpResponse, HttpTransport, TransportError};
use iigy_core::logging::{ApiLog, SecretRedactor};
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::{BoxFuture, Result};
use iigy_test_support::{FAKE_TOKEN, FakeHttp, ManualClock, Reply, TAIPEI, TempWorkspace, settle};
use parking_lot::Mutex;
use tokio::task::JoinHandle;

mod error_classifier;
mod github_api;
mod github_client;
mod github_client_write;
mod link_header;
mod log_tail;

const USER_AGENT: &str = "IsItGreenYet/0.1.0";

/// 回應的 Date 標頭，和 [`now`] 是同一刻。
const DATE: &str = "Sat, 24 Oct 2026 02:07:33 GMT";

const TOKEN: Option<&str> = Some(FAKE_TOKEN);

fn now() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 7, 33), TimeSpan::ZERO)
}

/// 測試內手寫的快取：只放測試指定的項目，並記錄用戶端查過哪些網址（不依賴 SQLite）。
#[derive(Default)]
struct FakeCacheStore {
    entries: Mutex<HashMap<String, HttpCacheEntry>>,
    lookups: Mutex<Vec<String>>,
}

impl FakeCacheStore {
    fn with(entries: impl IntoIterator<Item = HttpCacheEntry>) -> Arc<Self> {
        let cache = Self::default();
        entries.into_iter().for_each(|entry| cache.put(entry));
        Arc::new(cache)
    }

    fn put(&self, entry: HttpCacheEntry) {
        self.entries.lock().insert(entry.url.clone(), entry);
    }

    fn lookups(&self) -> Vec<String> {
        self.lookups.lock().clone()
    }
}

impl HttpCacheStore for FakeCacheStore {
    fn get(&self, url: &str) -> Result<Option<HttpCacheEntry>> {
        self.lookups.lock().push(url.to_owned());
        Ok(self.entries.lock().get(url).cloned())
    }
}

fn cache_entry(url: &str, etag: Option<&str>, next_url: Option<&str>, item_ids: Option<&[i64]>) -> HttpCacheEntry {
    HttpCacheEntry {
        url: url.to_owned(),
        etag: etag.map(str::to_owned),
        next_url: next_url.map(str::to_owned),
        item_ids: item_ids.map(<[i64]>::to_vec),
    }
}

/// 時間照 [`ManualClock`]，另外記錄每次要求的等待（每個請求的逾時就是一次）。
struct RecordingClock {
    inner: Arc<ManualClock>,
    delays: Mutex<Vec<TimeSpan>>,
}

impl RecordingClock {
    fn new() -> Arc<Self> {
        Arc::new(Self { inner: ManualClock::with_offset(now(), TAIPEI), delays: Mutex::default() })
    }

    fn delays(&self) -> Vec<TimeSpan> {
        self.delays.lock().clone()
    }
}

impl TimeProvider for RecordingClock {
    fn utc_now(&self) -> DateTimeOffset {
        self.inner.utc_now()
    }

    fn timestamp(&self) -> i64 {
        self.inner.timestamp()
    }

    fn local_offset(&self, at: DateTimeOffset) -> TimeSpan {
        self.inner.local_offset(at)
    }

    fn delay(&self, delay: TimeSpan) -> BoxFuture<'static, ()> {
        self.delays.lock().push(delay);
        self.inner.delay(delay)
    }
}

/// 用戶端與它用的東西；api.log 寫在自己的暫存資料夾。
struct Setup {
    client: Arc<GitHubClient>,
    clock: Arc<RecordingClock>,
    workspace: TempWorkspace,
}

impl Setup {
    fn new(transport: Arc<dyn HttpTransport>) -> Self {
        Self::with_cache(transport, FakeCacheStore::with([]))
    }

    fn with_cache(transport: Arc<dyn HttpTransport>, cache: Arc<FakeCacheStore>) -> Self {
        let workspace = TempWorkspace::new();
        let clock = RecordingClock::new();
        let redactor = Arc::new(SecretRedactor::new());
        redactor.set_active_token(TOKEN);
        let log = Arc::new(ApiLog::new(workspace.paths().logs_directory(), redactor, clock.clone()));
        let client = Arc::new(GitHubClient::new(transport, cache, log, clock.clone(), USER_AGENT.to_owned()));
        Self { client, clock, workspace }
    }

    /// api.log 的所有行；檔案不存在（一行都沒寫）時是空的。
    fn api_log(&self) -> Vec<String> {
        let path = self.workspace.paths().logs_directory().join("api.log");
        let text = std::fs::read_to_string(path).unwrap_or_default();
        text.trim_start_matches('\u{FEFF}').lines().map(str::to_owned).collect()
    }

    /// 在另一條工作裡執行，跑到不能再跑為止（請求停在假的傳輸層）；回傳的 token 用來取消它。
    async fn start<T: Send + 'static, F: Future<Output = T> + Send + 'static>(
        &self,
        work: impl FnOnce(Arc<GitHubClient>, Cancel) -> F,
    ) -> (JoinHandle<T>, CancellationToken) {
        let token = CancellationToken::new();
        let task = tokio::spawn(work(self.client.clone(), token.clone().into()));
        settle().await;
        (task, token)
    }
}

/// 收到請求後一直不回應，用來模擬伺服器沒有回應。
fn hanging() -> Arc<FakeHttp> {
    FakeHttp::with_async(|_| Box::pin(std::future::pending()))
}

/// 標頭立刻回來，但內容讀不完。
struct HangingBody;

impl HttpBody for HangingBody {
    fn chunk(&mut self) -> BoxFuture<'_, std::result::Result<Option<Vec<u8>>, TransportError>> {
        Box::pin(std::future::pending())
    }
}

fn hanging_body(status: u16, headers: &[(&str, &str)]) -> HttpResponse {
    HttpResponse { status, headers: headers.iter().copied().collect::<Headers>(), body: Box::new(HangingBody) }
}

fn json(status: u16, body: &str, headers: &[(&str, &str)]) -> Reply {
    with_headers(Reply::json(status, body), headers)
}

fn status(status: u16, headers: &[(&str, &str)]) -> Reply {
    with_headers(Reply::status(status), headers)
}

fn redirect(status: u16, location: &str) -> Reply {
    Reply::status(status).header("Location", location)
}

fn with_headers(reply: Reply, headers: &[(&str, &str)]) -> Reply {
    headers.iter().fold(reply, |reply, (name, value)| reply.header(name, value))
}
