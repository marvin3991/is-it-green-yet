//! WindowNavigator.cs（C# 版沒有測試）；spec §11、§12。

use iigy_presenter::window_navigator::{DialogPlacement, DialogWindow, Navigation, WindowNavigator};

use DialogWindow::{RepoManager, Settings};

#[test]
fn 已經開著時只叫到前景_關掉之後才能再開() {
    let mut navigator = WindowNavigator::new();

    assert_eq!(navigator.open(RepoManager, true), Navigation::Open(RepoManager, DialogPlacement::OverMainWindow));
    assert_eq!(navigator.open(RepoManager, true), Navigation::BringToFront(RepoManager));

    navigator.closed(RepoManager);
    assert!(matches!(navigator.open(RepoManager, true), Navigation::Open(..)));
}

#[test]
fn 主視窗收在系統匣時在螢幕置中() {
    let mut navigator = WindowNavigator::new();

    let opened = navigator.open(Settings, false);

    assert_eq!(opened, Navigation::Open(Settings, DialogPlacement::CenterOfScreenInTaskbar));
}

#[test]
fn 兩個對話框各自記住是不是開著() {
    let mut navigator = WindowNavigator::new();
    let _ = navigator.open(Settings, true);

    assert!(matches!(navigator.open(RepoManager, true), Navigation::Open(..)));
    navigator.closed(RepoManager);

    assert_eq!(navigator.open(Settings, true), Navigation::BringToFront(Settings));
}
