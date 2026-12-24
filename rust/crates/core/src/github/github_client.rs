//! GitHub REST 用戶端（GitHubClient.cs；spec §4.1）：共通標頭、ETag、手動轉址、額度標頭、錯誤分類、api.log。

use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::error::Category;

use super::dto::ErrorDto;
use super::dto::dto_mapper::is_repo_full_name;
use super::error_classifier::{self, ErrorClassification};
use super::log_tail::LogTail;
use super::numbers::parse_integer;
use super::{ApiOutcome, ApiResult, HttpCacheEntry, HttpCacheStore, RateLimitSnapshot, link_header};
use crate::cancel::{Cancel, Raced, race};
use crate::error::attempt_async;
use crate::http::{Headers, HttpBody, HttpRequest, HttpResponse, HttpTransport, Method, TransportError};
use crate::logging::{ApiLog, ApiLogEntry, SecretRedactor};
use crate::time::{TimeProvider, TimeSpan};
use crate::uri::{Uri, escape_data_string};
use crate::{BoxFuture, CoreError, Result, is_blank, tuning};

const GITHUB_JSON_MEDIA_TYPE: &str = "application/vnd.github+json";

const API_VERSION_HEADER: &str = "X-GitHub-Api-Version";

/// 連線層錯誤沒有狀態碼，api.log 與 [`ApiResult::status_code`] 記 0。
const NO_RESPONSE: i32 = 0;

const STATUS_NO_CONTENT: i32 = 204;
const STATUS_MOVED_PERMANENTLY: i32 = 301;
const STATUS_FOUND: i32 = 302;
const STATUS_NOT_MODIFIED: i32 = 304;
const STATUS_TEMPORARY_REDIRECT: i32 = 307;
const STATUS_PERMANENT_REDIRECT: i32 = 308;
const SUCCESS_MIN: i32 = 200;
const SUCCESS_MAX: i32 = 299;

/// 回應內容的型別。
pub trait ResponseBody: DeserializeOwned {
    /// 204 或空白內容時的值：清單與包著清單的物件是 0 筆，其他型別是 `None`（算錯誤；spec §4.1 回應容錯）。
    fn empty() -> Option<Self> {
        None
    }
}

impl<T: DeserializeOwned> ResponseBody for Vec<T> {
    fn empty() -> Option<Self> {
        Some(Self::new())
    }
}

/// 從一頁回應取出項目 id 的函式。
pub type ItemIds<'a, T> = &'a (dyn Fn(&T) -> Vec<i64> + Sync);

/// 不自己寫快取：200 時把新的 [`HttpCacheEntry`] 交回呼叫端，由呼叫端和處理結果同一個交易寫入。
///
/// 讀取送 GET；POST 只用在第二階段 spec §3.1 的四個寫入端點（[`Self::post`]）。
/// 傳輸層由外部提供，轉址一律在這裡處理，不依賴傳輸層。
/// 沒有共用的可變狀態，輪詢迴圈與使用者操作（複製 log、寫入）可以同時呼叫。
/// `token` 由呼叫端每次傳入，只對 api.github.com 帶上。
pub struct GitHubClient {
    transport: Arc<dyn HttpTransport>,
    cache: Arc<dyn HttpCacheStore>,
    log: Arc<ApiLog>,
    time: Arc<dyn TimeProvider>,
    user_agent: String,
}

impl GitHubClient {
    pub fn new(
        transport: Arc<dyn HttpTransport>,
        cache: Arc<dyn HttpCacheStore>,
        api_log: Arc<ApiLog>,
        time: Arc<dyn TimeProvider>,
        user_agent: String,
    ) -> Self {
        Self { transport, cache, log: api_log, time, user_agent }
    }

