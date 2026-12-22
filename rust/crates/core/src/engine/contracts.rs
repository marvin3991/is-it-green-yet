//! App 與引擎之間的型別（EngineContracts.cs）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use super::{CancellingInfo, RunActions};
use crate::app_paths::AppPaths;
use crate::auth::{AuthStatus, TokenProvider, TokenSource};
use crate::data::CacheRepository;
use crate::discovery::SkipReason;
use crate::filtering::RunRow;
use crate::github::RateLimitSnapshot;
use crate::http::HttpTransport;
use crate::logging::{ApiLog, ErrorLog, SecretRedactor};
use crate::models::{AppSettings, RefreshMode, RepoInfo, RepoOverride};
use crate::time::{DateTimeOffset, TimeProvider, TimeSpan};
use crate::tracking::{EtaInfo, StatusSummary};

/// App 交給引擎的指令；引擎迴圈每醒來一次會先處理完所有排隊的指令（spec §3.1）。
#[derive(Clone, Debug, PartialEq)]
pub enum EngineCommand {
    RefreshAll,
    SetLocked(bool),
    Suspend,
    Resume,
    NetworkAvailable,
    SetRefreshMode(RefreshMode),
    SetOverride {
        repo_id: i64,
        value: RepoOverride,
    },
    SetWatched {
        run_id: i64,
        watched: bool,
    },
    /// 帶一份設定的複本：C# 版和 App 共用同一個可變物件，`check_for_updates` 要另外同步，Rust 版不必。
    SettingsChanged(Box<AppSettings>),
    RecheckAuth,
    TimeZoneChanged,
    ToastDismissed,
    /// 開啟 repo 管理頁：下一輪完整重抓連清單 B 一起抓一次，才能列出所有看得到的 repo（spec §5.1、§11.1）。
    RepoManagerOpened,
    /// 命令列 `--refresh` 發出的刷新訊號（第二階段 spec §10.5），由 App 收到具名事件後轉送。
    CliRefresh,
}

