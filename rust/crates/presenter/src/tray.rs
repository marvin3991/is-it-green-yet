//! 系統匣圖示、說明文字與選單的內容（TrayIconController.cs；spec §12）。
//!
//! 只在 UI 執行緒使用。圖示固定是 App 圖示 `Assets/app.ico`，不隨整體狀態改變（2026-12-05 起，見 docs/spec-deviations.md）；
//! 有連線問題時右下角疊加角標，不做動畫。畫圖示與角標（TrayIconFactory.cs）、加進系統匣是 `iigy-win` 的 `tray_image` 與 `tray_icon`。
//!
//! 系統匣不可用時降級成一般視窗，見 [`crate::app_startup::Shell::create_tray_icon`] 與 `MainWindow::tray_failed`。

use std::sync::Arc;

use iigy_core::engine::MonitorSnapshot;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::models::{AppSettings, ConnectionIssue, RefreshMode};
use iigy_core::time::{DateTimeOffset, TimeProvider};
use iigy_core::tracking::{StatusSummary, status_aggregator};

use crate::app_startup::APP_TITLE;
use crate::window_navigator::DialogWindow;

/// 說明文字的長度上限（UTF-16 字元數）：`NOTIFYICONDATAW.szTip` 是 128 個字元，含結尾的 0。
pub const MAX_TOOLTIP_LENGTH: usize = 127;

/// 截短原因行時接在後面的省略號。
const ELLIPSIS: &str = "…";

/// 截短處去掉的結尾字元：原因行之間的分隔「 · 」（spec §7.4）。
const TRAILING_SEPARATORS: [char; 2] = [' ', '·'];

/// 圖示加不進系統匣時 error.log 的標題。不跳訊息（spec §12、§15）。
pub(crate) const TRAY_FAILED_CONTEXT: &str = "建立系統匣圖示失敗，改成一般視窗";

/// 套用快照失敗時 error.log 的標題。快照會一直來，不能每次都跳對話框：App 用 `AppHost::report_background_error` 回報。
pub const APPLY_FAILED_CONTEXT: &str = "更新系統匣圖示";

/// 右鍵選單的動作；左鍵點圖示等同 [`Self::Open`]。選單關掉之後才執行，再開的對話框才不會疊在選單上。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    /// 把主視窗叫到前景：`MainWindow::bring_to_front`。
    Open,
    /// 全量刷新：`MainWindow::refresh_now`。
    Refresh,
    /// 暫停或恢復自動更新：`MainWindow::toggle_auto_refresh_paused`（spec §10.3）。
    TogglePause,
    /// 開啟對話框：`WindowNavigator::open`。
    OpenDialog(DialogWindow),
    /// 用檔案總管開啟資料夾，結果交給 `AppErrors::finish_open_data_folder`。
    OpenDataFolder,
    /// 真正結束程式：`MainWindow::exit_application`，再關閉主視窗。
    Exit,
}

/// 選單的一列。選單裡的項目一律可以按，C# 版沒有停用的情況。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayMenuEntry {
    Item { text: &'static str, action: TrayAction },
    Separator,
}

/// 這次有變的部分；`None` 是沒變，不必呼叫 `Shell_NotifyIcon(NIM_MODIFY)`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct TrayUpdate {
    /// 要不要疊加角標。
    pub badge: Option<bool>,
    pub tooltip: Option<String>,
}

/// 最近一次套用的快照裡說明文字要的部分：換語言時用它重組。
struct Applied {
    summary: StatusSummary,
    last_updated_utc: Option<DateTimeOffset>,
    issue_line: Option<String>,
}

pub struct TrayIconController {
    time: Arc<dyn TimeProvider>,
    badge: bool,
    tooltip: String,
    applied: Option<Applied>,
}

impl TrayIconController {
    /// 加入系統匣時的樣子：沒有角標，說明文字只有名稱（spec §12、§7.4 的第一行），收到第一份快照才換成狀態文字。
    /// Windows 11 會把加入當下的說明文字存成這個圖示的名稱（`HKCU\Control Panel\NotifyIconSettings` 的 InitialTooltip，
    /// 「設定 > 個人化 > 工作列 > 其他系統匣圖示」顯示的就是它；2026-10-26 實測），狀態文字不能留在那裡。
    /// 所以加入圖示一定要在套用任何快照之前，用的是這時的 [`Self::tooltip`]。
    pub fn new(time: Arc<dyn TimeProvider>) -> Self {
        Self { time, badge: false, tooltip: APP_TITLE.to_owned(), applied: None }
    }

    /// 要不要疊加角標：有連線問題（未登入、全域暫停、離線、持續 5xx、API 版本錯誤，spec §7.3）。
    pub fn badge(&self) -> bool {
        self.badge
    }

    pub fn tooltip(&self) -> &str {
        &self.tooltip
    }