    /// `path_or_absolute_url`：相對於 api.github.com 的路徑（含查詢字串），或 Link 標頭給的完整網址。
    /// `item_ids`：從回應取出這一頁的項目 id，存進快取項供 304 時使用。
    /// `conditional`：`false` 時不查快取、不帶 If-None-Match。
    ///
    /// 快取鍵是完整網址：路徑會接在 `API_BASE_URL` 後面，完整網址照原樣使用。
    /// 只接受 https；其他網址不送出請求，回 [`ApiOutcome::OtherError`]。
    pub async fn get<T: ResponseBody>(
        &self,
        token: Option<&str>,
        path_or_absolute_url: &str,
        item_ids: Option<ItemIds<'_, T>>,
        conditional: bool,
        cancel: &Cancel,
    ) -> Result<ApiResult<T>> {
        if is_blank(path_or_absolute_url) {
            return Err(CoreError::Argument("網址不可以是空白。".to_owned()));
        }

        let Some((uri, cache_key)) = resolve(path_or_absolute_url) else {
            return Ok(ApiResult {
                message: Some("網址不是 https:// 的完整網址或 / 開頭的路徑，不送出請求".to_owned()),
                ..ApiResult::of(ApiOutcome::OtherError)
            });
        };

        let cached = if conditional { self.cache.get(&cache_key)? } else { None };
        let etag = cached.as_ref().and_then(|entry| entry.etag.clone()).filter(|etag| !is_blank(etag));
        let plan = Plan {
            method: Method::Get,
            etag,
            follow_redirects: true,
            other_host_timeout: tuning::HTTP_TIMEOUT,
            read: ReadBody::Bytes,
        };
        let exchange = self.exchange(token, uri, plan, cancel).await?;
        Ok(to_result(exchange, cache_key, cached, item_ids))
    }

    /// 寫入請求（第二階段 spec §3.2、§3.3）：POST、沒有內容（Content-Length: 0）、不帶 If-None-Match、不讀寫快取、任何 3xx 都不跟隨。
    /// `path`：相對於 api.github.com 的路徑（/ 開頭）；不接受完整網址，寫入只送 api.github.com。
    ///
    /// 2xx 一律 Ok，不解析內容；其他狀態碼讀內容的 message 交給 [`error_classifier::classify_write`]。
    /// 3xx 不填 `moved_to`：它代表「跟隨過的 301」，引擎會依它多算一個請求。
    /// 交給傳輸層之前被取消：回 [`CoreError::Cancelled`]（請求沒有離開本機）。
    /// 交給傳輸層之後被取消、逾時、連線錯誤：回 NetworkError、`dispatched` 是 `true`，不是錯誤，
    /// 讓引擎分辨「未送出：程式正在結束」和「結果不確定」（第二階段 spec §5.2）。這一層不重送（401 也是，由引擎處理）。
    pub async fn post(&self, token: Option<&str>, path: &str, cancel: &Cancel) -> Result<ApiResult<()>> {
        let uri = resolve(path).filter(|_| path.starts_with('/')).map(|(uri, _)| uri);
        let Some(uri) = uri else {
            return Err(CoreError::Argument("寫入只接受 / 開頭的 api.github.com 路徑。".to_owned()));
        };

        let plan = Plan {
            method: Method::Post,
            etag: None,
            follow_redirects: false,
            other_host_timeout: tuning::HTTP_TIMEOUT,
            read: ReadBody::ErrorOnly,
        };
        Ok(to_write_result(self.exchange(token, uri, plan, cancel).await?))
    }

