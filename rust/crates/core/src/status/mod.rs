//! 給命令列讀的狀態（Status/StatusPayload.cs；第二階段 spec §10.3）。
//!
//! 鍵名固定英文 camelCase，不隨介面語言改變；欄位順序就是輸出順序。

pub mod status_json;

use crate::time::DateTimeOffset;

/// 和系統匣相同的計數（spec §7.4）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusCounts {
    /// 失敗的追蹤鍵數。
    pub failing: i32,
    /// 進行中的追蹤鍵數。
    pub in_progress: i32,
}

/// 連線狀態；這三項不改變命令列的 state 與退出碼，和系統匣只加角標一致（spec §7.3）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusConnection {
    pub offline: bool,
    /// 限流的全域暫停預定恢復的時間；沒有暫停時是空的。
    pub paused_until: Option<DateTimeOffset>,
    /// GitHub 持續回 5xx。
    pub server_errors: bool,
}

/// 「只看需要注意」的一筆 run（第二階段 spec §10.3 的 `runs[]`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusRun {
    /// repo 的 full_name。
    pub repo: String,
    pub workflow: String,
    pub run_id: i64,
    pub run_number: i32,
    pub attempt: i32,
    pub title: String,
    pub branch: Option<String>,
    pub event: String,
    /// GitHub 給的原值。
    pub status: Option<String>,
    /// GitHub 給的原值。
    pub conclusion: Option<String>,
    /// spec §7.1 的判定類別：`pending`、`waiting`、`success`、`failure`、`neutral`。
    pub state: String,
    /// 是否「取消中」（第二階段 spec §6.3）。
    pub cancelling: bool,
    pub started_at: Option<DateTimeOffset>,
    pub url: String,
}

/// App 寫進狀態表 `status_snapshot.status_json` 的內容；命令列讀出來，再加上自己的欄位輸出。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusPayload {
    /// App 的完整版本（版本號接 `+` 與 commit）。
    pub app_version: String,
    pub snapshot_at: DateTimeOffset,
    /// 整體狀態（spec §7.3）：`failure`、`in_progress`、`success`、`no_data`。
    pub overall: String,
    /// `true` 已登入；`false` 未登入（401 後）；`None` 還在確認。
    pub signed_in: Option<bool>,
    /// 發生 API 版本錯誤（spec §4.1）。
    pub api_version_error: bool,
    /// 自動更新的設定值，用 settings.json 的寫法。
    pub refresh_mode: String,
    pub counts: StatusCounts,
    /// 監看中的 repo 數。
    pub monitored_repos: i32,
    /// 無法更新的 repo 數（spec §7.3）。
    pub stale_repos: i32,
    pub connection: StatusConnection,
    /// 監看中 repo 最近一次成功回應的時間；還沒有任何成功回應時是空的。
    pub last_updated_at: Option<DateTimeOffset>,
    /// 「只看需要注意」的 run，排序同主清單；沒有時是空陣列。
    pub runs: Vec<StatusRun>,
}
