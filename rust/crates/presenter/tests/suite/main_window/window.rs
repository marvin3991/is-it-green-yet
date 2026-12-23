use iigy_core::CoreError;
use iigy_presenter::main_window::{BringToFront, CloseDecision};
use iigy_presenter::window_placement::{DipRect, WindowState};

use super::support::{World, in_progress, snapshot};

const BOUNDS: DipRect = DipRect { left: 10.0, top: 20.0, width: 800.0, height: 500.0 };

fn close(world: &mut World) -> CloseDecision {
    world.main.close_requested(&mut world.host, WindowState::Normal, Some(BOUNDS))
}

/// spec §10.1、§12：✕ 預設收到系統匣；系統匣不可用、設定關掉、或從系統匣按「結束」時才真的關閉。
#[test]
fn 關閉鈕收到系統匣或結束() {
    let mut world = World::new();
    assert_eq!(world.view().title_bar.close_label, "結束");
    assert_eq!(close(&mut world), CloseDecision::Close, "系統匣不可用");

    world.main.set_tray_available(true);
    assert_eq!(world.view().title_bar.close_label, "收到系統匣");
    assert_eq!(close(&mut world), CloseDecision::HideToTray);

    world.host.settings.minimize_to_tray = false;
    assert_eq!(world.view().title_bar.close_label, "結束");
    assert_eq!(close(&mut world), CloseDecision::Close);

    world.host.settings.minimize_to_tray = true;
    world.main.exit_application();
    assert_eq!(close(&mut world), CloseDecision::Close, "系統匣的「結束」");
}

/// 收到系統匣時也存。
#[test]
fn 關閉時存好位置() {
    let mut world = World::new();
    world.main.set_tray_available(true);
    let _ = close(&mut world);
    let saved = world.host.saved.borrow()[0].window.clone();
    assert_eq!((saved.left, saved.top, saved.width, saved.height), (Some(10.0), Some(20.0), 800.0, 500.0));
    assert!(!saved.maximized);
}

/// 例如開機只在系統匣：從沒顯示過時不覆蓋舊值，也不存檔。
#[test]
fn 從沒顯示過的視窗不存位置() {
    let mut world = World::new();
    let _ = world.main.close_requested(&mut world.host, WindowState::Normal, None);
    assert!(world.host.saved.borrow().is_empty());
}

#[test]
fn 程式由別處結束時補存位置只存一次() {
    let mut world = World::new();
    world.main.shutdown_started(&mut world.host, WindowState::Maximized, Some(BOUNDS));
    assert!(world.host.saved.borrow()[0].window.maximized);

    let mut world = World::new();
    let _ = close(&mut world);
    world.main.closed();
    world.main.shutdown_started(&mut world.host, WindowState::Normal, Some(BOUNDS));
    assert_eq!(world.host.saved.borrow().len(), 1);
}

/// 同 SAM：最小化之前是最大化就回到最大化；置頂只是暫時的，除非設定是置頂。
#[test]
fn 叫回前景() {
    let mut world = World::new();
    let step = |world: &World, state| world.main.bring_to_front(&world.host.settings, state);
    let expected = |restore_to, topmost_after| BringToFront { restore_to, topmost_after };
    assert_eq!(step(&world, WindowState::Normal), expected(None, false));
    assert_eq!(step(&world, WindowState::Minimized), expected(Some(WindowState::Normal), false));

    world.main.window_state_changed(WindowState::Maximized);
    world.main.window_state_changed(WindowState::Minimized);
    world.host.settings.always_on_top = true;
    assert_eq!(step(&world, WindowState::Minimized), expected(Some(WindowState::Maximized), true));
}

#[test]
fn 儲存時是最大化的視窗建好之後才最大化() {
    let mut world = World::with_settings(|settings| settings.window.maximized = true);
    assert!(world.main.window_created());
    assert!(!world.main.window_created());
    assert!(!World::new().main.window_created());
}

#[test]
fn 關掉之後沒有計時器() {
    let mut world = World::showing(snapshot(vec![in_progress(1)]));
    world.main.show_message("hello");
    world.main.closed();
    assert_eq!(world.main.next_tick(), None);
}

/// 登入時工作列可能還沒準備好，圖示加不進去要重試一陣子才知道。這時視窗收在系統匣的話一定要叫出來。
#[test]
fn 啟動之後才知道系統匣不能用() {
    let error = CoreError::Os { code: 1460, message: "timeout".into() };
    let mut world = World::new();
    world.main.set_tray_available(true);
    assert!(!world.main.tray_failed(&world.host, &error), "已經看得到");
    assert_eq!(world.view().title_bar.close_label, "結束");
    assert_eq!(close(&mut world), CloseDecision::Close);
    let log = world.host.error_log_text();
    assert!(log.contains("建立系統匣圖示失敗，改成一般視窗") && log.contains("timeout"), "{log}");

    world.main.set_visible(&world.host, false);
    assert!(world.main.tray_failed(&world.host, &error));
}