    /// E9：取得 302 的簽名網址後，以不帶 Authorization 的請求下載，只保留最後 `tail_lines` 行。
    /// 下載主機的非 2xx 不經 error_classifier，直接回 OtherError。
    ///
    /// 不帶 If-None-Match（一次性請求，Q27）。api.github.com 的請求用 `HTTP_TIMEOUT`，
    /// 下載主機用 `LOG_DOWNLOAD_TIMEOUT`。下載失敗時「重新呼叫 E9 一次」（spec §4.2 E9）由呼叫端負責。
    /// 結果的 `rate_limit` 取自 api.github.com 的回應（下載主機沒有額度標頭）。
    pub async fn download_job_log_tail(
        &self,
        token: Option<&str>,
        repo_full_name: &str,
        job_id: i64,
        tail_lines: i32,
        cancel: &Cancel,
    ) -> Result<(ApiResult<()>, Vec<String>)> {
        let path = format!("{}/actions/jobs/{job_id}/logs", Self::repo_path(repo_full_name)?);
        let tail = LogTail::new(tail_lines)?;
        let Some((uri, _)) = resolve(&path) else {
            return Err(CoreError::Argument("repo 名稱組不出網址。".to_owned()));
        };

        let plan = Plan {
            method: Method::Get,
            etag: None,
            follow_redirects: true,
            other_host_timeout: tuning::LOG_DOWNLOAD_TIMEOUT,
            read: ReadBody::LogTail(tail),
        };
        let exchange = self.exchange(token, uri, plan, cancel).await?;

        if let Some(failure) = exchange.failure {
            let message = exchange.failure_message.clone();
            return Ok((exchange.into_result(failure, None, None, None, message), Vec::new()));
        }

        if is_success(exchange.status_code) {
            let mut exchange = exchange;
            let lines = match std::mem::take(&mut exchange.body) {
                Body::Lines(lines) => lines,
                Body::Unread | Body::Bytes(_) => Vec::new(),
            };
            return Ok((exchange.into_result(ApiOutcome::Ok, None, None, None, None), lines));
        }

        if Self::is_api_host(&exchange.final_uri) {
            let message = read_error_message(exchange.body.bytes());
            let classification =
                error_classifier::classify(exchange.status_code, |name| exchange.header(name), message.as_deref());
            let outcome = classification.outcome;
            return Ok((exchange.into_result(outcome, None, None, Some(classification), message), Vec::new()));
        }

        // 簽名下載主機的非 2xx 只顯示訊息，不改 repo 狀態、不觸發全域暫停（spec §4.1 錯誤分類的適用範圍）。
        Ok((exchange.into_result(ApiOutcome::OtherError, None, None, None, None), Vec::new()))
    }

    /// `/repos/{owner}/{repo}`，兩段各自編碼。`full_name` 必須是 `owner/repo`。
    pub fn repo_path(full_name: &str) -> Result<String> {
        match full_name.split_once('/') {
            Some((owner, repo)) if is_repo_full_name(full_name) => {
                Ok(format!("/repos/{}/{}", escape_data_string(owner), escape_data_string(repo)))
            }
            _ => Err(CoreError::Argument("repo 名稱必須是 owner/repo 的形式。".to_owned())),
        }
    }

    /// 只有 https、主機是 api.github.com、預設連接埠，才帶 Authorization 與 If-None-Match。
    pub fn is_api_host(uri: &Uri) -> bool {
        uri.is_https() && uri.host() == tuning::API_HOST && uri.is_default_port()
    }

