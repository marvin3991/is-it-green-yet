//! 每個視窗接上真的畫面邏輯：畫面的狀態怎麼來、使用者做的事怎麼變成事件。沒有引擎在跑，也沒有真的視窗。

#[path = "support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use iigy_app::app_window::{Placement, WindowId, WindowNotice};
use iigy_app::events::Event;
use iigy_app::ui;
use iigy_app::windows::{Confirm, ErrorWindow, HeaderEvent, Notices, RepoManager, Settings, ToastEvent, ToastUi};
use iigy_core::localization::write_text::{self, ConfirmTarget};
use iigy_core::localization::{self, AppLanguage};
use iigy_core::notifications::{ToastContent, ToastTone};
use iigy_core::time::TimeSpan;
use iigy_presenter::dialogs::{ConfirmDialogView, ErrorDialogView, NoticesDialogView};
use iigy_presenter::keyboard::Key as LogicalKey;
use iigy_presenter::repo_manager_view_model::RepoManagerWindow;
use iigy_presenter::settings_view_model::SettingsWindow;
use iigy_presenter::toast::ToastWindow;
use slint::platform::{Key, PointerEventButton};
use slint::{ComponentHandle, Global};
use support::headless;
use support::headless::{click, dead_areas, press, press_with, settle, show};
use support::stage::{HostStage, MainStage};

// ── 按鍵與關閉 ──────────────────────────────────────────────────────────

#[test]
fn 按鍵先問畫面邏輯_處理掉的不再往下送() {
    let main = MainStage::showing("docs", 1000.0, 640.0);
    let seen: Rc<RefCell<Vec<(WindowId, LogicalKey, bool)>>> = Rc::default();
    let record = seen.clone();
    main.stage.events.set_key_handler(move |window, press| {
        record.borrow_mut().push((window, press.key, press.modifiers.control));
        press.key == LogicalKey::Escape
    });
    press_with(main.ui(), &[Key::Control], 'f');
    press(main.ui(), Key::Escape);
    let seen = seen.borrow();
    assert!(seen.iter().all(|(window, ..)| *window == WindowId::Main), "{seen:?}");
    assert!(seen.iter().any(|(_, key, control)| *key == LogicalKey::F && *control), "{seen:?}");
    assert!(seen.iter().any(|(_, key, _)| *key == LogicalKey::Escape), "{seen:?}");
}

#[test]
fn 關閉鈕與系統的關閉都變成事件() {
    let main = MainStage::showing("few", 1000.0, 640.0);
    let label = main.logic.view(main.stage.host.settings()).title_bar.close_label;
    main.stage.events.take();
    headless::click_on(main.ui(), label);
    assert!(matches!(&main.stage.events.take()[..], [Event::Header(HeaderEvent::CloseClicked)]));

    main.ui().window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
    settle();
    let events = main.stage.events.take();
    let is_close = |event: &Event| {
        matches!(event, Event::Window { window: WindowId::Main, notice: WindowNotice::CloseRequested, .. })
    };
    assert!(events.iter().any(is_close), "{events:?}");
    assert!(main.ui().window().is_visible(), "要不要關由 App 決定");
}

// ── 其他視窗 ────────────────────────────────────────────────────────────

fn text_of_confirm() -> ConfirmDialogView {
    let target = ConfirmTarget {
        repo_full_name: "octo-org/sample-app".to_owned(),
        workflow: "CI".to_owned(),
        run_number: 128,
        attempt: 2,
        branch: None,
    };
    let action = iigy_core::github::WriteAction::Cancel;
    ConfirmDialogView::new(&write_text::confirm(action, &target, localization::current()))
}

fn toast_content() -> ToastContent {
    ToastContent {
        title: "octo-org/sample-app · CI 失敗".to_owned(),
        lines: Vec::new(),
        more_text: None,
        tone: ToastTone::Failure,
        duration: TimeSpan::from_secs(5),
        open_url: None,
    }
}

