//! 開啟其他視窗與資料夾的入口（WindowNavigator.cs）：主畫面的標題列、橫幅、空狀態與系統匣選單都走這裡（spec §10、§12）。
//!
//! repo 管理頁與設定頁都是對話框。已經開著時再叫一次（例如從系統匣），只把開著的那一個叫到前景。

use std::path::Path;

use iigy_core::Result;
use iigy_core::engine::EngineCommand;
use iigy_core::error::attempt;
use iigy_core::logging::ErrorLog;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogWindow {
    /// spec §11.1。
    RepoManager,
    /// spec §11.2。關掉之後如果存過設定，主視窗要套用。
    Settings,
}

/// 對話框擺在哪裡。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogPlacement {
    /// 主視窗是 owner，置中在它上面。
    OverMainWindow,
    /// 主視窗看不到（收在系統匣、啟動失敗）時沒有 owner：在螢幕置中並出現在工作列，否則找不到這個視窗。
    CenterOfScreenInTaskbar,
}

impl DialogPlacement {
    pub const fn for_main_window(visible: bool) -> Self {
        if visible { Self::OverMainWindow } else { Self::CenterOfScreenInTaskbar }
    }
}

#[derive(Clone, Debug, PartialEq)]
#[must_use]
pub enum Navigation {
    /// 已經開著：最小化時先還原，再叫到前景。
    BringToFront(DialogWindow),
    /// 開啟；關掉時（包括開到一半失敗）一定要呼叫 [`WindowNavigator::closed`]。
    Open { window: DialogWindow, placement: DialogPlacement, command: Option<EngineCommand> },
}

#[derive(Debug, Default)]
pub struct WindowNavigator {
    repo_manager_open: bool,
    settings_open: bool,
}

impl WindowNavigator {
    pub fn new() -> Self {
        Self::default()
    }

    /// 開啟 repo 管理頁時抓一次清單 B，才列得出所有看得到的 repo（spec §5.1、§11.1）：`command` 在顯示視窗之前交給引擎，
    /// 抓回來後由快照更新清單。
    pub fn open_repo_manager(&mut self, main_window_visible: bool) -> Navigation {
        self.open(DialogWindow::RepoManager, main_window_visible, Some(EngineCommand::RepoManagerOpened))
    }

    pub fn open_settings(&mut self, main_window_visible: bool) -> Navigation {
        self.open(DialogWindow::Settings, main_window_visible, None)
    }

    pub fn closed(&mut self, window: DialogWindow) {
        *self.slot(window) = false;
    }

    fn open(&mut self, window: DialogWindow, main_window_visible: bool, command: Option<EngineCommand>) -> Navigation {
        if std::mem::replace(self.slot(window), true) {
            return Navigation::BringToFront(window);
        }
        Navigation::Open { window, placement: DialogPlacement::for_main_window(main_window_visible), command }
    }

    fn slot(&mut self, window: DialogWindow) -> &mut bool {
        match window {
            DialogWindow::RepoManager => &mut self.repo_manager_open,
            DialogWindow::Settings => &mut self.settings_open,
        }
    }
}

/// 用檔案總管開啟 `%LOCALAPPDATA%\IsItGreenYet`（spec §10.2、§11.2、§12）。開不起來時回 `false`（已寫 error.log），
/// 由呼叫端用 `common_folder_failed` 提示：主畫面是訊息條，系統匣是錯誤對話框。
pub fn open_data_folder(folder: &Path, launch: impl FnOnce(&Path) -> Result<()>, error_log: &ErrorLog) -> bool {
    match attempt(|| launch(folder)) {
        Ok(()) => true,
        Err(error) => {
            error_log.write("開啟資料夾失敗", &error);
            false
        }
    }
}
