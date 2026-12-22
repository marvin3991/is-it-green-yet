//! WindowNavigator.cs（C# 版沒有測試）；spec §10.2、§11、§12。

use std::path::Path;
use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::engine::EngineCommand;
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_presenter::window_navigator::{DialogPlacement, DialogWindow, Navigation, WindowNavigator, open_data_folder};
use iigy_test_support::{ManualClock, TempWorkspace};

#[test]
fn 開啟repo管理頁時抓一次協作repo的清單() {
    let mut navigator = WindowNavigator::new();

    assert_eq!(
        navigator.open_repo_manager(true),
        Navigation::Open {
            window: DialogWindow::RepoManager,
            placement: DialogPlacement::OverMainWindow,
            command: Some(EngineCommand::RepoManagerOpened),
        }
    );
    // 已經開著：只叫到前景，不再抓一次。
    assert_eq!(navigator.open_repo_manager(true), Navigation::BringToFront(DialogWindow::RepoManager));

    navigator.closed(DialogWindow::RepoManager);
    assert!(matches!(navigator.open_repo_manager(true), Navigation::Open { command: Some(_), .. }));
}

#[test]
fn 主視窗收在系統匣時設定頁在螢幕置中() {
    let mut navigator = WindowNavigator::new();

    assert_eq!(
        navigator.open_settings(false),
        Navigation::Open {
            window: DialogWindow::Settings,
            placement: DialogPlacement::CenterOfScreenInTaskbar,
            command: None,
        }
    );
    assert_eq!(navigator.open_settings(true), Navigation::BringToFront(DialogWindow::Settings));
}

#[test]
fn 兩個對話框各自記住是不是開著() {
    let mut navigator = WindowNavigator::new();
    let _ = navigator.open_settings(true);

    assert!(matches!(navigator.open_repo_manager(true), Navigation::Open { .. }));
    navigator.closed(DialogWindow::RepoManager);

    assert_eq!(navigator.open_settings(true), Navigation::BringToFront(DialogWindow::Settings));
}

#[test]
fn 資料夾開不起來時寫記錄() {
    let workspace = TempWorkspace::new();
    let clock = ManualClock::new(DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO));
    let error_log = ErrorLog::new(workspace.root(), Arc::new(SecretRedactor::new()), clock);

    let opened = |path: &Path| {
        assert_eq!(path, workspace.root());
        Ok(())
    };
    assert!(open_data_folder(workspace.root(), opened, &error_log));
    assert!(!workspace.paths().error_log_path().exists());

    let refused = |_: &Path| Err(CoreError::Os { code: 5, message: "存取被拒".to_owned() });
    assert!(!open_data_folder(workspace.root(), refused, &error_log));
    let log = std::fs::read_to_string(workspace.paths().error_log_path()).unwrap();
    assert!(log.contains("開啟資料夾失敗") && log.contains("存取被拒"), "{log}");
}