    /// 送出請求並手動跟隨 301／302／307／308（最多 `MAX_REDIRECTS` 次），每個請求寫一行 api.log。
    /// `follow_redirects` 是 `false` 時轉址回應就是最後的回應。
    /// 最後一個非轉址的回應依 `plan.read` 讀內容，讀取時間也算在該請求的逾時內。
    /// 呼叫端取消或遇到 panic 時同樣先寫 api.log，再把錯誤傳出去；
    /// 例外是寫入（非 GET）在交給傳輸層之後被取消：回 NetworkError，不是錯誤（第二階段 spec §5.2）。
    async fn exchange(&self, token: Option<&str>, start: Uri, plan: Plan, cancel: &Cancel) -> Result<Exchange> {
        let mut exchange = Exchange::new(start.clone());
        let mut current = start;
        let mut redirects = 0;

        loop {
            cancel.check()?;

            let to_api = Self::is_api_host(&current);
            let timeout = if to_api { tuning::HTTP_TIMEOUT } else { plan.other_host_timeout };
            // ETag 屬於 api.github.com 的資源；Authorization 只送 api.github.com（spec §4.1 轉址）。
            let request = self.build_request(&current, &plan, token.filter(|_| to_api), to_api);
            let mut deadline = self.time.delay(timeout);
            let started = self.time.timestamp();

            exchange.dispatched = true;
            let sent = attempt_async(async {
                Ok(match race(self.transport.send(request), cancel, &mut deadline).await {
                    Raced::Done(Ok(response)) => Ok(response),
                    Raced::Done(Err(error)) => Err(Interruption::Connection(error)),
                    Raced::Cancelled => Err(Interruption::Cancelled),
                    Raced::TimedOut => Err(Interruption::TimedOut),
                })
            })
            .await;
            let mut response = match sent {
                Ok(Ok(response)) => response,
                Ok(Err(interruption)) => {
                    self.write_log(plan.method, &current, NO_RESPONSE, None, started, None);
                    return exchange.interrupted(plan.method, current, NO_RESPONSE, interruption, timeout);
                }
                Err(panic) => {
                    // 請求已經送出，照樣記一行（spec §14.4 一個請求一行），再原樣傳出。
                    self.write_log(plan.method, &current, NO_RESPONSE, None, started, None);
                    return Err(panic);
                }
            };

            let status = i32::from(response.status);
            let location = location_of(&response.headers).filter(|_| is_followed_redirect(status));
            let headers = ResponseHeaders::from(&response.headers);
            exchange.observe(current.clone(), status, headers.clone(), to_api);

            if plan.follow_redirects && is_followed_redirect(status) {
                self.write_log(plan.method, &current, status, Some(&headers), started, location.clone());

                let target = location.as_deref().and_then(|location| Some((current.join(location)?, location)));
                let Some((target, location)) = target else {
                    return Ok(exchange.fail(ApiOutcome::RedirectError, status, "轉址回應沒有可用的 Location"));
                };

                if status == STATUS_MOVED_PERMANENTLY {
                    // 只回報，不存成之後的輪詢網址（spec §4.1、§5.4）。
                    exchange.moved_to = Some(target.clone());
                }

                if !target.is_https() {
                    let described = SecretRedactor::describe_redirect(&current, location);
                    let message = format!("不跟隨 HTTPS 以外的轉址：{described}");
                    return Ok(exchange.fail(ApiOutcome::RedirectError, status, message));
                }

                if redirects >= tuning::MAX_REDIRECTS {
                    let message = format!("轉址超過 {} 次", tuning::MAX_REDIRECTS);
                    return Ok(exchange.fail(ApiOutcome::RedirectError, status, message));
                }

                redirects += 1;
                current = target;
                continue;
            }

            let read =
                attempt_async(async { Ok(plan.read.read(&mut response, &current, cancel, &mut deadline).await) }).await;

            // 不跟隨的轉址（寫入）照樣在 api.log 記下新位置，方便查「位置改變」的原因。
            // 讀內容時被取消、逾時或 panic 也一樣，記下已收到的狀態碼。
            self.write_log(plan.method, &current, status, Some(&headers), started, location);
            return match read? {
                Ok(body) => {
                    exchange.body = body;
                    Ok(exchange)
                }
                Err(interruption) => exchange.interrupted(plan.method, current, status, interruption, timeout),
            };
        }
    }

    fn build_request(&self, uri: &Uri, plan: &Plan, token: Option<&str>, to_api: bool) -> HttpRequest {
        let mut headers = Headers::new();
        headers.push("Accept", GITHUB_JSON_MEDIA_TYPE);
        headers.push("User-Agent", self.user_agent.as_str());
        headers.push(API_VERSION_HEADER, tuning::API_VERSION);

        if let Some(token) = token.map(str::trim).filter(|token| !token.is_empty()) {
            headers.push("Authorization", format!("Bearer {token}"));
        }

        // 存下什麼就送什麼，不改寫。
        if let Some(etag) = plan.etag.as_deref().filter(|_| to_api) {
            headers.push("If-None-Match", etag);
        }

        HttpRequest { method: plan.method, url: uri.clone(), headers }
    }

