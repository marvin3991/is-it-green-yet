//! HTTP 傳輸層：非同步的 WinHTTP（C# 版的 `SocketsHttpHandler { AllowAutoRedirect = false }`）。
//!
//! TLS、憑證驗證與代理伺服器（含 PAC）用 Windows 的設定。轉址、cookie、自動驗證都關掉，不要求壓縮：
//! 轉址與逾時由 `github::client` 處理。寫入絕不重送，重送一次就可能生效兩次；讀取只有一種情況會重送（[`MAX_GET_RETRIES`]）。
//!
//! # 一個請求的生命週期
//!
//! WinHTTP 的非同步操作一次只有一個，完成時在它自己的執行緒池（也可能就在呼叫它的函式裡）呼叫 [`on_status`]，
//! 把結果放進 [`Shared`] 並喚醒等待的工作，所以不必替每個請求開執行緒，也不綁定哪一種非同步執行環境。
//!
//! 丟掉 future、回應或內容就會關閉請求的控制代碼，WinHTTP 隨之中止請求。但關閉是非同步的：之後仍可能有回呼、
//! 仍可能寫進讀取緩衝區，直到 `HANDLE_CLOSING`。因此回呼的 context 自己握著 [`Shared`] 的一份參考，
//! 讀取緩衝區也放在 [`Shared`] 裡，都要到 `HANDLE_CLOSING` 才放掉（WinHttpCloseHandle 文件的約定）。

use std::ffi::c_void;
use std::future::poll_fn;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::task::{Poll, Waker};

use iigy_core::http::{Headers, HttpBody, HttpRequest, HttpResponse, HttpTransport, Method, TransportError};
use iigy_core::time::TimeSpan;
use iigy_core::{BoxFuture, tuning};
use parking_lot::Mutex;
use windows_sys::Win32::Networking::WinHttp::*;

use crate::environment_proxy;
use crate::os_error;
use crate::wide::wide;

/// 設計選擇：WinHTTP 自己的逾時只當保險，要比呼叫端最長的逾時（下載 log 的 `LOG_DOWNLOAD_TIMEOUT`）晚，
/// 讓逾時一律由呼叫端判定。預設值（連線 60 秒、收標頭 90 秒、每次收送 30 秒）會搶先。
const SAFETY_TIMEOUT: TimeSpan = TimeSpan::from_ticks(tuning::LOG_DOWNLOAD_TIMEOUT.ticks() * 2);

/// WinHttpSetTimeouts 的 0 是不限時間。解析名稱沒有設逾時：文件說設了可能要多一條執行緒。
const NO_TIMEOUT: i32 = 0;

/// 設計選擇：一次最多讀這麼多；下載大的 log 時記憶體才有上限。WinHTTP 內部的緩衝區是 8 KB，不要比它小（WinHttpReadData 文件）。
const MAX_CHUNK_BYTES: u32 = 64 * 1024;

/// GET 送出後對方沒有回應就正常關閉連線時，換一條連線重送的次數。閒置的連線剛好在這時被對方關掉就會這樣，
/// `SocketsHttpHandler` 也自己重送 3 次（實測：同一個伺服器收到 1＋3 次；POST 與連線被重設時都不重送）。
const MAX_GET_RETRIES: usize = 3;

/// 不會有內容的狀態碼：就算標頭寫了 Content-Length 也一樣（RFC 9110 §8.6）。
const STATUS_NO_CONTENT: u16 = 204;
const STATUS_NOT_MODIFIED: u16 = 304;

/// 只訂閱用得到的通知：每一種操作的完成，以及控制代碼的關閉（WINHTTP_CALLBACK_FLAG_HANDLES 是建立加關閉，要一起訂閱）。
const NOTIFICATIONS: u32 = WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE
    | WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE
    | WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE
    | WINHTTP_CALLBACK_STATUS_READ_COMPLETE
    | WINHTTP_CALLBACK_STATUS_REQUEST_ERROR
    | WINHTTP_CALLBACK_STATUS_HANDLE_CREATED
    | WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING;

/// 所有請求共用一個 session：連線可以重複使用，代理設定也只查一次。
pub struct WinHttpTransport {
    session: Arc<Handle>,
}

impl WinHttpTransport {
    pub fn new() -> iigy_core::Result<Self> {
        Self::with_environment(|name| std::env::var(name).ok())
    }

