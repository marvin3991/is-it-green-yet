//! 資料模型（Models/*.cs）。時間一律是 UTC。

mod app_settings;

use std::borrow::Cow;

pub use app_settings::{AppSettings, AuthMode, FilterPreferences, RefreshMode, WindowPlacement};

use crate::time::DateTimeOffset;

/// repo 和使用者的關係（spec §5.1）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RepoCategory {
    Own,
    Organization,
    Collaborator,
}

/// 一個 repo。`id` 是穩定鍵，改名或轉移後不變；`full_name` 只用來顯示與組網址。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoInfo {
    pub id: i64,
    pub full_name: String,
    pub name: String,
    pub owner_id: i64,
    pub owner_login: String,
    pub owner_type: String,
    pub is_private: bool,
    pub is_fork: bool,
    pub is_archived: bool,
    pub is_disabled: bool,
    pub default_branch: String,
    pub html_url: String,
    pub pushed_at: Option<DateTimeOffset>,
    pub category: RepoCategory,
}

/// 使用者在 repo 管理頁做的選擇，存在 DB，不寫進設定檔。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RepoOverride {
    pub muted: bool,
    pub force_included: bool,
}

impl RepoOverride {
    pub const NONE: Self = Self { muted: false, force_included: false };
}

/// repo 裡的一個 workflow（E3）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowInfo {
    pub repo_id: i64,
    pub id: i64,
    pub name: String,
    pub path: String,
    pub state: String,
    pub html_url: String,
}

impl WorkflowInfo {
    /// 只有 active 的 workflow 會被追蹤（spec §7.2）。
    pub fn is_active(&self) -> bool {
        self.state == "active"
    }
}

/// 一筆 workflow run 的最新 attempt（E4／E6）。`status`、`conclusion` 保留 API 原字串，判讀交給 `run_state_mapper`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunInfo {
    pub id: i64,
    pub repo_id: i64,
    pub workflow_id: i64,
    pub workflow_name: Option<String>,
    pub path: String,
    pub run_number: i32,
    pub run_attempt: i32,
    pub display_title: String,
    pub event: String,
    pub status: Option<String>,
    pub conclusion: Option<String>,
    pub head_branch: Option<String>,
    pub head_sha: String,
    pub head_repo_id: i64,
    pub head_repo_full_name: Option<String>,
    pub head_repo_html_url: Option<String>,
    pub actor_id: Option<i64>,
    pub actor_login: Option<String>,
    pub triggering_actor_login: Option<String>,
    pub pull_request_numbers: Vec<i32>,
    pub run_started_at: Option<DateTimeOffset>,
    pub created_at: DateTimeOffset,
    pub updated_at: DateTimeOffset,
    pub html_url: String,
}

/// 看過的某一次 attempt。API 只回最新 attempt，所以重跑前的結論要靠本地保存（spec §7.2）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunAttemptRecord {
    pub run_id: i64,
    pub attempt: i32,
    pub status: Option<String>,
    pub conclusion: Option<String>,
    pub run_started_at: Option<DateTimeOffset>,
    pub updated_at: DateTimeOffset,
}

/// 判定類別（spec §7.1）：決定算不算失敗、要不要加速輪詢、整體狀態。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunCategory {
    /// 未完成：queued、in_progress、requested、pending，以及不認得的非 completed 狀態。
    Pending,
    /// 等待核准：waiting，或 completed＋action_required。
    Waiting,
    Success,
    /// failure、timed_out、startup_failure。
    Failure,
    /// cancelled、skipped、neutral、stale，以及完成後不認得的結論。
    Gray,
}

impl RunCategory {
    pub fn is_completed(self) -> bool {
        matches!(self, Self::Success | Self::Failure | Self::Gray)
    }
}

/// 清單上的顯示狀態，每一種有自己的圖示形狀（spec §7.1）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DisplayState {
    Queued,
    InProgress,
    Waiting,
    Success,
    Failure,
    Cancelled,
    Skipped,
    Unknown,
}

impl DisplayState {
    pub const ALL: [Self; 8] = [
        Self::Queued,
        Self::InProgress,
        Self::Waiting,
        Self::Success,
        Self::Failure,
        Self::Cancelled,
        Self::Skipped,
        Self::Unknown,
    ];

    /// C# 列舉的名稱；settings.json 的篩選偏好存這個。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::InProgress => "InProgress",
            Self::Waiting => "Waiting",
            Self::Success => "Success",
            Self::Failure => "Failure",
            Self::Cancelled => "Cancelled",
            Self::Skipped => "Skipped",
            Self::Unknown => "Unknown",
        }
    }
}

/// 一筆 run 判讀後的狀態。`label` 是畫面上的文字（依語言），例如「失敗（逾時）」。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunState {
    pub display: DisplayState,
    pub category: RunCategory,
    pub label: Cow<'static, str>,
    pub raw_value: Option<String>,
}

impl RunState {
    /// 已經有最終結果（成功、失敗或灰色）。等待核准不算完成。
    pub fn is_completed(&self) -> bool {
        self.category.is_completed()
    }
}

/// 整體狀態，依優先序由上到下（spec §7.3）。系統匣圖示不依它變色；命令列的 overall 用它。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverallState {
    Failure,
    Pending,
    Success,
    NoData,
}

/// 全域性的連線問題，在系統匣圖示上用疊加角標表示（spec §7.3）。可以同時有好幾個。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConnectionIssue(pub u32);

impl ConnectionIssue {
    pub const NONE: Self = Self(0);
    pub const UNAUTHORIZED: Self = Self(1);
    pub const RATE_LIMITED: Self = Self(2);
    pub const OFFLINE: Self = Self(4);
    pub const SERVER_ERRORS: Self = Self(8);
    pub const VERSION_ERROR: Self = Self(16);

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0 && other.0 != 0
    }
}

impl std::ops::BitOr for ConnectionIssue {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for ConnectionIssue {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// 開啟中的 PR（E7）。`head_repo_id` 文件標 required，保守起見仍可為空。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestInfo {
    pub repo_id: i64,
    pub number: i32,
    pub head_repo_id: Option<i64>,
    pub head_repo_full_name: Option<String>,
    pub head_ref: String,
    pub head_sha: String,
    pub html_url: String,
}

/// run 底下的一個 job（E8），只在複製失敗 log 時使用。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobInfo {
    pub id: i64,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub started_at: Option<DateTimeOffset>,
    pub completed_at: Option<DateTimeOffset>,
    pub html_url: Option<String>,
}

/// 目前登入的 GitHub 帳號（E1）。比對「是不是我」一律用 `user_id`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountInfo {
    pub user_id: i64,
    pub login: String,
}

/// 專案自己的最新 release（E15），只用於檢查新版本。兩個欄位都可能缺：200 就算檢查完成，缺值由 `updates` 判斷。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: Option<String>,
    pub html_url: Option<String>,
}