    fn write_log(
        &self,
        method: Method,
        url: &Uri,
        status: i32,
        headers: Option<&ResponseHeaders>,
        started: i64,
        redirect_to: Option<String>,
    ) {
        self.log.write(&ApiLogEntry {
            method,
            url: url.clone(),
            status_code: status,
            resource: headers.and_then(|headers| headers.get("x-ratelimit-resource")).map(str::to_owned),
            remaining: headers.and_then(|headers| headers.integer("x-ratelimit-remaining")),
            limit: headers.and_then(|headers| headers.integer("x-ratelimit-limit")),
            elapsed: self.time.elapsed_since(started),
            redirect_to,
            retry_after_seconds: headers.and_then(ResponseHeaders::retry_after_seconds),
        });
    }
}

/// 完整網址與快取鍵；不是 https 或解析不出來時是 `None`。
fn resolve(path_or_absolute_url: &str) -> Option<(Uri, String)> {
    let cache_key = if path_or_absolute_url.starts_with('/') {
        format!("{}{path_or_absolute_url}", tuning::API_BASE_URL)
    } else {
        path_or_absolute_url.to_owned()
    };
    let uri = Uri::parse(&cache_key).filter(Uri::is_https)?;
    Some((uri, cache_key))
}

/// 一次請求要怎麼送、怎麼讀。
struct Plan {
    method: Method,
    etag: Option<String>,
    follow_redirects: bool,
    other_host_timeout: TimeSpan,
    read: ReadBody,
}

/// 最後一個回應的內容怎麼讀。
enum ReadBody {
    /// 304 以外都讀完。
    Bytes,
    /// 寫入：2xx 不讀內容（不解析，也不讓讀內容的逾時把已受理的請求變成「結果不確定」）；其他狀態碼讀內容取 message。
    ErrorOnly,
    /// 2xx 邊讀邊留尾端；api.github.com 的錯誤讀內容取 message；下載主機的錯誤不讀內容。
    LogTail(LogTail),
}

#[derive(Default)]
enum Body {
    #[default]
    Unread,
    Bytes(Vec<u8>),
    Lines(Vec<String>),
}

impl Body {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Bytes(bytes) => bytes,
            Self::Unread | Self::Lines(_) => &[],
        }
    }
}

/// 沒有拿到完整回應的原因。
enum Interruption {
    Cancelled,
    TimedOut,
    /// 連線層錯誤：DNS、連線被拒、TLS、連線中斷。
    Connection(TransportError),
    /// 邊下載邊讀 log 時斷線；.NET 在這裡沒有分類可以寫（`IOException`）。
    LogDownload,
}

impl ReadBody {
    async fn read(
        self,
        response: &mut HttpResponse,
        uri: &Uri,
        cancel: &Cancel,
        deadline: &mut BoxFuture<'static, ()>,
    ) -> std::result::Result<Body, Interruption> {
        let status = i32::from(response.status);
        let body = response.body.as_mut();
        let skip = match self {
            Self::Bytes => status == STATUS_NOT_MODIFIED,
            Self::ErrorOnly => is_success(status),
            Self::LogTail(_) => !is_success(status) && !GitHubClient::is_api_host(uri),
        };
        if skip {
            return Ok(Body::Unread);
        }

        if let Self::LogTail(mut tail) = self
            && is_success(status)
        {
            let read = read_chunks(body, cancel, deadline, |chunk| tail.feed(chunk)).await;
            return match read {
                Ok(()) => Ok(Body::Lines(tail.finish())),
                Err(Interruption::Connection(_)) => Err(Interruption::LogDownload),
                Err(interruption) => Err(interruption),
            };
        }

        let mut bytes = Vec::new();
        read_chunks(body, cancel, deadline, |chunk| bytes.extend_from_slice(chunk)).await?;
        Ok(Body::Bytes(bytes))
    }
}

async fn read_chunks(
    body: &mut dyn HttpBody,
    cancel: &Cancel,
    deadline: &mut BoxFuture<'static, ()>,
    mut sink: impl FnMut(&[u8]),
) -> std::result::Result<(), Interruption> {
    loop {
        // 內容已經在緩衝區時 race 先看到「完成」，所以另外檢查取消（.NET 的串流每次讀取前也會）。
        if cancel.is_cancelled() {
            return Err(Interruption::Cancelled);
        }
        match race(body.chunk(), cancel, &mut *deadline).await {
            Raced::Done(Ok(Some(chunk))) => sink(&chunk),
            Raced::Done(Ok(None)) => return Ok(()),
            Raced::Done(Err(error)) => return Err(Interruption::Connection(error)),
            Raced::Cancelled => return Err(Interruption::Cancelled),
            Raced::TimedOut => return Err(Interruption::TimedOut),
        }
    }
}