/// 自己的元件沒寫大小時是 0，畫面上看得到卻點不到。每個視窗加了東西之後都要過這一關。
#[test]
fn 每個視窗的滑鼠區域都有大小() {
    let main = MainStage::showing("writes", 1000.0, 640.0);
    assert_eq!(dead_areas(main.ui()), [""; 0], "主視窗");

    let stage = HostStage::new(AppLanguage::TraditionalChinese, |_| {});
    let place = || Placement::CenterOfScreen;
    let mut settings = Settings::new(&stage.events, place(), SettingsWindow::new(&stage.host)).unwrap();
    settings.refresh();
    show(settings.window.ui(), 720.0, 560.0);
    assert_eq!(dead_areas(settings.window.ui()), [""; 0], "設定");

    let logic = RepoManagerWindow::new(&stage.host);
    let mut repos = RepoManager::new(&stage.events, place(), logic).unwrap();
    repos.refresh();
    show(repos.window.ui(), 720.0, 560.0);
    assert_eq!(dead_areas(repos.window.ui()), [""; 0], "repo 管理");

    let confirm = Confirm::new(&stage.events, place(), text_of_confirm()).unwrap();
    show(confirm.window.ui(), 480.0, 255.0);
    assert_eq!(dead_areas(confirm.window.ui()), [""; 0], "確認");

    let error = ErrorWindow::new(&stage.events, place(), ErrorDialogView::new("IsItGreenYet", "訊息")).unwrap();
    show(error.window.ui(), 480.0, 220.0);
    assert_eq!(dead_areas(error.window.ui()), [""; 0], "錯誤");

    let notices = Notices::new(&stage.events, place(), NoticesDialogView::new()).unwrap();
    show(notices.window.ui(), 720.0, 560.0);
    assert_eq!(dead_areas(notices.window.ui()), [""; 0], "授權");

    let mut logic = ToastWindow::new(stage.host.time().clone());
    logic.present(toast_content());
    let mut toast = ToastUi::new(&stage.events).unwrap();
    toast.refresh(&logic.view().unwrap()).unwrap();
    show(toast.window.ui(), 300.0, 120.0);
    assert_eq!(dead_areas(toast.window.ui()), [""; 0], "提示");
}

#[test]
fn 確認對話框_預設是不要_按了送出答案() {
    let stage = HostStage::new(AppLanguage::TraditionalChinese, |_| {});
    let view = text_of_confirm();
    let confirm = Confirm::new(&stage.events, Placement::CenterOfScreen, view.clone()).unwrap();
    let ui = confirm.window.ui();
    show(ui, 480.0, 238.0);
    stage.events.take();
    press(ui, Key::Return);
    assert!(matches!(&stage.events.take()[..], [Event::Confirm(false)]));
    headless::click_on(ui, &view.confirm_label);
    assert!(matches!(&stage.events.take()[..], [Event::Confirm(true)]));
}

#[test]
fn 提示_滑鼠移上去與點擊() {
    let stage = HostStage::new(AppLanguage::TraditionalChinese, |_| {});
    let mut logic = ToastWindow::new(stage.host.time().clone());
    logic.present(toast_content());
    let mut toast = ToastUi::new(&stage.events).unwrap();
    toast.refresh(&logic.view().unwrap()).unwrap();
    let ui = toast.window.ui();
    show(ui, 300.0, 120.0);
    stage.events.take();
    click(ui, 150.0, 60.0, PointerEventButton::Left);
    let events = stage.events.take();
    let [
        Event::Toast(ToastEvent::HoverChanged(true)),
        Event::Toast(ToastEvent::FramePressed),
        Event::Toast(ToastEvent::FrameReleased),
    ] = &events[..]
    else {
        panic!("{events:?}")
    };
}

/// 文字由 Rust 回答：漏了的話，真的視窗裡是空白的選單。每個語言的文字在 `app_window` 的測試。
#[test]
fn 輸入框右鍵選單有文字() {
    let stage = HostStage::new(AppLanguage::TraditionalChinese, |_| {});
    let logic = SettingsWindow::new(&stage.host);
    let settings = Settings::new(&stage.events, Placement::CenterOfScreen, logic).unwrap();
    let menu = ui::EditMenu::get(settings.window.ui());
    let commands = [ui::EditCommand::Cut, ui::EditCommand::Copy, ui::EditCommand::Paste];
    assert_eq!(commands.map(|command| menu.invoke_label(command).to_string()), ["剪下(T)", "複製(C)", "貼上(P)"]);
}
