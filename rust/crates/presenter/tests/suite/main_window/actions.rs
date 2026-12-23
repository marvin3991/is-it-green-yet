use iigy_core::CoreError;
use iigy_core::engine::EngineCommand;
use iigy_core::models::RefreshMode;
use iigy_presenter::main_view_model::MainAction;
use iigy_presenter::main_window::MainEffect;
use iigy_presenter::main_window::view::{Dropdown, DropdownChoice};
use iigy_presenter::window_navigator::DialogWindow;

use super::support::World;

/// spec §10.3：單選，點了就套用並關閉；交給引擎並存檔。
#[test]
fn 選自動更新的模式() {
    let mut world = World::new();
    world.main.toggle_dropdown(Dropdown::RefreshMode);
    let dropdown = world.view().dropdown.expect("open");
    let texts: Vec<&str> = dropdown.items.iter().map(|item| item.text.as_str()).collect();
    assert_eq!(texts, ["自動", "30 秒", "1 分", "5 分", "暫停"]);
    assert_eq!(dropdown.items.iter().position(|item| item.checked), Some(0));
    assert!(!dropdown.stays_open);

    world.main.choose(&mut world.host, &dropdown.items[3].choice);
    assert_eq!(world.view().dropdown, None);
    assert_eq!(world.view().refresh_mode_text, "自動更新：5 分");
    assert_eq!(world.host.take_posted(), [EngineCommand::SetRefreshMode(RefreshMode::Minutes5)]);
    assert_eq!(world.host.saved.borrow()[0].refresh_mode, RefreshMode::Minutes5);
}

#[test]
fn 選同一個模式時不送指令也不存檔() {
    let mut world = World::new();
    world.main.choose(&mut world.host, &DropdownChoice::RefreshMode(RefreshMode::Auto));
    assert!(world.host.take_posted().is_empty() && world.host.saved.borrow().is_empty());
}

/// spec §10.3：恢復時回到暫停前的模式。
#[test]
fn 系統匣暫停與恢復回到原本的模式() {
    let mut world = World::with_settings(|settings| settings.refresh_mode = RefreshMode::Seconds30);
    world.main.toggle_auto_refresh_paused(&mut world.host);
    let settings = &world.host.settings;
    assert_eq!((settings.refresh_mode, settings.previous_refresh_mode), (RefreshMode::Paused, RefreshMode::Seconds30));

    world.main.toggle_auto_refresh_paused(&mut world.host);
    assert_eq!(world.host.settings.refresh_mode, RefreshMode::Seconds30);
    assert_eq!(world.view().refresh_mode_text, "自動更新：30 秒");
    let modes = [RefreshMode::Paused, RefreshMode::Seconds30].map(EngineCommand::SetRefreshMode);
    assert_eq!(world.host.take_posted(), modes);
}

/// 已經暫停時再選一次「暫停」不能把前一個模式蓋成「暫停」。
#[test]
fn 重複暫停不會忘記前一個模式() {
    let mut world = World::with_settings(|settings| settings.refresh_mode = RefreshMode::Minute1);
    world.main.set_refresh_mode(&mut world.host, RefreshMode::Paused);
    world.main.set_refresh_mode(&mut world.host, RefreshMode::Paused);
    assert_eq!(world.host.settings.previous_refresh_mode, RefreshMode::Minute1);
}

#[test]
fn 橫幅與空狀態的按鈕() {
    let mut world = World::new();
    assert!(world.main.perform(&mut world.host, MainAction::RecheckAuth).is_none());
    assert!(world.main.perform(&mut world.host, MainAction::RetryNow).is_none());
    assert_eq!(world.host.take_posted(), [EngineCommand::RecheckAuth, EngineCommand::RefreshAll]);

    let mut perform = |action| world.main.perform(&mut world.host, action);
    for window in [DialogWindow::Settings, DialogWindow::RepoManager] {
        let effect = perform(MainAction::OpenDialog(window));
        assert!(matches!(effect, Some(MainEffect::OpenDialog(opened)) if opened == window), "{effect:?}");
    }
    assert!(matches!(perform(MainAction::OpenDataFolder), Some(MainEffect::OpenDataFolder)));
}

#[test]
fn 資料夾開不起來時寫記錄並提示() {
    let mut world = World::new();
    world.main.finish_open_data_folder(&world.host, Ok(()));
    assert_eq!(world.snackbar(), None);

    let refused = CoreError::Os { code: 5, message: "access denied".into() };
    world.main.finish_open_data_folder(&world.host, Err(refused));
    assert_eq!(world.snackbar().as_deref(), Some("無法開啟資料夾，詳細內容已記錄到 error.log。"));
    let log = world.host.error_log_text();
    assert!(log.contains("開啟資料夾失敗") && log.contains("access denied"), "{log}");
}

/// 按鈕的文字說的是按下去會做什麼。
#[test]
fn 置頂按鈕() {
    let mut world = World::new();
    assert_eq!((world.view().topmost, world.view().title_bar.pin_label), (false, "視窗置頂"));
    world.main.toggle_pin(&mut world.host);
    assert_eq!((world.view().topmost, world.view().title_bar.pin_label), (true, "取消視窗置頂"));
    assert!(world.host.saved.borrow()[0].always_on_top);
}

/// 記憶體裡的值照樣改，只提示可能不會保留。
#[test]
fn 存檔失敗時寫記錄並提示() {
    let mut world = World::new();
    world.host.fail_to_save.set(true);
    world.main.toggle_pin(&mut world.host);
    assert!(world.view().topmost);
    assert_eq!(world.snackbar().as_deref(), Some("設定儲存失敗，這次的變更可能不會保留。"));
    let log = world.host.error_log_text();
    assert!(log.contains("儲存設定失敗") && log.contains("disk full"), "{log}");
}
