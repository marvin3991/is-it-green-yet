//! run 的右鍵選單與 ⋯ 選單的內容（MainWindow.xaml 的 `Menu.Run`；spec §10.9、第二階段 spec §9.1）。兩者是同一個選單。

use iigy_core::github::WriteAction;
use iigy_core::localization::{self, write_text};

use crate::run_row_view_model::{RunRowView, WriteActionView};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunCommand {
    OpenRun,
    OpenPullRequest,
    OpenCommit,
    CopyRunUrl,
    CopyFailedLog,
    /// 「這筆完成時通知我」：再點一次取消。
    ToggleWatch,
    MuteRepo,
    Write(WriteAction),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunMenuItem {
    pub command: RunCommand,
    pub text: &'static str,
    /// 報讀名稱。已標記的「這筆完成時通知我」加上「已標記」（畫面上是勾號）：不用報讀軟體的勾選狀態，
    /// 那個動作只改勾號，不會執行項目。
    pub accessible_name: &'static str,
    pub enabled: bool,
    pub checked: bool,
    /// 停用的原因：tooltip（停用的項目也要顯示）與報讀說明；可以用時是 `None`，不顯示空的 tooltip。
    pub disabled_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunMenuEntry {
    Item(RunMenuItem),
    Separator,
}

/// 只列出現在會出現的項目，由上到下。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunMenuView {
    pub entries: Vec<RunMenuEntry>,
    /// 文字左邊要不要留勾選欄：只有在有項目可以勾選時才留（同 Windows 11）。
    pub has_check_column: bool,
}

impl RunMenuView {
    pub fn of(row: &RunRowView) -> Self {
        let texts = localization::of(localization::current());
        let mut entries = vec![item(RunCommand::OpenRun, texts.menu_open_run)];
        if row.pull_request_link.is_some() {
            entries.push(item(RunCommand::OpenPullRequest, texts.menu_open_pull_request));
        }
        entries.push(item(RunCommand::OpenCommit, texts.menu_open_commit));
        entries.push(item(RunCommand::CopyRunUrl, texts.menu_copy_run_url));
        if row.can_copy_failed_log {
            entries.push(item(RunCommand::CopyFailedLog, texts.menu_copy_failed_log));
        }
        if row.can_watch {
            entries.push(RunMenuEntry::Item(RunMenuItem {
                command: RunCommand::ToggleWatch,
                text: texts.menu_watch,
                accessible_name: if row.is_watched { texts.menu_watch_checked } else { texts.menu_watch },
                enabled: true,
                checked: row.is_watched,
                disabled_reason: None,
            }));
        }
        entries.push(item(RunCommand::MuteRepo, texts.menu_mute_repo));

        // 寫入：寫入功能開啟時才出現分隔線與這些項目，關閉時選單和第一階段相同（第二階段 spec §9.1）。
        if let Some(actions) = &row.write_actions {
            entries.push(RunMenuEntry::Separator);
            entries.push(write_item(WriteAction::RerunFailedJobs, &actions.rerun_failed_jobs));
            entries.push(write_item(WriteAction::RerunAll, &actions.rerun_all));
            entries.push(write_item(WriteAction::Cancel, &actions.cancel));
            if let Some(force_cancel) = &actions.force_cancel {
                entries.push(write_item(WriteAction::ForceCancel, force_cancel));
            }
        }

        Self { entries, has_check_column: row.can_watch }
    }
}

fn item(command: RunCommand, text: &'static str) -> RunMenuEntry {
    RunMenuEntry::Item(RunMenuItem {
        command,
        text,
        accessible_name: text,
        enabled: true,
        checked: false,
        disabled_reason: None,
    })
}

fn write_item(action: WriteAction, view: &WriteActionView) -> RunMenuEntry {
    let text = write_text::menu_label(action, localization::current());
    RunMenuEntry::Item(RunMenuItem {
        command: RunCommand::Write(action),
        text,
        accessible_name: text,
        enabled: view.enabled,
        checked: false,
        disabled_reason: view.reason.clone(),
    })
}