    /// `read` 讀環境變數：指定了代理時照它，否則用 Windows 的設定。
    fn with_environment(read: impl Fn(&str) -> Option<String>) -> iigy_core::Result<Self> {
        let proxy = environment_proxy::find(read);
        let access =
            if proxy.is_some() { WINHTTP_ACCESS_TYPE_NAMED_PROXY } else { WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY };
        let bypass = proxy.as_ref().and_then(|proxy| proxy.bypass.as_deref()).map(wide);
        let server = proxy.as_ref().map(|proxy| wide(&proxy.server));
        let pointer = |text: &Option<Vec<u16>>| text.as_ref().map_or(ptr::null(), |text| text.as_ptr());
        // 不給 User-Agent：由請求的標頭決定，沒有就不送。
        // SAFETY: 三個字串都可以是 null，不是的以 0 結尾。
        let session =
            unsafe { WinHttpOpen(ptr::null(), access, pointer(&server), pointer(&bypass), WINHTTP_FLAG_ASYNC) };
        let session = Handle::new(session).ok_or_else(os_error::last)?;

        let timeout = i32::try_from(SAFETY_TIMEOUT.ticks() / TimeSpan::TICKS_PER_MILLISECOND).expect("minutes");
        // SAFETY: 控制代碼有效。
        if unsafe { WinHttpSetTimeouts(session.raw(), NO_TIMEOUT, timeout, timeout, timeout) } == 0 {
            return Err(os_error::last());
        }
        session
            .set_u32(WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT, timeout.cast_unsigned())
            .map_err(os_error::from_code)?;

        // Windows 10 的 WinHTTP 沒有 TLS 1.3，整個選項會被拒絕，退回只用 1.2。
        const TLS_1_2: u32 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
        session
            .set_u32(WINHTTP_OPTION_SECURE_PROTOCOLS, TLS_1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3)
            .or_else(|_| session.set_u32(WINHTTP_OPTION_SECURE_PROTOCOLS, TLS_1_2))
            .map_err(os_error::from_code)?;

        // HTTP/2 只是比較省連線；設不成就用 HTTP/1.1。
        let _ = session.set_u32(WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL, WINHTTP_PROTOCOL_FLAG_HTTP2);

        // 之後建立的請求都會繼承這個回呼。
        // SAFETY: 控制代碼有效；`on_status` 是函式，程式執行期間一直在。
        let previous = unsafe { WinHttpSetStatusCallback(session.raw(), Some(on_status), NOTIFICATIONS, 0) };
        // 失敗時回傳的不是 null，而是 WINHTTP_INVALID_STATUS_CALLBACK（-1）；沒有前一個回呼時是 null。
        if previous.is_some() {
            return Err(os_error::last());
        }
        Ok(Self { session: Arc::new(session) })
    }
}

impl HttpTransport for WinHttpTransport {
    fn send(&self, request: HttpRequest) -> BoxFuture<'static, Result<HttpResponse, TransportError>> {
        let session = self.session.clone();
        Box::pin(async move { exchange(session, &request).await })
    }
}

async fn exchange(session: Arc<Handle>, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
    let retries = if request.method == Method::Get { MAX_GET_RETRIES } else { 0 };
    for _ in 0..retries {
        match exchange_once(session.clone(), request).await {
            Err(error) if error.message == RESPONSE_ENDED => {}
            result => return result,
        }
    }
    exchange_once(session, request).await
}

async fn exchange_once(session: Arc<Handle>, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
    let exchange = Exchange::open(session, request)?;
    exchange.send()?;
    exchange.expect(|event| matches!(event, Event::RequestSent)).await?;
    exchange.receive()?;
    exchange.expect(|event| matches!(event, Event::HeadersAvailable)).await?;
    if request.url.is_https() && exchange.is_proxy_response() {
        return Err(TransportError::new(PROXY_TUNNEL_ERROR));
    }

    let status = exchange.status()?;
    let headers = exchange.headers()?;
    let expected = expected_length(status, &headers);
    let body = Body { exchange: Some(exchange), phase: Phase::Idle, received: 0, expected };
    Ok(HttpResponse { status, headers, body: Box::new(body) })
}

/// Content-Length 寫的長度；由別的方式決定結尾、或本來就沒有內容時是 `None`。
fn expected_length(status: u16, headers: &Headers) -> Option<u64> {
    if matches!(status, STATUS_NO_CONTENT | STATUS_NOT_MODIFIED) || headers.contains("Transfer-Encoding") {
        return None;
    }
    headers.get("Content-Length")?.trim().parse().ok()
}

// ── 控制代碼 ─────────────────────────────────────────────────────────

/// 一個 HINTERNET，丟掉時關閉。
struct Handle(NonNull<c_void>);

// SAFETY: HINTERNET 不屬於哪一條執行緒，WinHTTP 的函式可以從任何執行緒呼叫。
unsafe impl Send for Handle {}
// SAFETY: 同上；共用的 session 只拿來建立連線，WinHTTP 自己有鎖。
unsafe impl Sync for Handle {}

