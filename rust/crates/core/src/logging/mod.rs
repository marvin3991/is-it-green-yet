//! api.log、error.log 與遮罩（Logging/*.cs；spec §13.4、§14.4）。

use crate::http::Method;
use crate::time::TimeSpan;
use crate::uri::Uri;

/// api.log 的一行（spec §14.4）。不含任何標頭或內容。
#[derive(Clone, Debug)]
pub struct ApiLogEntry {
    pub method: Method,
    pub url: Uri,
    pub status_code: i32,
    pub resource: Option<String>,
    pub remaining: Option<i32>,
    pub limit: Option<i32>,
    pub elapsed: TimeSpan,
    pub redirect_to: Option<Uri>,
    pub retry_after_seconds: Option<i32>,
}
