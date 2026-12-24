//! 使用者設定（AppSettings.cs；spec §14.2）。所有欄位都有可用的預設值。JSON 的讀寫在 `settings`。

use std::collections::HashSet;

use crate::is_blank;
use crate::localization::AppLanguage;
use crate::time::DateTimeOffset;
use crate::tuning;

/// 認證方式；settings.json 只記這個，不存 token（spec §13.3）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthMode {
    #[default]
    GhCli,
    Pat,
}

/// 「自動更新」下拉選單的選項（spec §10.3）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RefreshMode {
    #[default]
    Auto,
    Seconds30,
    Minute1,
    Minutes5,
    Paused,
}

/// 主視窗的位置與大小（96 DPI 的邏輯單位）。
#[derive(Clone, Debug, PartialEq)]
pub struct WindowPlacement {
    pub left: Option<f64>,
    pub top: Option<f64>,
    pub width: f64,
    pub height: f64,
    pub maximized: bool,
}

impl Default for WindowPlacement {
    fn default() -> Self {
        Self {
            left: None,
            top: None,
            width: tuning::WINDOW_DEFAULT_WIDTH,
            height: tuning::WINDOW_DEFAULT_HEIGHT,
            maximized: false,
        }
    }
}

/// 清單篩選偏好（不含搜尋文字，spec §10.4）。`statuses` 存 `DisplayState::name`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilterPreferences {
    pub repos: Vec<String>,
    pub workflows: Vec<String>,
    pub events: Vec<String>,
    pub statuses: Vec<String>,
    pub branches: Vec<String>,
    pub actors: Vec<String>,
    pub attention_only: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppSettings {
    pub auth_mode: AuthMode,
    /// 執行 gh 時移除 GH_TOKEN／GITHUB_TOKEN（Q32）。
    pub ignore_gh_token_env: bool,
    pub include_forks: bool,
    pub include_collaborator_repos: bool,
    pub refresh_mode: RefreshMode,
    /// 暫停前的模式；恢復時回到這裡。不可為 Paused。
    pub previous_refresh_mode: RefreshMode,
    pub notify_tracked_failure: bool,
    pub notify_my_run_success: bool,
    pub notify_watched_run_done: bool,
    pub failure_toast_seconds: i32,
    pub success_toast_seconds: i32,
    pub log_tail_lines: i32,
    pub always_on_top: bool,
    pub run_at_startup: bool,
    pub minimize_to_tray: bool,
    /// 允許重跑與取消（第二階段 spec D1、§9.5）；預設關閉。關閉時不送任何寫入請求，run 選單和第一階段相同。
    pub allow_write_actions: bool,
    /// 定期檢查新版本；預設開啟。關閉時完全不送檢查請求。
    pub check_for_updates: bool,
    /// 上次完成的檢查（200、304、404）的時間；空的表示從沒檢查過。由引擎透過 `UpdateCheckRecord` 交回，不在設定頁編輯。
    pub last_update_check_utc: Option<DateTimeOffset>,
    /// 已通知過的版本（不含 `v` 與 build metadata）；同一個版本只通知一次。
    pub last_notified_version: Option<String>,
    /// 沒有這個欄位（既有使用者）或不認得的值時是繁體中文。第一次執行的預設依 Windows 顯示語言，由 `SettingsService` 決定。
    pub language: AppLanguage,
    pub window: WindowPlacement,
    pub filters: FilterPreferences,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            auth_mode: AuthMode::GhCli,
            ignore_gh_token_env: false,
            include_forks: false,
            include_collaborator_repos: false,
            refresh_mode: RefreshMode::Auto,
            previous_refresh_mode: RefreshMode::Auto,
            notify_tracked_failure: true,
            notify_my_run_success: true,
            notify_watched_run_done: true,
            failure_toast_seconds: tuning::FAILURE_TOAST_SECONDS,
            success_toast_seconds: tuning::SUCCESS_TOAST_SECONDS,
            log_tail_lines: tuning::LOG_TAIL_LINES,
            always_on_top: false,
            run_at_startup: false,
            minimize_to_tray: true,
            allow_write_actions: false,
            check_for_updates: true,
            last_update_check_utc: None,
            last_notified_version: None,
            language: AppLanguage::default(),
            window: WindowPlacement::default(),
            filters: FilterPreferences::default(),
        }
    }
}

impl AppSettings {
    /// 把不合理的值修正回可用範圍，避免壞設定讓程式行為異常。
    pub fn normalized(mut self) -> Self {
        // 恢復自動更新時回到這個模式；存成 Paused 就永遠恢復不了（spec §10.3、§14.2）。
        if self.previous_refresh_mode == RefreshMode::Paused {
            self.previous_refresh_mode = RefreshMode::Auto;
        }
        self.failure_toast_seconds = in_range_or(
            self.failure_toast_seconds,
            tuning::FAILURE_TOAST_MIN_SECONDS,
            tuning::FAILURE_TOAST_MAX_SECONDS,
            tuning::FAILURE_TOAST_SECONDS,
        );
        self.success_toast_seconds = in_range_or(
            self.success_toast_seconds,
            tuning::SUCCESS_TOAST_MIN_SECONDS,
            tuning::SUCCESS_TOAST_MAX_SECONDS,
            tuning::SUCCESS_TOAST_SECONDS,
        );
        self.log_tail_lines = in_range_or(
            self.log_tail_lines,
            tuning::LOG_TAIL_LINES_MIN,
            tuning::LOG_TAIL_LINES_MAX,
            tuning::LOG_TAIL_LINES,
        );
        self.window = self.window.normalized();
        self.filters = self.filters.normalized();
        self
    }
}

pub(crate) fn in_range_or(value: i32, min: i32, max: i32, fallback: i32) -> i32 {
    if (min..=max).contains(&value) { value } else { fallback }
}

impl WindowPlacement {
    /// 寬高只有下限（spec §14.2），各自判斷；位置不檢查螢幕範圍，那要由 App 依實際螢幕判斷（spec §10.1）。
    fn normalized(self) -> Self {
        Self {
            left: self.left.filter(|left| left.is_finite()),
            top: self.top.filter(|top| top.is_finite()),
            width: size_or(self.width, tuning::WINDOW_MIN_WIDTH, tuning::WINDOW_DEFAULT_WIDTH),
            height: size_or(self.height, tuning::WINDOW_MIN_HEIGHT, tuning::WINDOW_DEFAULT_HEIGHT),
            maximized: self.maximized,
        }
    }
}

fn size_or(value: f64, min: f64, fallback: f64) -> f64 {
    if value.is_finite() && value >= min { value } else { fallback }
}

impl FilterPreferences {
    fn normalized(self) -> Self {
        Self {
            repos: clean_values(self.repos),
            workflows: clean_values(self.workflows),
            events: clean_values(self.events),
            statuses: clean_values(self.statuses),
            branches: clean_values(self.branches),
            actors: clean_values(self.actors),
            attention_only: self.attention_only,
        }
    }
}

/// 去掉空白與重複（分支與 workflow 名稱分大小寫），保留原本順序。不修剪頭尾空白：值要和清單上的名稱逐字比對（spec §10.4）。
/// 不認得的值（例如已不存在的 repo）照樣保留，讓你在篩選列取消勾選。
fn clean_values(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    values.into_iter().filter(|value| !is_blank(value) && seen.insert(value.clone())).collect()
}