    /// 依快照更新角標與說明文字：說明文字寫進行中與失敗的數量。
    pub fn apply_snapshot(&mut self, snapshot: &MonitorSnapshot) -> TrayUpdate {
        self.applied = Some(Applied {
            summary: snapshot.summary.clone(),
            last_updated_utc: snapshot.last_updated_utc,
            issue_line: snapshot.tray_issue_line.clone(),
        });
        self.refresh()
    }

    /// 換了語言：說明文字用最近一次的快照重組（原因行由引擎產生，下一份快照就是新的語言）。
    /// 選單的文字每次開啟時才取（[`Self::menu`]），不必另外更新。
    pub fn refresh_language(&mut self) -> TrayUpdate {
        self.refresh()
    }

    /// 選單的內容，每次開啟時用目前的設定呼叫：現在是不是暫停自動更新，決定顯示「暫停」還是「恢復」。
    pub fn menu(settings: &AppSettings) -> [TrayMenuEntry; 10] {
        let is_paused = settings.refresh_mode == RefreshMode::Paused;
        let text = localization::of(localization::current());
        let item = |text, action| TrayMenuEntry::Item { text, action };
        [
            item(text.tray_open, TrayAction::Open),
            TrayMenuEntry::Separator,
            item(text.tray_refresh, TrayAction::Refresh),
            item(if is_paused { text.tray_resume } else { text.tray_pause }, TrayAction::TogglePause),
            TrayMenuEntry::Separator,
            item(text.common_repo_manager, TrayAction::OpenDialog(DialogWindow::RepoManager)),
            item(text.common_settings, TrayAction::OpenDialog(DialogWindow::Settings)),
            item(text.common_open_folder, TrayAction::OpenDataFolder),
            TrayMenuEntry::Separator,
            item(text.tray_exit, TrayAction::Exit),
        ]
    }

    fn refresh(&mut self) -> TrayUpdate {
        let Some(applied) = &self.applied else {
            return TrayUpdate::default();
        };

        let badge = applied.summary.issues != ConnectionIssue::NONE;
        let last_updated = applied.last_updated_utc.map(|updated| self.time.to_local(updated));
        let tooltip = fit_tooltip(&applied.summary, last_updated, applied.issue_line.as_deref());
        let update = TrayUpdate {
            badge: (badge != self.badge).then_some(badge),
            tooltip: (tooltip != self.tooltip).then(|| tooltip.clone()),
        };
        self.badge = badge;
        self.tooltip = tooltip;
        update
    }
}

/// 用共用的目前語言（[`localization::current`]）。
pub fn fit_tooltip(
    summary: &StatusSummary,
    last_updated_local: Option<DateTimeOffset>,
    issue_line: Option<&str>,
) -> String {
    fit_tooltip_in(summary, last_updated_local, issue_line, localization::current())
}

/// 系統匣的說明文字（spec §7.4）：[`status_aggregator::tray_tooltip`] 的內容超過 [`MAX_TOOLTIP_LENGTH`] 時，
/// 先截短原因那一行（尾端加「…」）；連前兩行都放不下（不會發生，仍防著）才截整段。
pub fn fit_tooltip_in(
    summary: &StatusSummary,
    last_updated_local: Option<DateTimeOffset>,
    issue_line: Option<&str>,
    language: AppLanguage,
) -> String {
    let compose = |line: Option<&str>| status_aggregator::tray_tooltip_in(summary, last_updated_local, line, language);

    let full = compose(issue_line);
    if utf16_length(&full) <= MAX_TOOLTIP_LENGTH {
        return full;
    }

    if let Some(line) = issue_line.map(str::trim).filter(|line| !line.is_empty()) {
        // 原因行只剩省略號時的總長度，扣掉後就是原因行還能保留的字數。
        let keep = MAX_TOOLTIP_LENGTH.saturating_sub(utf16_length(&compose(Some(ELLIPSIS))));
        let kept = truncate(line, keep).trim_end_matches(TRAILING_SEPARATORS);
        if !kept.is_empty() {
            return compose(Some(&format!("{kept}{ELLIPSIS}")));
        }
    }

    let without_issue = compose(None);
    if utf16_length(&without_issue) <= MAX_TOOLTIP_LENGTH {
        return without_issue;
    }
    format!("{}{ELLIPSIS}", truncate(&without_issue, MAX_TOOLTIP_LENGTH - utf16_length(ELLIPSIS)))
}

fn utf16_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// 保留前 `length` 個 UTF-16 字元；不把佔兩個的字元（例如 emoji）切成兩半。
fn truncate(text: &str, length: usize) -> &str {
    let mut used = 0;
    let end = text.char_indices().find_map(|(at, char)| {
        used += char.len_utf16();
        (used > length).then_some(at)
    });
    &text[..end.unwrap_or(text.len())]
}
