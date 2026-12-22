//! 通知（Notifications/*.cs；spec §9）。這裡是共用的型別。

mod notification_planner;
pub(crate) mod notification_queue;

use std::sync::Arc;

pub use notification_planner::NotificationPlanner;
pub use notification_queue::NotificationQueue;

use crate::Result;
use crate::models::{RunInfo, RunState};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::uri::Uri;

/// spec §9.1 的三種通知。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NotificationKind {
    TrackedFailure,
    MyRunSucceeded,
    WatchedRunDone,
}

impl NotificationKind {
    /// 存進 cache.db 的名稱（C# 列舉的名稱）。
    pub const fn name(self) -> &'static str {
        match self {
            Self::TrackedFailure => "TrackedFailure",
            Self::MyRunSucceeded => "MyRunSucceeded",
            Self::WatchedRunDone => "WatchedRunDone",
        }
    }
}

/// 通知去重紀錄（cache.db 的 notified 表），重啟後不重發。
pub trait NotifiedStore: Send + Sync {
    fn contains(&self, run_id: i64, run_attempt: i32, conclusion: &str) -> Result<bool>;

    fn add(
        &self,
        run_id: i64,
        run_attempt: i32,
        conclusion: &str,
        kind: Option<NotificationKind>,
        suppressed: bool,
        at: DateTimeOffset,
    ) -> Result<()>;
}

/// 一次「完成觀察」：某個 (run_id, run_attempt) 在本次執行中第一次被看到是完成狀態。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionObservation {
    pub run: Arc<RunInfo>,
    pub state: RunState,
    pub repo_full_name: String,
    pub is_tracked: bool,
    pub is_watched: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotificationOptions {
    pub tracked_failure: bool,
    pub my_run_succeeded: bool,
    pub watched_run_done: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedNotification {
    pub run: Arc<RunInfo>,
    pub state: RunState,
    pub repo_full_name: String,
    pub kind: NotificationKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastTone {
    Failure,
    Success,
    Neutral,
}

/// `url` 是 `None`：run 的網址不合法，點了不會開啟（C# 版用 `about:blank`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastLine {
    pub text: String,
    pub url: Option<Uri>,
    pub tone: ToastTone,
}

/// `open_url`：單筆時是該 run；只有新版本時是 release；彙總時是 `None`（點空白處開主視窗）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastContent {
    pub title: String,
    pub lines: Vec<ToastLine>,
    pub more_text: Option<String>,
    pub tone: ToastTone,
    pub duration: TimeSpan,
    pub open_url: Option<Uri>,
}

/// 要通知的新版本。`version` 不含 `v` 與 build metadata，也是記成「已通知版本」的值；`url` 已通過連結白名單。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateNotice {
    pub version: String,
    pub url: Uri,
}
