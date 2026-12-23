//! 每個視窗接上真的畫面邏輯：畫面的狀態怎麼來、使用者做的事怎麼變成事件。沒有引擎在跑，也沒有真的視窗。

#[path = "support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use iigy_app::app_window::{Placement, WindowId, WindowNotice};
use iigy_app::events::Event;
use iigy_app::ui;
use iigy_app::windows::{
    Confirm, ErrorWindow, HeaderEvent, Notices, RepoManager, RunListEvent, RunListState, Settings, ToastEvent, ToastUi,
};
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
use slint::{ComponentHandle, Global, Model};
use support::headless::{center, click, dead_areas, press, press_with, settle, show};
use support::stage::{HostStage, MainStage};
use support::{data, headless};

fn rows(main: &MainStage) -> Vec<ElementHandle> {
    let mut rows = ElementQuery::from_root(main.ui())
        .match_descendants()
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all();
    rows.sort_by_key(ElementHandle::accessible_item_index);
    // 同一個元件會被找到好幾次（它裡面每一層各一次）。
    rows.dedup_by_key(|row| row.accessible_item_index());
    rows
}

// ── 主視窗的清單 ────────────────────────────────────────────────────────

#[test]
fn 清單只建立看得見的列_報讀得到位置() {
    let main = MainStage::showing("many", 1000.0, 640.0);
    let count = ui::RunListData::get(main.ui()).get_rows().row_count();
    let rows = rows(&main);
    // 一列 65，看得到的高度 581，上下可能各露出一部分。
    assert!((8..=12).contains(&rows.len()), "{} 列", rows.len());
    assert!(count > 30, "{count}");
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row.accessible_item_index(), Some(index));
        assert_eq!(row.accessible_item_count(), Some(count));
        assert!(row.accessible_label().is_some_and(|name| !name.is_empty()));
    }
}

#[test]
fn 點一列就選取_事件帶第幾列() {
    let mut main = MainStage::showing("docs", 1000.0, 640.0);
    main.stage.events.take();
    let (x, y) = center(&rows(&main)[2]);
    click(main.ui(), x, y, PointerEventButton::Left);
    let events = main.stage.events.take();
    let [Event::RunList(RunListEvent::Clicked { row: 2 })] = &events[..] else { panic!("{events:?}") };

    // App 收到之後做的事。
    let run_id = main.window.list.run_at(2).unwrap();
    main.logic.select_run(run_id);
    main.refresh();
    let selected = |main: &MainStage| -> Vec<bool> {
        rows(main).iter().map(|row| row.accessible_item_selected() == Some(true)).collect()
    };
    assert_eq!(selected(&main).iter().position(|selected| *selected), Some(2));

    // 報讀軟體按下預設動作，和滑鼠一樣。
    rows(&main)[0].invoke_accessible_default_action();
    let events = main.stage.events.take();
    assert!(matches!(&events[..], [Event::RunList(RunListEvent::Clicked { row: 0 })]), "{events:?}");
}

/// 記下模型通知的事：沒變的列不可以被通知，那一列上的焦點、提示與動畫才會留著。
#[derive(Default)]
struct Watcher {
    notes: Rc<RefCell<Vec<String>>>,
}

struct Notes(Rc<RefCell<Vec<String>>>);

impl slint::private_unstable_api::re_exports::ModelChangeListener for Notes {
    fn row_changed(self: std::pin::Pin<&Self>, row: usize) {
        self.0.borrow_mut().push(format!("changed {row}"));
    }
    fn row_added(self: std::pin::Pin<&Self>, index: usize, count: usize) {
        self.0.borrow_mut().push(format!("added {index}+{count}"));
    }
    fn row_removed(self: std::pin::Pin<&Self>, index: usize, count: usize) {
        self.0.borrow_mut().push(format!("removed {index}+{count}"));
    }
    fn reset(self: std::pin::Pin<&Self>) {
        self.0.borrow_mut().push("reset".to_owned());
    }
}

