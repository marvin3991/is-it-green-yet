//! GitHub API（GitHub/*.cs）。這裡是各部分共用的型別。

mod actions_writer;
pub(crate) mod dto;
pub mod error_classifier;
mod github_api;
mod github_client;
pub mod link_header;
pub mod log_tail;
mod numbers;

use std::fmt;

pub use actions_writer::ActionsWriter;
pub use github_api::GitHubApi;
pub use github_client::{GitHubClient, ItemIds, ResponseBody};

use crate::models::RepoInfo;
use crate::time::{DateTimeOffset, TimeSpan};
use crate::uri::Uri;

/// 一個 API 請求的結果分類，每一種對應 spec §6.4／§15 的一列。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApiOutcome {
    Ok,
    NotModified,
    Unauthorized,
    RateLimited,
    Forbidden,
    NotFound,
    Unprocessable,
    ServerError,
    NetworkError,
    RedirectError,
    ParseError,
    VersionError,
    OtherError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateLimitKind {
    Primary,
    Secondary,
}

/// 回應的 x-ratelimit-* 與 Date 標頭。`reset_epoch` 是 UTC epoch 秒。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RateLimitSnapshot {
    pub limit: Option<i32>,
    pub remaining: Option<i32>,
    pub used: Option<i32>,
    pub reset_epoch: Option<i64>,
    pub resource: Option<String>,
    pub server_date: Option<DateTimeOffset>,
}

/// 一個網址的條件請求快取：ETag、該頁的 next 連結、該頁項目 id。
/// 304 回應不保證帶 Link 標頭，所以 next 與項目 id 要一起存（spec §4.1 分頁）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpCacheEntry {
    pub url: String,
    pub etag: Option<String>,
    pub next_url: Option<String>,
    pub item_ids: Option<Vec<i64>>,
}

/// GitHub 用戶端只讀快取；寫入由呼叫端和處理結果在同一個交易完成。
pub trait HttpCacheStore: Send + Sync {
    fn get(&self, url: &str) -> crate::Result<Option<HttpCacheEntry>>;
}

/// API 請求結果。200 時 `cache_entry` 是要和處理結果在同一個交易寫入的新快取項；304 時是快取中原有的項目。
#[derive(Clone, Debug)]
pub struct ApiResult<T> {
    pub outcome: ApiOutcome,
    pub value: Option<T>,
    /// 沒有回應時是 0。
    pub status_code: i32,
    pub rate_limit: Option<RateLimitSnapshot>,
    pub cache_entry: Option<HttpCacheEntry>,
    /// 過程中遇到 301 時的 Location（只供重抓 repo 清單判斷用，不保存成輪詢網址）。
    pub moved_to: Option<Uri>,
    pub limit_kind: Option<RateLimitKind>,
    /// 限流時建議暫停的時間（已套用 retry-after、reset−Date＋margin、MinRateLimitWait 規則）。
    pub retry_wait: Option<TimeSpan>,
    pub has_retry_after: bool,
    /// Forbidden 屬於 spec §6.4 第 3 列「權限不足」（Resource not accessible by…）；
    /// 是 `false` 的 Forbidden 是第 4 列「存取被拒」，引擎用來判斷第 5 列。
    pub insufficient_permission: bool,
    /// X-Accepted-GitHub-Permissions。
    pub accepted_permissions: Option<String>,
    /// X-OAuth-Scopes。
    pub oauth_scopes: Option<String>,
    /// X-Accepted-OAuth-Scopes。
    pub accepted_oauth_scopes: Option<String>,
    /// 錯誤回應內容的 message。
    pub message: Option<String>,
    /// x-poll-interval。
    pub poll_interval: Option<TimeSpan>,
    /// 回應帶 Deprecation 或 Sunset 標頭。
    pub deprecated: bool,
    /// X-GitHub-SSO。
    pub sso: Option<String>,
    /// 寫入被伺服器拒絕的原因（第二階段 spec §3.3）；只有寫入收到 2xx、5xx 以外的回應時有值。
    /// 2xx、5xx（可能已經生效，不是被拒）、連線層錯誤與所有讀取的結果都是空的。
    pub write_rejected: Option<WriteRejectReason>,
    /// 請求已交給傳輸層（之後才失敗或被取消也算）。寫入的 NetworkError 帶這個旗標，代表請求可能已經生效（第二階段 spec §5.2）。
    pub dispatched: bool,
}