impl Handle {
    fn new(raw: *mut c_void) -> Option<Self> {
        NonNull::new(raw).map(Self)
    }

    fn raw(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// 失敗時是錯誤碼。
    fn set_u32(&self, option: u32, value: u32) -> Result<(), u32> {
        // SAFETY: 這些選項的值都是 DWORD，長度就是它的大小。
        let set =
            unsafe { WinHttpSetOption(self.raw(), option, ptr::from_ref(&value).cast(), size_of::<u32>() as u32) };
        if set == 0 { Err(os_error::last_code()) } else { Ok(()) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: 控制代碼有效，由這裡擁有，只關這一次。進行中的非同步操作會被中止，見模組說明。
        unsafe { WinHttpCloseHandle(self.raw()) };
    }
}

/// 進行中的一個請求。欄位依宣告的順序丟掉：先關請求，再關它的上層。
struct Exchange {
    request: Handle,
    _connection: Handle,
    _session: Arc<Handle>,
    shared: Arc<Shared>,
}

impl Exchange {
    fn open(session: Arc<Handle>, request: &HttpRequest) -> Result<Self, TransportError> {
        let header_lines = header_lines(request)?;
        let url = &request.url;
        let host = wide(url.host());
        // SAFETY: session 有效，主機名稱以 0 結尾。
        let connection = Handle::new(unsafe { WinHttpConnect(session.raw(), host.as_ptr(), url.port(), 0) })
            .ok_or_else(last_transport_error)?;

        let verb = wide(request.method.as_str());
        let path = wide(&url.path_and_query());
        // 路徑已經編碼好（`Uri`），不讓 WinHTTP 再改寫。
        let flags = WINHTTP_FLAG_ESCAPE_DISABLE
            | WINHTTP_FLAG_ESCAPE_DISABLE_QUERY
            | if url.is_https() { WINHTTP_FLAG_SECURE } else { 0 };
        // SAFETY: 連線有效，字串都以 0 結尾；null 是預設的 HTTP 版本、沒有 Referer、不送 Accept。
        let handle = unsafe {
            WinHttpOpenRequest(
                connection.raw(),
                verb.as_ptr(),
                path.as_ptr(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                flags,
            )
        };
        let handle = Handle::new(handle).ok_or_else(last_transport_error)?;

        // Authorization 由呼叫端決定送給誰：不自動登入、不記 cookie，轉址也交回去判斷。
        let disabled = WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_AUTHENTICATION;
        handle.set_u32(WINHTTP_OPTION_DISABLE_FEATURE, disabled).map_err(transport_error)?;

        if url.is_https() {
            // 對方問「有沒有用戶端憑證」時回答沒有，照常連線（同 .NET）；不先說好的話，WinHTTP 會直接失敗
            // （ERROR_WINHTTP_CLIENT_AUTH_CERT_NEEDED，2026-12-24 用本機的 TLS 伺服器實測）。
            // SAFETY: 這個選項用 null 表示沒有憑證（WINHTTP_NO_CLIENT_CERT_CONTEXT），長度是 0。
            let set = unsafe { WinHttpSetOption(handle.raw(), WINHTTP_OPTION_CLIENT_CERT_CONTEXT, ptr::null(), 0) };
            if set == 0 {
                return Err(last_transport_error());
            }
        }

        let shared = Arc::new(Shared::default());
        let context = Arc::into_raw(shared.clone()).expose_provenance();
        // SAFETY: 這個選項的值是 DWORD_PTR，長度就是它的大小。
        let set = unsafe {
            WinHttpSetOption(
                handle.raw(),
                WINHTTP_OPTION_CONTEXT_VALUE,
                ptr::from_ref(&context).cast(),
                size_of::<usize>() as u32,
            )
        };
        if set == 0 {
            let error = last_transport_error();
            // SAFETY: 沒有設定成功，`on_status` 不會拿到這個指標，由這裡收回剛剛交出去的那一份。
            drop(unsafe { Arc::from_raw(ptr::with_exposed_provenance::<Shared>(context)) });
            return Err(error);
        }

        if !header_lines.is_empty() {
            // SAFETY: 請求有效；長度是 UTF-16 單位的數量，不含結尾的 0。
            let added = unsafe {
                WinHttpAddRequestHeaders(
                    handle.raw(),
                    header_lines.as_ptr(),
                    header_lines.len() as u32,
                    WINHTTP_ADDREQ_FLAG_ADD,
                )
            };
            if added == 0 {
                return Err(last_transport_error());
            }
        }
        Ok(Self { request: handle, _connection: connection, _session: session, shared })
    }

    /// 送出請求。一律沒有內容；POST 要送出 `Content-Length: 0`（WinHTTP 依總長度 0 自己加上）。
    fn send(&self) -> Result<(), TransportError> {
        // 這個參數會取代已經設定的 context，要傳同一個值。
        let context = Arc::as_ptr(&self.shared).expose_provenance();
        // SAFETY: 請求有效；沒有額外的標頭與內容，指標是 null、長度是 0。
        started(unsafe { WinHttpSendRequest(self.request.raw(), ptr::null(), 0, ptr::null(), 0, 0, context) })
    }

    fn receive(&self) -> Result<(), TransportError> {
        // SAFETY: 請求有效，已經送出；第二個參數保留未用。
        started(unsafe { WinHttpReceiveResponse(self.request.raw(), ptr::null_mut()) })
    }

    fn query_data_available(&self) -> Result<(), TransportError> {
        // SAFETY: 請求有效；非同步時第二個參數一定要是 null，結果由回呼給。
        started(unsafe { WinHttpQueryDataAvailable(self.request.raw(), ptr::null_mut()) })
    }

    fn read_data(&self, length: u32) -> Result<(), TransportError> {
        let buffer = ReadBuffer::new(length as usize);
        let target = buffer.as_ptr();
        self.shared.slot.lock().buffer = Some(buffer);
        // SAFETY: 緩衝區有 `length` 個 byte，由 `shared` 擁有，而回呼的 context 握著 `shared` 直到 HANDLE_CLOSING，
        // 所以 WinHTTP 寫入期間一定還在；讀完（READ_COMPLETE）之前沒有別人碰它。非同步時最後一個參數一定要是 null。
        let result = started(unsafe { WinHttpReadData(self.request.raw(), target.cast(), length, ptr::null_mut()) });
        if result.is_err() {
            // 沒有開始，不會有回呼。
            self.shared.slot.lock().buffer = None;
        }
        result
    }

    /// 等目前這個操作的結果；不是預期的那一種就是失敗。
    async fn expect(&self, expected: impl Fn(&Event) -> bool) -> Result<Event, TransportError> {
        match self.shared.next_event().await {
            Event::Failed(code) => Err(transport_error(code)),
            event if expected(&event) => Ok(event),
            _ => Err(TransportError::new(UNKNOWN)),
        }
    }

    /// 收到的是代理伺服器對 CONNECT 的回答（4xx、5xx），不是網站的回應。WinHTTP 照樣當成回應交出來，但它沒有加密，
    /// 也不是網站說的：連 https 時不能拿它判斷 token 或 run 的狀態。問不到時當成不是。
    fn is_proxy_response(&self) -> bool {
        let mut value = 0u32;
        let mut length = size_of::<u32>() as u32;
        // SAFETY: 標頭已經收到；這個選項的值是 BOOL，長度就是它的大小。
        let read = unsafe {
            WinHttpQueryOption(
                self.request.raw(),
                WINHTTP_OPTION_IS_PROXY_CONNECT_RESPONSE,
                (&raw mut value).cast(),
                &mut length,
            )
        };
        read != 0 && value != 0
    }

    fn status(&self) -> Result<u16, TransportError> {
        let mut status = 0u32;
        let mut length = size_of::<u32>() as u32;
        // SAFETY: 標頭已經收到；FLAG_NUMBER 的結果是 DWORD，長度就是它的大小；其他指標可以是 null。
        let read = unsafe {
            WinHttpQueryHeaders(
                self.request.raw(),
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                (&raw mut status).cast(),
                &mut length,
                ptr::null_mut(),
            )
        };
        if read == 0 {
            return Err(last_transport_error());
        }
        u16::try_from(status).map_err(|_| TransportError::new(UNKNOWN))
    }

    /// 全部的標頭。同名的保留收到的順序；WinHTTP 會把它認得的標頭排到前面，不同名的順序不保證。
    /// 非 ASCII 的值由 WinHTTP 用系統字碼頁解碼（.NET 用 Latin-1）；GitHub 的標頭都是 ASCII。
    fn headers(&self) -> Result<Headers, TransportError> {
        let query = |buffer: *mut u16, bytes: &mut u32| {
            // SAFETY: 標頭已經收到；`bytes` 是緩衝區的長度，緩衝區是 null 時只回報需要的長度。
            unsafe {
                WinHttpQueryHeaders(
                    self.request.raw(),
                    WINHTTP_QUERY_RAW_HEADERS_CRLF,
                    ptr::null(),
                    buffer.cast(),
                    bytes,
                    ptr::null_mut(),
                )
            }
        };
        let mut bytes = 0;
        // 只問長度，一定會「失敗」。
        query(ptr::null_mut(), &mut bytes);
        let mut buffer = vec![0u16; bytes as usize / size_of::<u16>()];
        if buffer.is_empty() || query(buffer.as_mut_ptr(), &mut bytes) == 0 {
            return Err(last_transport_error());
        }
        // 成功時回報的長度不含結尾的 0。
        buffer.truncate(bytes as usize / size_of::<u16>());
        Ok(parse_headers(&String::from_utf16_lossy(&buffer)))
    }
}

/// 第一行是狀態行，之後每行一個 `名稱: 值`。
fn parse_headers(raw: &str) -> Headers {
    raw.split("\r\n")
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect()
}

/// 要加上的標頭，一行一個。名稱或值含控制字元或非 ASCII 字元時整個請求不送：
/// 換行會變成另一個標頭；.NET 也拒絕這兩種。
fn header_lines(request: &HttpRequest) -> Result<Vec<u16>, TransportError> {
    let mut lines = String::new();
    for (name, value) in request.headers.iter() {
        let valid_name = !name.is_empty() && name.bytes().all(|b| b.is_ascii_graphic() && b != b':');
        let valid_value = value.bytes().all(|b| b == b' ' || b == b'\t' || b.is_ascii_graphic());
        if !valid_name || !valid_value {
            return Err(TransportError::new(UNKNOWN));
        }
        lines.push_str(name);
        lines.push_str(": ");
        lines.push_str(value);
        lines.push_str("\r\n");
    }
    Ok(lines.encode_utf16().collect())
}

fn started(result: i32) -> Result<(), TransportError> {
    if result == 0 { Err(last_transport_error()) } else { Ok(()) }
}

// ── 回呼 ─────────────────────────────────────────────────────────────

/// 一個操作的結果。
#[derive(Debug)]
enum Event {
    RequestSent,
    HeadersAvailable,
    /// 0 表示內容結束。
    DataAvailable(u32),
    ReadComplete(u32),
    /// ERROR_WINHTTP_* 錯誤碼。
    Failed(u32),
}

/// 回呼與等待的工作共用的狀態。
#[derive(Default)]
struct Shared {
    slot: Mutex<Slot>,
}

#[derive(Default)]
struct Slot {
    event: Option<Event>,
    waker: Option<Waker>,
    /// 進行中的讀取寫進這裡。
    buffer: Option<ReadBuffer>,
}

impl Shared {
    fn complete(&self, event: Event) {
        let waker = {
            let mut slot = self.slot.lock();
            slot.event = Some(event);
            slot.waker.take()
        };
        // 在鎖外喚醒：waker 可以是任何程式。
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// 等下一個結果。中途被丟掉的話，結果留著給下一次等待。
    async fn next_event(&self) -> Event {
        poll_fn(|cx| {
            let mut slot = self.slot.lock();
            match slot.event.take() {
                Some(event) => Poll::Ready(event),
                None => {
                    slot.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}

/// WinHTTP 的狀態回呼：可能在任何執行緒上，也可能就在呼叫 WinHTTP 的函式裡（所以呼叫 WinHTTP 時不能握著 `Shared` 的鎖）。
/// 不能 panic：跨過 FFI 會結束整個程式。
unsafe extern "system" fn on_status(
    _handle: *mut c_void,
    context: usize,
    status: u32,
    information: *mut c_void,
    length: u32,
) {
    // session、連線，以及還沒設定 context 的請求。
    if context == 0 {
        return;
    }
    let shared = ptr::with_exposed_provenance::<Shared>(context);
    let event = match status {
        WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING => {
            // SAFETY: 這個指標來自 `Exchange::open` 的 `Arc::into_raw`；HANDLE_CLOSING 每個控制代碼只有一次，
            // 而且是最後一個回呼，之後 WinHTTP 不再用 context，也不再寫緩衝區，由這裡收回那一份參考。
            drop(unsafe { Arc::from_raw(shared) });
            return;
        }
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE => Event::RequestSent,
        WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE => Event::HeadersAvailable,
        // SAFETY: 這個狀態的 `information` 指向一個 DWORD：可以讀的長度。
        WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE => Event::DataAvailable(unsafe { information.cast::<u32>().read() }),
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE => Event::ReadComplete(length),
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => {
            // SAFETY: 這個狀態的 `information` 指向一個 WINHTTP_ASYNC_RESULT。
            Event::Failed(unsafe { information.cast::<WINHTTP_ASYNC_RESULT>().read() }.dwError)
        }
        _ => return,
    };
    // SAFETY: context 握著的那一份參考到 HANDLE_CLOSING 才放掉，它是最後一個回呼，不會和這裡同時發生。
    unsafe { &*shared }.complete(event);
}

/// 讀取緩衝區。交給 WinHTTP 的指標就是擁有它的指標，寫入期間不經過任何 Rust 的參考。
struct ReadBuffer(NonNull<[u8]>);

// SAFETY: 就是一塊自己擁有的記憶體，不屬於哪一條執行緒。
unsafe impl Send for ReadBuffer {}

impl ReadBuffer {
    fn new(length: usize) -> Self {
        let buffer = Box::into_raw(vec![0u8; length].into_boxed_slice());
        Self(NonNull::new(buffer).expect("a box is never null"))
    }

    fn as_ptr(&self) -> *mut u8 {
        self.0.as_ptr().cast()
    }

    /// 前 `length` 個 byte。只能在讀取完成之後呼叫。
    fn into_vec(self, length: usize) -> Vec<u8> {
        let raw = self.0.as_ptr();
        std::mem::forget(self);
        // SAFETY: 指標來自 `new` 的 `Box::into_raw`；`self` 已經 forget，不會再釋放一次。
        let mut bytes = unsafe { Box::from_raw(raw) }.into_vec();
        bytes.truncate(length);
        bytes
    }
}

impl Drop for ReadBuffer {
    fn drop(&mut self) {
        // SAFETY: 指標來自 `new` 的 `Box::into_raw`，只釋放這一次。
        drop(unsafe { Box::from_raw(self.0.as_ptr()) });
    }
}

// ── 內容 ─────────────────────────────────────────────────────────────

struct Body {
    /// 讀完或失敗就放掉，連線才能早一點給下一個請求用。
    exchange: Option<Exchange>,
    phase: Phase,
    received: u64,
    expected: Option<u64>,
}

/// 讀到哪一步。`chunk` 的 future 可能在等待途中被丟掉、之後再呼叫一次，所以記在這裡，不能同時開始兩個操作。
enum Phase {
    Idle,
    /// 等 WinHTTP 說有多少可以讀。
    Querying,
    Reading,
    Finished,
    Failed(TransportError),
}

impl Body {
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        loop {
            let Some(exchange) = &self.exchange else {
                return match &self.phase {
                    Phase::Failed(error) => Err(error.clone()),
                    _ => Ok(None),
                };
            };
            match self.phase {
                Phase::Querying => {
                    let event = exchange.expect(|event| matches!(event, Event::DataAvailable(_))).await?;
                    let Event::DataAvailable(available) = event else { unreachable!("checked by expect") };
                    if available == 0 {
                        return self.finish().map(|()| None);
                    }
                    exchange.read_data(available.min(MAX_CHUNK_BYTES))?;
                    self.phase = Phase::Reading;
                }
                Phase::Reading => {
                    let event = exchange.expect(|event| matches!(event, Event::ReadComplete(_))).await?;
                    let Event::ReadComplete(length) = event else { unreachable!("checked by expect") };
                    let buffer = exchange.shared.slot.lock().buffer.take();
                    if length == 0 {
                        return self.finish().map(|()| None);
                    }
                    self.received += u64::from(length);
                    self.phase = Phase::Idle;
                    return Ok(buffer.map(|buffer| buffer.into_vec(length as usize)));
                }
                _ => {
                    exchange.query_data_available()?;
                    self.phase = Phase::Querying;
                }
            }
        }
    }

    /// 內容結束。比 Content-Length 短表示連線中途斷了：WinHTTP 把它當成正常結束，不檢查的話會把半截的內容當成完整的。
    fn finish(&mut self) -> Result<(), TransportError> {
        if self.expected.is_some_and(|expected| self.received < expected) {
            return Err(TransportError::new(RESPONSE_ENDED));
        }
        self.exchange = None;
        self.phase = Phase::Finished;
        Ok(())
    }
}

impl HttpBody for Body {
    fn chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
        Box::pin(async move {
            let result = self.next_chunk().await;
            if let Err(error) = &result {
                self.exchange = None;
                self.phase = Phase::Failed(error.clone());
            }
            result
        })
    }
}

// ── 錯誤 ─────────────────────────────────────────────────────────────

// `TransportError::message` 用 .NET `HttpRequestError` 的名稱：給使用者看的「連線失敗（…）」和 C# 版一樣，
// 而且只有分類，不含網址或標頭。每一種情況對應哪個名稱，是拿同樣的回應實測 `SocketsHttpHandler` 得到的。
const NAME_RESOLUTION_ERROR: &str = "NameResolutionError";
const CONNECTION_ERROR: &str = "ConnectionError";
const SECURE_CONNECTION_ERROR: &str = "SecureConnectionError";
const PROXY_TUNNEL_ERROR: &str = "ProxyTunnelError";
const RESPONSE_ENDED: &str = "ResponseEnded";
const CONFIGURATION_LIMIT_EXCEEDED: &str = "ConfigurationLimitExceeded";
const UNKNOWN: &str = "Unknown";

fn transport_error(code: u32) -> TransportError {
    TransportError::new(match code {
        ERROR_WINHTTP_NAME_NOT_RESOLVED => NAME_RESOLUTION_ERROR,
        ERROR_WINHTTP_CANNOT_CONNECT | ERROR_WINHTTP_TIMEOUT => CONNECTION_ERROR,
        ERROR_WINHTTP_SECURE_FAILURE
        | ERROR_WINHTTP_SECURE_FAILURE_PROXY
        | ERROR_WINHTTP_SECURE_CHANNEL_ERROR
        | ERROR_WINHTTP_SECURE_CERT_DATE_INVALID
        | ERROR_WINHTTP_SECURE_CERT_CN_INVALID
        | ERROR_WINHTTP_SECURE_CERT_REVOKED
        | ERROR_WINHTTP_SECURE_CERT_REV_FAILED
        | ERROR_WINHTTP_SECURE_CERT_WRONG_USAGE
        | ERROR_WINHTTP_SECURE_INVALID_CA
        | ERROR_WINHTTP_SECURE_INVALID_CERT
        | ERROR_WINHTTP_CLIENT_AUTH_CERT_NEEDED
        | ERROR_WINHTTP_CLIENT_AUTH_CERT_NEEDED_PROXY => SECURE_CONNECTION_ERROR,
        // 對方沒有回完就正常關閉連線。看不懂的回應也是這個錯誤碼（.NET 分得出來，叫 InvalidResponse）。
        ERROR_WINHTTP_INVALID_SERVER_RESPONSE => RESPONSE_ENDED,
        ERROR_WINHTTP_HEADER_COUNT_EXCEEDED
        | ERROR_WINHTTP_HEADER_SIZE_OVERFLOW
        | ERROR_WINHTTP_CHUNKED_ENCODING_HEADER_SIZE_OVERFLOW => CONFIGURATION_LIMIT_EXCEEDED,
        // 連線被重設（ERROR_WINHTTP_CONNECTION_ERROR）在 .NET 也是 Unknown。
        _ => UNKNOWN,
    })
}

/// 這個執行緒上一次 WinHTTP 呼叫的錯誤；要緊接在失敗的呼叫之後讀。
fn last_transport_error() -> TransportError {
    transport_error(os_error::last_code())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    use iigy_core::uri::Uri;
    use windows_sys::Win32::Foundation::GlobalFree;

    use super::*;

    fn option(session: &Handle, option: u32) -> u32 {
        let mut value = 0u32;
        let mut length = size_of::<u32>() as u32;
        // SAFETY: 這些選項的值都是 DWORD，長度就是它的大小。
        let read = unsafe { WinHttpQueryOption(session.raw(), option, (&raw mut value).cast(), &mut length) };
        assert_ne!(read, 0, "option {option}: {}", os_error::last_code());
        value
    }

    /// 呼叫端的逾時要先到，錯誤才會是「逾時（30 秒）」，而不是 WinHTTP 的連線錯誤。
    #[test]
    fn winhttp自己的逾時都比呼叫端的晚() {
        let transport = WinHttpTransport::new().unwrap();
        let longest = tuning::HTTP_TIMEOUT.max(tuning::LOG_DOWNLOAD_TIMEOUT);

        for (name, timeout) in [
            ("connect", WINHTTP_OPTION_CONNECT_TIMEOUT),
            ("send", WINHTTP_OPTION_SEND_TIMEOUT),
            ("receive", WINHTTP_OPTION_RECEIVE_TIMEOUT),
            ("receive response", WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT),
        ] {
            let value = TimeSpan::from_millis(option(&transport.session, timeout).into());
            assert!(value > longest, "{name}: {value:?}");
        }
    }

    /// 每個連線都回 `reply` 的代理伺服器；第二個值依序是收到的請求。測試結束時跟著行程收掉。
    fn proxy_replying(reply: &'static str) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (sender, received) = mpsc::channel();
        thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                let mut head = Vec::new();
                let mut byte = [0];
                while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                    head.push(byte[0]);
                }
                // 先記下再回應：對方收到回應之後馬上就會看這裡。
                let _ = sender.send(String::from_utf8(head).unwrap());
                let _ = stream.write_all(reply.as_bytes());
                // 等對方關掉：先關的話，還沒讀完的回應會跟著不見。
                let _ = stream.read(&mut byte);
            }
        });
        (address, received)
    }

    /// 環境變數寫著 `proxy`、`no_proxy`。
    fn through(proxy: &str, no_proxy: &str) -> WinHttpTransport {
        WinHttpTransport::with_environment(|name| match name {
            "HTTPS_PROXY" => Some(proxy.to_owned()),
            "NO_PROXY" => Some(no_proxy.to_owned()),
            _ => None,
        })
        .unwrap()
    }

    fn send(transport: &WinHttpTransport, request: HttpRequest) -> Result<u16, TransportError> {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        runtime.block_on(transport.send(request)).map(|response| response.status)
    }

    /// 這個 session 用的代理與不經過代理的主機；用 Windows 的設定時是 `None`。
    fn named_proxy(transport: &WinHttpTransport) -> Option<(String, String)> {
        let mut info = WINHTTP_PROXY_INFO::default();
        let mut length = size_of::<WINHTTP_PROXY_INFO>() as u32;
        // SAFETY: 這個選項的值是 WINHTTP_PROXY_INFO，長度就是它的大小。
        let read = unsafe {
            WinHttpQueryOption(transport.session.raw(), WINHTTP_OPTION_PROXY, (&raw mut info).cast(), &mut length)
        };
        assert_ne!(read, 0, "{}", os_error::last_code());
        let take = |text: *mut u16| {
            if text.is_null() {
                return String::new();
            }
            // SAFETY: 不是 null 時是以 0 結尾的字串，由呼叫端用 GlobalFree 釋放。
            unsafe {
                let length = (0..).take_while(|index| *text.add(*index) != 0).count();
                let copy = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
                GlobalFree(text.cast());
                copy
            }
        };
        let (proxy, bypass) = (take(info.lpszProxy), take(info.lpszProxyBypass));
        (info.dwAccessType == WINHTTP_ACCESS_TYPE_NAMED_PROXY).then_some((proxy, bypass))
    }

    /// C# 版（.NET）與 `gh` 都照這些環境變數連線；只靠它們上網的人換過來也要連得上。
    #[test]
    fn 環境變數指定了代理就用它_沒有時用windows的設定() {
        let proxy = named_proxy(&through("proxy.test:3128", "a.test,.b.test"));
        assert_eq!(proxy, Some(("https=proxy.test:3128".to_owned(), "a.test;b.test;*.b.test".to_owned())));
        assert_eq!(named_proxy(&through("proxy.test:3128", "")).map(|(_, bypass)| bypass).as_deref(), Some(""));
        assert_eq!(named_proxy(&WinHttpTransport::with_environment(|_| None).unwrap()), None);
    }

    /// 代理伺服器說的話沒有加密，也不是 GitHub 說的：401 不能當成 token 無效，404 不能當成 run 不見了。
    /// 名稱是拿同樣的代理伺服器實測 `SocketsHttpHandler` 得到的 `HttpRequestError`。
    #[test]
    fn 代理伺服器不肯建立通道時不當成網站的回應_也看不到token() {
        for reply in [
            "HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"x\"\r\n",
            "HTTP/1.1 401 Unauthorized\r\n",
            "HTTP/1.1 403 Forbidden\r\nX-RateLimit-Remaining: 0\r\n",
            "HTTP/1.1 404 Not Found\r\n",
            "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 3600\r\n",
        ] {
            let reply: &'static str = format!("{reply}Content-Length: 2\r\n\r\n{{}}").leak();
            for method in [Method::Get, Method::Post] {
                let (proxy, received) = proxy_replying(reply);
                let transport = through(&proxy, "");
                let url = Uri::parse("https://api.test.invalid/user").unwrap();
                let headers = [("Authorization", "Bearer fake"), ("User-Agent", "agent")].into_iter().collect();

                let result = send(&transport, HttpRequest { method, url, headers });

                assert_eq!(result, Err(TransportError::new("ProxyTunnelError")), "{method:?} {reply}");
                let requests: Vec<String> = received.try_iter().collect();
                assert_eq!(
                    requests,
                    ["CONNECT api.test.invalid:443 HTTP/1.1\r\nHost: api.test.invalid:443\r\n\r\n"],
                    "{method:?} {reply}"
                );
            }
        }
    }

    #[test]
    fn 沒有長度或長度不可信時不檢查() {
        let headers = |pairs: &[(&str, &str)]| pairs.iter().copied().collect::<Headers>();

        assert_eq!(expected_length(200, &headers(&[("content-length", " 12 ")])), Some(12));
        assert_eq!(expected_length(200, &headers(&[])), None);
        assert_eq!(expected_length(200, &headers(&[("Content-Length", "abc")])), None);
        assert_eq!(expected_length(200, &headers(&[("Content-Length", "-1")])), None);
        assert_eq!(expected_length(304, &headers(&[("Content-Length", "12")])), None);
        assert_eq!(expected_length(204, &headers(&[("Content-Length", "12")])), None);
        let chunked = headers(&[("Transfer-Encoding", "chunked"), ("Content-Length", "12")]);
        assert_eq!(expected_length(200, &chunked), None);
    }
}