#[test]
fn 同一份快照再來一次_一列都不動() {
    let mut main = MainStage::showing("docs", 1000.0, 640.0);
    let watcher = Watcher::default();
    let listener = Box::pin(slint::private_unstable_api::re_exports::ModelChangeListenerContainer::new(Notes(
        watcher.notes.clone(),
    )));
    let model = ui::RunListData::get(main.ui()).get_rows();
    model.model_tracker().attach_peer(listener.as_ref().model_peer());

    main.logic.on_snapshot(&main.stage.host, Arc::new(data::snapshot("docs")));
    main.refresh();
    assert_eq!(*watcher.notes.borrow(), [""; 0]);

    // 只有第一筆的標題變了：只通知那一列。
    let mut changed = data::snapshot("docs");
    let rows = Arc::make_mut(&mut changed.rows);
    let mut run = (*rows[0].run).clone();
    run.display_title = "新的標題".to_owned();
    rows[0].run = Arc::new(run);
    main.logic.on_snapshot(&main.stage.host, Arc::new(changed));
    main.refresh();
    assert_eq!(*watcher.notes.borrow(), ["changed 0"]);
}

/// 收到系統匣時視窗整個丟掉；再打開時捲到原本的地方。
#[test]
fn 捲動的位置在重建之後還在() {
    let main = MainStage::showing("many", 1000.0, 640.0);
    main.window.list.restore(main.ui(), &RunListState { content_y: -650.0 });
    settle();
    let first = rows(&main)[0].accessible_item_index();
    assert!(first.is_some_and(|index| (9..=10).contains(&index)), "{first:?}");
    let state = main.window.list.state(main.ui());
    drop(main);

    let main = MainStage::showing("many", 1000.0, 640.0);
    main.window.list.restore(main.ui(), &state);
    settle();
    assert_eq!(rows(&main)[0].accessible_item_index(), first);
}

#[test]
fn 清單的尺寸告訴畫面邏輯() {
    let main = MainStage::showing("docs", 1000.0, 640.0);
    let metrics = main.stage.events.take().into_iter().rev().find_map(|event| match event {
        Event::RunList(RunListEvent::MetricsChanged(metrics)) => Some(metrics),
        _ => None,
    });
    let metrics = metrics.expect("第一次排版之後");
    // 視窗寬度 − 67 是一列的內容（C# 版量出來的）。
    assert!(metrics.scroll_bar_visible);
    assert_eq!(metrics.viewport_width - metrics.row_insets, 1000.0 - 67.0, "{metrics:?}");
}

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

    let mut stage = HostStage::new(AppLanguage::TraditionalChinese, |_| {});
    let place = || Placement::CenterOfScreen;
    let mut settings = Settings::new(&stage.events, place(), SettingsWindow::new(&stage.host)).unwrap();
    settings.refresh();
    show(settings.window.ui(), 720.0, 560.0);
    assert_eq!(dead_areas(settings.window.ui()), [""; 0], "設定");

    let logic = RepoManagerWindow::new(&mut stage.host);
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
    toast.refresh(&logic.view().unwrap());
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
    toast.refresh(&logic.view().unwrap());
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

/// 文字由 Rust 回答：漏了的話，真的視窗裡是空白的選單。
#[test]
fn 輸入框右鍵選單的文字跟著語言() {
    for (language, cut) in [(AppLanguage::TraditionalChinese, "剪下(T)"), (AppLanguage::English, "Cut")] {
        let stage = HostStage::new(language, |_| {});
        let mut settings =
            Settings::new(&stage.events, Placement::CenterOfScreen, SettingsWindow::new(&stage.host)).unwrap();
        settings.refresh();
        let ui = settings.window.ui();
        show(ui, 720.0, 560.0);
        assert_eq!(ui::EditMenu::get(ui).invoke_label(ui::EditCommand::Cut), cut);
        for command in [ui::EditCommand::Copy, ui::EditCommand::Paste] {
            assert_ne!(ui::EditMenu::get(ui).invoke_label(command), "", "{command:?}");
        }
    }
}