impl<T> ApiResult<T> {
    /// 只有分類、其他欄位都是空的結果。
    pub fn of(outcome: ApiOutcome) -> Self {
        Self {
            outcome,
            value: None,
            status_code: 0,
            rate_limit: None,
            cache_entry: None,
            moved_to: None,
            limit_kind: None,
            retry_wait: None,
            has_retry_after: false,
            insufficient_permission: false,
            accepted_permissions: None,
            oauth_scopes: None,
            accepted_oauth_scopes: None,
            message: None,
            poll_interval: None,
            deprecated: false,
            sso: None,
            write_rejected: None,
            dispatched: false,
        }
    }

    pub fn is_success(&self) -> bool {
        matches!(self.outcome, ApiOutcome::Ok | ApiOutcome::NotModified)
    }

    /// 換掉內容，其他欄位照舊。引擎處理額度、限流與 401 時不看內容，用 `map(drop)` 就能共用同一個函式。
    pub fn map<U>(self, change: impl FnOnce(T) -> U) -> ApiResult<U> {
        self.and_then(|value| Some(change(value)))
    }

    /// 同 [`Self::map`]，但 `change` 可以回 `None`（內容不能用）。
    pub fn and_then<U>(self, change: impl FnOnce(T) -> Option<U>) -> ApiResult<U> {
        ApiResult {
            outcome: self.outcome,
            value: self.value.and_then(change),
            status_code: self.status_code,
            rate_limit: self.rate_limit,
            cache_entry: self.cache_entry,
            moved_to: self.moved_to,
            limit_kind: self.limit_kind,
            retry_wait: self.retry_wait,
            has_retry_after: self.has_retry_after,
            insufficient_permission: self.insufficient_permission,
            accepted_permissions: self.accepted_permissions,
            oauth_scopes: self.oauth_scopes,
            accepted_oauth_scopes: self.accepted_oauth_scopes,
            message: self.message,
            poll_interval: self.poll_interval,
            deprecated: self.deprecated,
            sso: self.sso,
            write_rejected: self.write_rejected,
            dispatched: self.dispatched,
        }
    }
}

/// 四個寫入動作，各對應一個端點（第二階段 spec §3.1）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WriteAction {
    /// E11：重跑失敗的 job 與其下游 job。
    RerunFailedJobs,
    /// E12：整個 run 重跑。
    RerunAll,
    /// E13：取消。
    Cancel,
    /// E14：強制取消；只在一般取消沒反應時才用（第二階段 spec §6.4）。
    ForceCancel,
}

impl WriteAction {
    pub const ALL: [Self; 4] = [Self::RerunFailedJobs, Self::RerunAll, Self::Cancel, Self::ForceCancel];
}

/// 寫進 error.log 的名稱，同 C# 的列舉名稱。
impl fmt::Display for WriteAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// 伺服器有回應、但沒有執行的原因（第二階段 spec §3.3 的分類，依表的順序判斷）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WriteRejectReason {
    /// 第 2 列：限流（同 spec §6.4 第 1、2 列），全域暫停。
    RateLimited,
    /// 第 3 列：401，重取 token 重送一次後仍是 401。
    Unauthorized,
    /// 第 4 列：403，而且 message 以 `Resource not accessible by` 開頭；這個 repo 的寫入改成停用。
    InsufficientPermission,
    /// 第 5 列：其他 403。
    Forbidden,
    /// 第 6 列：404；分不出是 run 不存在還是缺少寫入權限。
    NotFound,
    /// 第 7 列：409。
    Conflict,
    /// 第 8 列：422。
    Unprocessable,
    /// 第 10 列：3xx；寫入一律不跟隨轉址。
    Moved,
    /// 第 9、11 列：400、410、5xx 與其他狀態碼。400／410 不當成 API 版本錯誤。
    Other,
}

/// E2 的一頁 repo 清單。`can_push` 是這一頁每個 repo 的 `permissions.push`（第二階段 spec §4.1）：
/// 回應沒有 `permissions` 物件的 repo 是 `None`（不確定）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoPage {
    pub repos: Vec<RepoInfo>,
    pub can_push: std::collections::HashMap<i64, Option<bool>>,
}