impl EngineCommand {
    /// 寫進 error.log 的名稱（C# 版的型別名稱）。
    pub const fn name(&self) -> &'static str {
        match self {
            Self::RefreshAll => "RefreshAll",
            Self::SetLocked(_) => "SetLocked",
            Self::Suspend => "Suspend",
            Self::Resume => "Resume",
            Self::NetworkAvailable => "NetworkAvailable",
            Self::SetRefreshMode(_) => "SetRefreshMode",
            Self::SetOverride { .. } => "SetOverride",
            Self::SetWatched { .. } => "SetWatched",
            Self::SettingsChanged(_) => "SettingsChanged",
            Self::RecheckAuth => "RecheckAuth",
            Self::TimeZoneChanged => "TimeZoneChanged",
            Self::ToastDismissed => "ToastDismissed",
            Self::RepoManagerOpened => "RepoManagerOpened",
            Self::CliRefresh => "CliRefresh",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BannerKind {
    Unauthorized,
    PrimaryLimit,
    SecondaryLimit,
    Offline,
    ServerErrors,
    VersionError,
    Deprecated,
    DatabaseRecovered,
    SettingsRecovered,
    UnexpectedError,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BannerInfo {
    pub kind: BannerKind,
    pub text: String,
    /// 預計恢復或預定重試的時間（UTC）。
    pub until: Option<DateTimeOffset>,
    /// 一次性提示（引擎的 Deprecation、執行中重建資料庫、未預期例外，以及 App 的啟動提示與背景錯誤）是「哪一則」：
    /// 換語言時只換掉 `text`、保留這個值，App 據此記住使用者關掉的是哪一則。
    /// 0 表示每次快照重新組的橫幅（未登入、限流、離線、5xx、版本錯誤）。用 [`BannerInfo::next_notice_id`] 取得。
    pub notice_id: i64,
}

static LAST_NOTICE_ID: AtomicI64 = AtomicI64::new(0);

impl BannerInfo {
    /// 每次快照重新組的橫幅。
    pub fn new(kind: BannerKind, text: impl Into<String>, until: Option<DateTimeOffset>) -> Self {
        Self { kind, text: text.into(), until, notice_id: 0 }
    }

    /// 新的一則一次性提示的識別碼（行程內遞增，從 1 開始；可以從任何執行緒呼叫）。
    pub fn next_notice_id() -> i64 {
        LAST_NOTICE_ID.fetch_add(1, Ordering::Relaxed) + 1
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoStatusRow {
    pub repo: Arc<RepoInfo>,
    pub monitored: bool,
    pub reason: SkipReason,
    pub can_force_include: bool,
    pub override_: RepoOverride,
    pub problem_note: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoadingProgress {
    pub completed: i32,
    pub total: i32,
}

/// 引擎每處理完一批結果發布的不可變快照；App 只讀這個。大的集合用 `Arc` 共用，複製一份快照很便宜。
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorSnapshot {
    pub rows: Arc<Vec<RunRow>>,
    pub summary: StatusSummary,
    pub last_updated_utc: Option<DateTimeOffset>,
    pub rate_limit: Option<RateLimitSnapshot>,
    pub repos: Arc<Vec<RepoStatusRow>>,
    pub banner: Option<BannerInfo>,
    pub loading: LoadingProgress,
    pub auth: AuthStatus,
    pub token_source: TokenSource,
    pub tray_issue_line: Option<String>,
    pub offline: bool,
    pub refresh_mode: RefreshMode,
    pub watched_run_ids: Arc<HashSet<i64>>,
    pub eta: Arc<HashMap<i64, EtaInfo>>,
    pub completed_durations: Arc<HashMap<i64, TimeSpan>>,
    pub pull_request_numbers: Arc<HashMap<i64, Vec<i32>>>,
    /// 這次執行已經抓完至少一輪完整的 repo 清單。看得到 0 個 repo 時，主畫面靠它分辨
    /// 「正在載入」與「目前沒有 workflow 執行紀錄」（spec §10.11）。
    /// 和 `repos` 是同一刻的值：資料庫重建退避期間沿用上一份快照時一起沿用。
    pub repo_list_fetched: bool,
    /// 每一筆 run 的四個寫入動作能不能用（第二階段 spec §7），鍵是 run id；同一份也是寫入送出前的可操作性查表（第二階段 spec §5.3）。
    pub actions: Arc<HashMap<i64, RunActions>>,
    /// 「取消中」的 run（第二階段 spec §6.3），鍵是 run id；只在記憶體，App 重新啟動後就沒有。
    pub cancelling: Arc<HashMap<i64, CancellingInfo>>,
    /// 寫入功能的開關（設定的 allowWriteActions）；關閉時 run 選單不出現寫入的項目（第二階段 spec §9.1）。
    pub writes_enabled: bool,
    /// 第幾份發布的快照：每發布一份加 1，第一份是 1；還沒經過引擎發布時是 0。
    /// App 拿它和 `WriteResult::snapshot_sequence` 比較，判斷收到的快照是不是寫入回傳之後的。
    pub sequence: i64,
}

#[derive(Clone, PartialEq, Eq)]
pub struct CopyLogResult {
    pub success: bool,
    pub text: Option<String>,
    pub message: String,
}

/// job log 可能很長，也可能含機密，不印內容。
impl std::fmt::Debug for CopyLogResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CopyLogResult")
            .field("success", &self.success)
            .field("text_len", &self.text.as_ref().map(String::len))
            .field("message", &self.message)
            .finish()
    }
}

/// 檢查新版本要寫回 settings.json 的完整狀態。引擎不寫設定檔，由 App 在 UI 執行緒套用並存檔；
/// 每次都帶兩個欄位的現值，所以後送的一定蓋掉先送的。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateCheckRecord {
    pub last_check_utc: Option<DateTimeOffset>,
    pub last_notified_version: Option<String>,
}

impl UpdateCheckRecord {
    pub fn apply_to(&self, settings: &mut AppSettings) {
        settings.last_update_check_utc = self.last_check_utc;
        settings.last_notified_version.clone_from(&self.last_notified_version);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionCheckResult {
    pub ok: bool,
    pub login: Option<String>,
    pub visible_repos: i32,
    pub private_repos: i32,
    pub scopes_note: Option<String>,
    pub message: String,
}

/// 建立引擎需要的東西；由 App 或測試準備。
#[derive(Clone)]
pub struct EngineDependencies {
    pub time: Arc<dyn TimeProvider>,
    /// HTTP 傳輸層（C# 的 `HttpMessageHandler`）。
    pub transport: Arc<dyn HttpTransport>,
    pub paths: AppPaths,
    pub cache: Arc<CacheRepository>,
    /// 啟動時的設定；之後的改變由 [`EngineCommand::SettingsChanged`] 送來。
    pub settings: AppSettings,
    pub token_provider: Arc<dyn TokenProvider>,
    pub api_log: Arc<ApiLog>,
    pub error_log: Arc<ErrorLog>,
    pub redactor: Arc<SecretRedactor>,
    pub user_agent: String,
    pub started_at_utc: DateTimeOffset,
    /// App 的完整版本（版本號接 `+` 與 commit），寫進狀態表給命令列讀（第二階段 spec §2、§10.3）。
    pub app_version: String,
}
