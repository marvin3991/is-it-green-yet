//! 開啟其他視窗的入口（WindowNavigator.cs）：主畫面的標題列、橫幅、空狀態與系統匣選單都走這裡（spec §10、§12）。
//!
//! repo 管理頁與設定頁都是對話框。已經開著時再叫一次（例如從系統匣），只把開著的那一個叫到前景。
//! 兩個可以同時開著：對話框開著時其他視窗停用，但系統匣選單照樣能用。

/// 開啟資料夾失敗時 error.log 的標題（spec §10.2、§11.2、§12）。三個入口的提示不同：
/// 主畫面是訊息條、設定頁是底部的錯誤、系統匣是錯誤對話框，各自的 `finish_open_data_folder` 決定。
pub(crate) const OPEN_DATA_FOLDER_FAILED_CONTEXT: &str = "開啟資料夾失敗";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogWindow {
    /// spec §11.1；用 `RepoManagerWindow::new` 建立。
    RepoManager,
    /// spec §11.2；用 `SettingsWindow::new` 建立，關掉之後如果存過設定，主視窗要套用。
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Navigation {
    /// 已經開著：最小化時先還原，再叫到前景。
    BringToFront(DialogWindow),
    /// 開啟；關掉時（包括開到一半失敗）一定要呼叫 [`WindowNavigator::closed`]。
    Open(DialogWindow, DialogPlacement),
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

    pub fn open(&mut self, window: DialogWindow, main_window_visible: bool) -> Navigation {
        if std::mem::replace(self.slot(window), true) {
            Navigation::BringToFront(window)
        } else {
            Navigation::Open(window, DialogPlacement::for_main_window(main_window_visible))
        }
    }

    pub fn closed(&mut self, window: DialogWindow) {
        *self.slot(window) = false;
    }

    fn slot(&mut self, window: DialogWindow) -> &mut bool {
        match window {
            DialogWindow::RepoManager => &mut self.repo_manager_open,
            DialogWindow::Settings => &mut self.settings_open,
        }
    }
}