/// 一次請求（含轉址）的過程與結果。
struct Exchange {
    failure: Option<ApiOutcome>,
    failure_message: Option<String>,
    status_code: i32,
    final_uri: Uri,
    /// 最後一個回應的標頭。
    final_headers: Option<ResponseHeaders>,
    /// 最後一個 api.github.com 回應的標頭：額度、權限、SSO 等取自這裡。
    last_api: Option<ResponseHeaders>,
    moved_to: Option<Uri>,
    /// 至少一個請求已交給傳輸層。
    dispatched: bool,
    deprecated: bool,
    /// 最後一個非轉址回應讀出的內容。
    body: Body,
}

impl Exchange {
    fn new(start: Uri) -> Self {
        Self {
            failure: None,
            failure_message: None,
            status_code: NO_RESPONSE,
            final_uri: start,
            final_headers: None,
            last_api: None,
            moved_to: None,
            dispatched: false,
            deprecated: false,
            body: Body::Unread,
        }
    }

    fn observe(&mut self, uri: Uri, status: i32, headers: ResponseHeaders, from_api: bool) {
        self.final_uri = uri;
        self.status_code = status;
        if from_api {
            // 版本接近停止支援時 GitHub 會帶 Deprecation／Sunset（spec §4.1）。
            self.deprecated |= headers.has("Deprecation") || headers.has("Sunset");
            self.last_api = Some(headers.clone());
        }
        self.final_headers = Some(headers);
    }

    fn fail(mut self, outcome: ApiOutcome, status: i32, message: impl Into<String>) -> Self {
        self.status_code = status;
        self.failure = Some(outcome);
        self.failure_message = Some(message.into());
        self
    }

    /// 連線層錯誤與用戶端逾時都算 NetworkError（spec §6.4 網路中斷）。呼叫端自己取消的不算，回 [`CoreError::Cancelled`]；
    /// 寫入一交給傳輸層就可能已經生效，被取消也算 NetworkError，讓引擎當成「結果不確定」。
    fn interrupted(
        mut self,
        method: Method,
        uri: Uri,
        status: i32,
        interruption: Interruption,
        timeout: TimeSpan,
    ) -> Result<Self> {
        let message = match interruption {
            Interruption::Cancelled if method == Method::Get => return Err(CoreError::Cancelled),
            Interruption::Cancelled => "送出後被取消".to_owned(),
            Interruption::TimedOut => format!("逾時（{} 秒）", timeout.total_seconds()),
            Interruption::Connection(error) => format!("連線失敗（{}）", connection_error_name(&error)),
            Interruption::LogDownload => "連線中斷".to_owned(),
        };
        self.final_uri = uri;
        Ok(self.fail(ApiOutcome::NetworkError, status, message))
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.final_headers.as_ref()?.get(name)
    }

    fn into_result<T>(
        self,
        outcome: ApiOutcome,
        value: Option<T>,
        cache_entry: Option<HttpCacheEntry>,
        classification: Option<ErrorClassification>,
        message: Option<String>,
    ) -> ApiResult<T> {
        let api = self.last_api.unwrap_or_default();
        let header = |name: &str| api.get(name).map(str::to_owned);
        ApiResult {
            outcome,
            value,
            status_code: self.status_code,
            rate_limit: api.rate_limit(),
            cache_entry,
            moved_to: self.moved_to,
            limit_kind: classification.and_then(|found| found.limit_kind),
            retry_wait: classification.and_then(|found| found.wait),
            has_retry_after: classification.is_some_and(|found| found.has_retry_after),
            insufficient_permission: classification.is_some_and(|found| found.insufficient_permission),
            accepted_permissions: header("X-Accepted-GitHub-Permissions"),
            oauth_scopes: header("X-OAuth-Scopes"),
            accepted_oauth_scopes: header("X-Accepted-OAuth-Scopes"),
            message,
            poll_interval: api.poll_interval(),
            deprecated: self.deprecated,
            sso: header("X-GitHub-SSO"),
            write_rejected: classification.and_then(|found| found.write_rejected),
            dispatched: self.dispatched,
        }
    }
}

