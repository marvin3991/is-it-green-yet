//! HTTP 傳輸層的介面（C# 注入的 `HttpMessageHandler`）。實作在 `iigy-win`（WinHTTP），測試用假的。
//!
//! 傳輸層不跟隨轉址、不管逾時，也不因為回應的內容重試：這些都由 `github_client` 處理。
//! 唯一的例外是連線被對方關掉、還沒收到任何回應的 GET，傳輸層可以換一條連線重送（同 .NET 的 `SocketsHttpHandler`）。
//! 取消就是丟掉回傳的 future、回應或內容，實作要在被丟掉時中止請求並釋放資源。

use std::fmt;

use crate::BoxFuture;
use crate::uri::Uri;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Method {
    Get,
    Post,
}

impl Method {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

/// 名稱不分大小寫、保留收到的順序；同名的可以有好幾個。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Headers(Vec<(String, String)>);

impl Headers {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.0.push((name.into(), value.into()));
    }

    /// 第一個同名的值。
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    pub fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.0.iter().filter(move |(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value.as_str()))
    }
}

impl<N: Into<String>, V: Into<String>> FromIterator<(N, V)> for Headers {
    fn from_iter<I: IntoIterator<Item = (N, V)>>(pairs: I) -> Self {
        Self(pairs.into_iter().map(|(name, value)| (name.into(), value.into())).collect())
    }
}

/// 只印名稱：值可能是 token（`Authorization`）。
impl fmt::Debug for Headers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.0.iter().map(|(name, _)| name)).finish()
    }
}

/// POST 一律沒有內容，實作要送出 `Content-Length: 0`。
#[derive(Clone, Debug)]
pub struct HttpRequest {
    pub method: Method,
    pub url: Uri,
    pub headers: Headers,
}

/// 收到標頭就回傳；內容由呼叫端一段一段讀。
pub struct HttpResponse {
    pub status: u16,
    pub headers: Headers,
    pub body: Box<dyn HttpBody>,
}

pub trait HttpBody: Send {
    /// 下一段內容；讀完回 `None`。
    fn chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>>;
}

/// 連線層的失敗：DNS、TLS、連線中斷等（C# 的 `HttpRequestException`、`IOException`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransportError {
    pub message: String,
}

impl TransportError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TransportError {}

pub trait HttpTransport: Send + Sync {
    /// 第一次 poll 就算「已交給傳輸層」：之後不管失敗或被丟掉，寫入都要當成可能已經送出。
    fn send(&self, request: HttpRequest) -> BoxFuture<'static, Result<HttpResponse, TransportError>>;
}
