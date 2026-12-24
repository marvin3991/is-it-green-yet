//! cache.db（Data/*.cs；spec §14.3）。
//!
//! 每個方法各拿一條連線，兩條工作同時讀寫時真的在不同的連線上跑，由 SQLite 排隊（WAL）；連線從連線池拿，見 [`clear_all_pools`]。

mod cache_repository;
pub mod database_initializer;
mod sqlite;
pub mod status_snapshot_reader;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub use cache_repository::CacheRepository;
pub use sqlite::clear_all_pools;
pub use status_snapshot_reader::{StatusReadKind, StatusReadResult};

use crate::time::DateTimeOffset;

/// repo 的監看狀態（repos 表中 API 欄位以外的部分）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoState {
    pub repo_id: i64,
    pub workflows_total: Option<i32>,
    pub workflows_active: Option<i32>,
    pub workflows_checked_at: Option<DateTimeOffset>,
    pub skip_reason: Option<String>,
    pub problem_note: Option<String>,
    pub last_success_at: Option<DateTimeOffset>,
    pub missing_rounds: i32,
    pub baseline_t0: Option<DateTimeOffset>,
}

impl RepoState {
    /// 還沒有任何紀錄的 repo。
    pub const fn empty(repo_id: i64) -> Self {
        Self {
            repo_id,
            workflows_total: None,
            workflows_active: None,
            workflows_checked_at: None,
            skip_reason: None,
            problem_note: None,
            last_success_at: None,
            missing_rounds: 0,
            baseline_t0: None,
        }
    }
}

/// 重跑送出後等著確認新 attempt 的 run（第二階段 spec §6.2、§8.1），重新啟動後接著追。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingRerun {
    pub run_id: i64,
    /// run 所屬的 repo：重新啟動後要排 E6。
    pub repo_id: i64,
    /// 送出時的 run_attempt；看到更大的值才算重跑開始。
    pub previous_attempt: i32,
    pub requested_at: DateTimeOffset,
    /// 重跑完成時要通知（第二階段 spec §8.1）。
    pub notify: bool,
}

/// status_snapshot 表唯一的一列（第二階段 spec §10.2）；App 寫、命令列讀。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusSnapshotRow {
    pub written_at: DateTimeOffset,
    pub heartbeat_at: DateTimeOffset,
    /// App 正常結束的時間；執行中是空的。
    pub stopped_at: Option<DateTimeOffset>,
    pub app_version: String,
    /// 引擎組好的狀態 JSON，原樣存取，不在這一層解析。
    pub status_json: String,
    pub refresh_started_seq: i64,
    pub refresh_done_seq: i64,
    pub refresh_partial: bool,
}

/// 和 repo 清單同一個交易寫入的 push 權限（第二階段 spec §4.1）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoPermissionsUpdate {
    /// 取得這些值時的帳號；權限的鍵是 (repo_id, user_id)。
    pub user_id: i64,
    /// 值是 `None` 的 repo 是不確定（回應沒有 permissions 物件），不寫入。
    pub can_push: HashMap<i64, Option<bool>>,
}

/// 啟動時檢查資料庫的結果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatabaseInitResult {
    /// 原本的資料庫檔無法開啟，已重建空白資料庫；有沒有改名保留看 `backup_path`。
    pub recovered_from_corruption: bool,
    /// 損毀檔被改名後的完整路徑；沒有發生復原，或復原時沒有留備份（主檔已經不在）時是 `None`。
    pub backup_path: Option<PathBuf>,
}

/// `ArgumentException.ThrowIfNullOrWhiteSpace`。
fn require_text(value: &str, name: &str) -> crate::Result<()> {
    if crate::is_blank(value) {
        return Err(crate::CoreError::Argument(format!("{name} must not be blank")));
    }
    Ok(())
}

/// 資料庫路徑是空白的：呼叫端寫錯了，不是檔案的問題。
fn require_path(path: &Path) -> crate::Result<()> {
    match path.to_str() {
        Some(text) => require_text(text, "database_path"),
        None => Ok(()),
    }
}