/// 傳輸層的訊息可能帶任何東西（網址、token），結果裡只放像分類名稱的一個英文字。
/// `iigy-win` 用的是 .NET `HttpRequestError` 的名稱（例如 `NameResolutionError`），寫出來的訊息和 C# 版一樣。
fn connection_error_name(error: &TransportError) -> &str {
    const LONGEST_NAME: usize = 40;
    let name = error.message.as_str();
    let is_name = !name.is_empty() && name.len() <= LONGEST_NAME && name.bytes().all(|b| b.is_ascii_alphabetic());
    if is_name { name } else { "Unknown" }
}

/// `Location` 標頭的原文；沒有或空白時是 `None`。
fn location_of(headers: &Headers) -> Option<String> {
    headers.get("Location").map(str::trim).filter(|location| !location.is_empty()).map(str::to_owned)
}

fn to_result<T: ResponseBody>(
    exchange: Exchange,
    cache_key: String,
    cached: Option<HttpCacheEntry>,
    item_ids: Option<ItemIds<'_, T>>,
) -> ApiResult<T> {
    if let Some(failure) = exchange.failure {
        let message = exchange.failure_message.clone();
        return exchange.into_result(failure, None, None, None, message);
    }

    let status = exchange.status_code;
    if status == STATUS_NOT_MODIFIED {
        // 304 不保證帶 Link：交回快取中原有的項目，呼叫端用存下的 next 繼續（spec §4.1 分頁）。
        return exchange.into_result(ApiOutcome::NotModified, None, cached, None, None);
    }

    if is_success(status) {
        return match deserialize::<T>(status, exchange.body.bytes()) {
            Ok(value) => {
                let entry = HttpCacheEntry {
                    url: cache_key,
                    etag: exchange.header("ETag").map(str::to_owned),
                    next_url: link_header::next(exchange.header("Link")),
                    item_ids: item_ids.map(|read| read(&value)),
                };
                exchange.into_result(ApiOutcome::Ok, Some(value), Some(entry), None, None)
            }
            // JSON 錯誤時丟棄回應、不更新 ETag（spec §15）。
            Err(message) => exchange.into_result(ApiOutcome::ParseError, None, None, None, Some(message)),
        };
    }

    let message = read_error_message(exchange.body.bytes());
    if !GitHubClient::is_api_host(&exchange.final_uri) {
        // 錯誤分類只用在 api.github.com 的回應（spec §4.1）。
        return exchange.into_result(ApiOutcome::OtherError, None, None, None, message);
    }

    let classification = error_classifier::classify(status, |name| exchange.header(name), message.as_deref());
    exchange.into_result(classification.outcome, None, None, Some(classification), message)
}

/// 寫入的結果：2xx 一律受理、不看內容；其他狀態碼照第二階段 spec §3.3 分類。不帶快取項。
fn to_write_result(exchange: Exchange) -> ApiResult<()> {
    if let Some(failure) = exchange.failure {
        let message = exchange.failure_message.clone();
        return exchange.into_result(failure, None, None, None, message);
    }

    if is_success(exchange.status_code) {
        return exchange.into_result(ApiOutcome::Ok, None, None, None, None);
    }

    // 寫入只送 api.github.com、不跟隨轉址，最後的回應一定來自 api.github.com，可以直接分類。
    let message = read_error_message(exchange.body.bytes());
    let classification =
        error_classifier::classify_write(exchange.status_code, |name| exchange.header(name), message.as_deref());
    exchange.into_result(classification.outcome, None, None, Some(classification), message)
}

