//! 四個寫入端點（ActionsWriter.cs、ActionsWriterExtensions.cs；第二階段 spec §3.1、§3.2）。

use super::{ApiResult, WriteAction};
use crate::cancel::Cancel;
use crate::models::RepoInfo;
use crate::{BoxFuture, Result};

/// POST 不送內容、不帶 If-None-Match、不讀寫 http_cache、不跟隨轉址，這一層也不重送。
///
/// 回傳 [`ApiResult`] 而不是第二階段 spec §5.1 寫的 WriteResult：引擎要拿到額度標頭、401 與限流資訊，
/// 才能套用 spec §13.2 與 §6.4（401 換到新 token 後重送一次由引擎做）；給 App 的 WriteResult 由引擎組。
/// App 不直接呼叫這裡，一律經過引擎。2xx 一律算受理，不解析內容，所以 `value` 是空的。
pub trait ActionsWriter: Send + Sync {
    fn rerun_failed_jobs<'a>(
        &'a self,
        token: Option<&'a str>,
        repo: &'a RepoInfo,
        run_id: i64,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ApiResult<()>>>;

    fn rerun_all<'a>(
        &'a self,
        token: Option<&'a str>,
        repo: &'a RepoInfo,
        run_id: i64,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ApiResult<()>>>;

    fn cancel_run<'a>(
        &'a self,
        token: Option<&'a str>,
        repo: &'a RepoInfo,
        run_id: i64,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ApiResult<()>>>;

    fn force_cancel_run<'a>(
        &'a self,
        token: Option<&'a str>,
        repo: &'a RepoInfo,
        run_id: i64,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ApiResult<()>>>;

    /// 依 `action` 呼叫對應的寫入端點（第二階段 spec §3.1），讓引擎用一個入口處理四個動作。
    fn write<'a>(
        &'a self,
        token: Option<&'a str>,
        action: WriteAction,
        repo: &'a RepoInfo,
        run_id: i64,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ApiResult<()>>> {
        match action {
            WriteAction::RerunFailedJobs => self.rerun_failed_jobs(token, repo, run_id, cancel),
            WriteAction::RerunAll => self.rerun_all(token, repo, run_id, cancel),
            WriteAction::Cancel => self.cancel_run(token, repo, run_id, cancel),
            WriteAction::ForceCancel => self.force_cancel_run(token, repo, run_id, cancel),
        }
    }
}
