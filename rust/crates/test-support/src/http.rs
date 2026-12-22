//! 假的 HTTP 傳輸層（FakeHttpHandler.cs）：由測試提供回應，並記錄所有請求供斷言。

use std::sync::Arc;

use iigy_core::BoxFuture;
use iigy_core::http::{Headers, HttpBody, HttpRequest, HttpResponse, HttpTransport, Method, TransportError};
use iigy_core::uri::Uri;
use parking_lot::Mutex;

/// 一個被送出的請求。
#[derive(Clone, Debug)]
pub struct RecordedRequest {
    pub method: Method,
    pub url: Uri,
    pub headers: Headers,
}

impl RecordedRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)
    }
}

/// 測試準備好的回應；內容可以分段，模擬分批到達或中途斷線。
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Headers,
    pub chunks: Vec<Result<Vec<u8>, TransportError>>,
}

impl Reply {
    pub fn status(status: u16) -> Self {
        Self { status, headers: Headers::new(), chunks: Vec::new() }
    }

    pub fn json(status: u16, json: impl Into<String>) -> Self {
        Self::status(status).header("Content-Type", "application/json; charset=utf-8").body(json.into().into_bytes())
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push(name, value);
        self
    }

    pub fn body(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.chunks = vec![Ok(bytes.into())];
        self
    }

    /// 內容讀到這裡時連線中斷。
    pub fn then_fails(mut self, message: &str) -> Self {
        self.chunks.push(Err(TransportError::new(message)));
        self
    }

    pub fn into_response(self) -> HttpResponse {
        HttpResponse { status: self.status, headers: self.headers, body: Box::new(Chunks(self.chunks.into_iter())) }
    }
}

struct Chunks(std::vec::IntoIter<Result<Vec<u8>, TransportError>>);

impl HttpBody for Chunks {
    fn chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
        Box::pin(std::future::ready(self.0.next().transpose()))
    }
}

type Responder = dyn Fn(HttpRequest) -> BoxFuture<'static, Result<HttpResponse, TransportError>> + Send + Sync;

pub struct FakeHttp {
    responder: Box<Responder>,
    requests: Mutex<Vec<RecordedRequest>>,
}

impl FakeHttp {
    /// 立刻回應。
    pub fn new(responder: impl Fn(&HttpRequest) -> Result<Reply, TransportError> + Send + Sync + 'static) -> Arc<Self> {
        Self::with_async(move |request| {
            let reply = responder(&request).map(Reply::into_response);
            Box::pin(std::future::ready(reply))
        })
    }

    /// 自己決定什麼時候回應：等測試放行、永遠不回應等。
    pub fn with_async(
        responder: impl Fn(HttpRequest) -> BoxFuture<'static, Result<HttpResponse, TransportError>> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self { responder: Box::new(responder), requests: Mutex::default() })
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().clone()
    }
}

impl HttpTransport for FakeHttp {
    fn send(&self, request: HttpRequest) -> BoxFuture<'static, Result<HttpResponse, TransportError>> {
        self.requests.lock().push(RecordedRequest {
            method: request.method,
            url: request.url.clone(),
            headers: request.headers.clone(),
        });
        (self.responder)(request)
    }
}