/// 2xx 的內容轉成 `T`。204 或空白內容：見 [`ResponseBody::empty`]。
/// JSON 字面值 null 也算錯誤（呼叫端拿到 Ok 就能直接使用 `value`）。
fn deserialize<T: ResponseBody>(status: i32, body: &[u8]) -> std::result::Result<T, String> {
    if status == STATUS_NO_CONTENT || is_blank_json(body) {
        return T::empty().ok_or_else(|| "回應沒有內容".to_owned());
    }

    match serde_json::from_slice::<Option<T>>(body) {
        Ok(Some(value)) => Ok(value),
        Ok(None) => Err("JSON 內容是 null".to_owned()),
        Err(error) => Err(format!("JSON 格式錯誤：{}", describe_json_error(&error))),
    }
}

/// serde 在型別不符時會把收到的值寫進訊息；訊息會進 error.log，所以只留位置（.NET 的訊息也不含值）。
fn describe_json_error(error: &serde_json::Error) -> String {
    match error.classify() {
        Category::Data => format!("unexpected value type at line {} column {}", error.line(), error.column()),
        Category::Io | Category::Syntax | Category::Eof => error.to_string(),
    }
}

/// 錯誤回應內容的 message；不是 JSON 物件或沒有 message 時是 `None`。
fn read_error_message(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<Option<ErrorDto>>(body).ok()??.message
}

/// 內容是空白時視為沒有內容（spec §4.1：列表回 204 或空白內容當 0 筆）。
fn is_blank_json(body: &[u8]) -> bool {
    body.iter().all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
}

fn is_success(status: i32) -> bool {
    (SUCCESS_MIN..=SUCCESS_MAX).contains(&status)
}

fn is_followed_redirect(status: i32) -> bool {
    matches!(status, STATUS_MOVED_PERMANENTLY | STATUS_FOUND | STATUS_TEMPORARY_REDIRECT | STATUS_PERMANENT_REDIRECT)
}

/// 回應標頭的快照（名稱不分大小寫）；同名的合成一個，以逗號分隔。回應釋放之後仍可讀。
#[derive(Clone, Default)]
struct ResponseHeaders(Vec<(String, String)>);

impl From<&Headers> for ResponseHeaders {
    fn from(headers: &Headers) -> Self {
        let mut merged: Vec<(String, String)> = Vec::new();
        for (name, value) in headers.iter() {
            match merged.iter_mut().find(|(known, _)| known.eq_ignore_ascii_case(name)) {
                Some((_, values)) => {
                    values.push_str(", ");
                    values.push_str(value);
                }
                None => merged.push((name.to_owned(), value.to_owned())),
            }
        }
        Self(merged)
    }
}

impl ResponseHeaders {
    fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    fn integer(&self, name: &str) -> Option<i32> {
        parse_integer(self.get(name)?)
    }

    fn retry_after_seconds(&self) -> Option<i32> {
        error_classifier::parse_retry_after(self.get("retry-after")).map(|wait| wait.total_seconds() as i32)
    }

    /// x-poll-interval 的秒數；不是正整數時不理會。
    fn poll_interval(&self) -> Option<TimeSpan> {
        self.integer("x-poll-interval")
            .filter(|seconds| *seconds > 0)
            .map(|seconds| TimeSpan::from_secs(seconds.into()))
    }

    /// x-ratelimit-* 與 Date；全部都沒有（或都解析不出來）時是 `None`。
    fn rate_limit(&self) -> Option<RateLimitSnapshot> {
        let snapshot = RateLimitSnapshot {
            limit: self.integer("x-ratelimit-limit"),
            remaining: self.integer("x-ratelimit-remaining"),
            used: self.integer("x-ratelimit-used"),
            reset_epoch: self.get("x-ratelimit-reset").and_then(parse_integer),
            resource: self.get("x-ratelimit-resource").map(str::to_owned),
            server_date: error_classifier::parse_http_date(self.get("Date")),
        };
        let empty = RateLimitSnapshot {
            limit: None,
            remaining: None,
            used: None,
            reset_epoch: None,
            resource: None,
            server_date: None,
        };
        (snapshot != empty).then_some(snapshot)
    }
}
