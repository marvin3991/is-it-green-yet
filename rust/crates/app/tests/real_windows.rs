//! 整個 App 在看不到的桌面上跑：真的視窗、真的引擎、假的 GitHub 與假的工作列。
//!
//! winit 一個行程只能開一次訊息迴圈，所以全部寫在一個測試裡，照順序做。使用電腦的人看不到任何東西，
//! 鍵盤與滑鼠也碰不到。

#[path = "support/mod.rs"]
mod support;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use i_slint_backend_testing::{AccessibleRole, ElementQuery};
use iigy_app::app::App;
use iigy_app::app_window::WindowId;
use iigy_app::events::Event;
use iigy_app::runtime::Runtime;
use iigy_app::startup;
use iigy_app::ui;
use iigy_app::windows::RunListEvent;
use iigy_core::time::TimeProvider;
use iigy_presenter::tray::TrayAction;
use iigy_presenter::window_navigator::DialogWindow;
use iigy_test_support::TempWorkspace;
use iigy_win::display;
use iigy_win::test_desktop::{FakeTaskbar, on_private_desktop, pump_one};
use iigy_win::window_control::{self, ShowState};
use iigy_win::{SystemClock, WindowHandle};
use slint::{ComponentHandle, Global, Model};
use support::script::{Outcome, Script, bounds, center, handle};
use support::{stage, world};

const RUNS: usize = 60;
/// VK_DOWN。
const DOWN: u16 = 0x28;

fn main_handle(app: &App) -> Option<WindowHandle> {
    app.ui.main.as_ref()?.window.as_ref()?.window.handle()
}

fn settings_handle(app: &App) -> Option<WindowHandle> {
    app.ui.settings.as_ref()?.window.handle()
}

fn is_enabled(window: WindowHandle) -> bool {
    iigy_win::test_desktop::is_enabled(window)
}

fn script(taskbar: Rc<FakeTaskbar>) -> Script {
    let shown = |runtime: &Runtime| {
        handle(runtime, main_handle).is_some_and(|window| window_control::is_visible(window) && !is_cloaked(window))
    };
    let first_window = Rc::new(Cell::new(None));
    let (remember, compare) = (first_window.clone(), first_window);
    Script::default()
        .step("主視窗出現、在螢幕中間、變成用中的視窗", shown, |runtime| {
            let window = handle(runtime, main_handle).unwrap();
            let area = bounds(window);
            let work = display::primary_monitor().unwrap().work_area;
            assert_eq!((area.width(), area.height()), (1000, 640));
            assert_eq!(center(area), center(work));
            assert!(window_control::is_active(window));
        })
        .step("引擎的快照畫進清單", move |runtime| rows(runtime) == RUNS, |runtime| click_row(runtime, 2))
        .step(
            "滑鼠點一列就選取",
            |runtime| selected(runtime) == Some(2),
            // 假的「開資料夾」會在返回之前跑訊息迴圈，並且點第 1 列。
            |runtime| runtime.send(Event::TrayMenuClosed(Some(TrayAction::OpenDataFolder))),
        )
        .step(
            "巢狀的訊息迴圈裡，事件照樣處理",
            // 這個計時器也會在巢狀的迴圈裡響，所以等 `REENTERED`：在返回之前就處理好才會設。
            |runtime| REENTERED.get() && selected(runtime) == Some(0),
            |runtime| {
                window_control::set_show_state(handle(runtime, main_handle).unwrap(), ShowState::Minimized);
            },
        )
        .step(
            "縮到最小之後叫出來",
            |runtime| state(runtime) == Some(ShowState::Minimized),
            |runtime| runtime.send(Event::OpenMainWindow),
        )
        .step(
            "還原之後最大化，只佔工作區",
            |runtime| state(runtime) == Some(ShowState::Normal),
            |runtime| {
                let window = handle(runtime, main_handle).unwrap();
                assert!(window_control::is_active(window));
                assert!(iigy_win::test_desktop::has_window_commands(window));
                window_control::set_show_state(window, ShowState::Maximized);
                let monitor = display::monitor_of_window(window).unwrap();
                // 視窗本身的邊框推到螢幕外面，看得到的部分剛好是工作區。
                assert_eq!(window_control::client_bounds(window), Some(display::maximized_area(&monitor)));
            },
        )
        .step(
            "畫面知道自己最大化了",
            |runtime| is_maximized(runtime) == Some(true),
            |runtime| window_control::set_show_state(handle(runtime, main_handle).unwrap(), ShowState::Normal),
        )
        .step(
            "從系統匣開設定頁",
            |runtime| is_maximized(runtime) == Some(false),
            move |runtime| {
                remember.set(handle(runtime, main_handle));
                runtime.send(Event::TrayMenuClosed(Some(TrayAction::OpenDialog(DialogWindow::Settings))));
            },
        )
        .step(
            "設定頁在主視窗上面置中，主視窗停用",
            |runtime| {
                handle(runtime, settings_handle)
                    .is_some_and(|window| window_control::is_visible(window) && !is_cloaked(window))
            },
            |runtime| {
                let (main, dialog) = (handle(runtime, main_handle).unwrap(), handle(runtime, settings_handle).unwrap());
                assert_eq!(center(bounds(dialog)), center(bounds(main)));
                assert!(!is_enabled(main) && is_enabled(dialog));
                assert!(window_control::is_active(dialog));
                // Alt+F4 送的就是這個。
                iigy_win::test_desktop::post_close(dialog);
            },
        )
        .step(
            "設定頁關掉，主視窗恢復而且拿回焦點",
            |runtime| handle(runtime, settings_handle).is_none(),
            |runtime| {
                let main = handle(runtime, main_handle).unwrap();
                assert!(is_enabled(main) && window_control::is_active(main));
                iigy_win::test_desktop::press_key(main, DOWN);
            },
        )
        .step(
            "鍵盤焦點還在清單：方向鍵選下一列",
            |runtime| selected(runtime) == Some(1),
            |runtime| scroll_to(runtime, SCROLLED),
        )
        .step(
            "捲到下面，建立了那裡的列",
            |runtime| scrolled(runtime) == Some((SCROLLED, true)),
            |runtime| iigy_win::test_desktop::post_close(handle(runtime, main_handle).unwrap()),
        )
        .step(
            "關掉主視窗是收到系統匣：視窗整個丟掉，程式還在",
            |runtime| handle(runtime, main_handle).is_none(),
            {
                let taskbar = taskbar.clone();
                move |runtime| {
                    runtime
                        .with_app(|app| assert!(!app.ui.main.as_ref().unwrap().logic.is_visible()))
                        .expect("still running");
                    taskbar.click_icon();
                }
            },
        )
        .step(
            "點系統匣圖示又打開，內容、捲動的位置與選取都還在",
            move |runtime| shown(runtime) && rows(runtime) == RUNS,
            {
                move |runtime| {
                    assert_ne!(handle(runtime, main_handle), compare.get());
                    assert_eq!(bounds(handle(runtime, main_handle).unwrap()).width(), 1000);
                    assert_eq!((scrolled(runtime), selected(runtime)), (Some((SCROLLED, true)), Some(1)));
                    iigy_win::test_desktop::press_key(handle(runtime, main_handle).unwrap(), DOWN);
                }
            },
        )
        .step("鍵盤焦點也還在，並捲回選取的列", |runtime| selected(runtime) == Some(2), {
            move |runtime| {
                // 先捲回第 1 列，第 2 列就看得見了。
                assert_eq!(scrolled(runtime), Some((65.0, true)));
                scroll_to(runtime, 0.0);
                // 畫面的 callback 裡 panic：winit 遇到會結束訊息迴圈，而且同一個行程不能再開一個。
                runtime
                    .with_app(|app| {
                        let window = app.ui.main.as_ref().unwrap().window.as_ref().unwrap();
                        ui::RunListData::get(window.window.ui()).on_pressed(|_| panic!("測試用的錯誤"));
                    })
                    .expect("still running");
                click_row(runtime, 0);
            }
        })
        .step(
            "callback 裡 panic：跳一次錯誤對話框，程式還在",
            |runtime| {
                runtime
                    .with_app(|app| app.ui.error.as_ref().and_then(|error| error.window.handle()))
                    .flatten()
                    .is_some_and(|window| window_control::is_visible(window) && !is_cloaked(window))
            },
            |runtime| {
                let dialog = runtime.with_app(|app| app.ui.error.as_ref().unwrap().window.handle()).flatten().unwrap();
                assert!(!is_enabled(handle(runtime, main_handle).unwrap()));
                assert_eq!(bounds(dialog).width(), 480);
                iigy_win::test_desktop::press_escape(dialog);
            },
        )
        .step(
            "按 Esc 關掉，程式繼續跑",
            |runtime| runtime.with_app(|app| app.ui.error.is_none()) == Some(true),
            |runtime| {
                assert!(is_enabled(handle(runtime, main_handle).unwrap()));
                let present = |app: &mut App| {
                    let content = iigy_core::notifications::ToastContent {
                        title: "octo-org/sample-app · CI 失敗".to_owned(),
                        lines: Vec::new(),
                        more_text: None,
                        tone: iigy_core::notifications::ToastTone::Failure,
                        duration: iigy_core::time::TimeSpan::from_secs(2),
                        open_url: None,
                    };
                    app.ui.toast.as_mut().unwrap().logic.present(content);
                };
                runtime.with_app(present).unwrap();
                runtime.send(Event::Tick(WindowId::Toast));
            },
        )
        .step(
            "提示在右下角，不搶焦點",
            |runtime| {
                handle(runtime, toast_handle)
                    .is_some_and(|window| window_control::is_visible(window) && !is_cloaked(window))
            },
            |runtime| {
                let toast = handle(runtime, toast_handle).unwrap();
                let (area, work) = (bounds(toast), display::primary_monitor().unwrap().work_area);
                assert_eq!((work.right - area.right, work.bottom - area.bottom), (16, 16));
                assert!(!window_control::is_active(toast));
                assert!(window_control::is_active(handle(runtime, main_handle).unwrap()));
            },
        )
        .step("時間到提示自己關掉", |runtime| handle(runtime, toast_handle).is_none(), |_| {})
}

fn toast_handle(app: &App) -> Option<WindowHandle> {
    app.ui.toast.as_ref()?.window.as_ref()?.window.handle()
}

fn is_cloaked(window: WindowHandle) -> bool {
    iigy_win::test_desktop::is_cloaked(window)
}

fn rows(runtime: &Runtime) -> usize {
    let count = |app: &mut App| Some(stage::row_count(app.ui.main.as_ref()?.window.as_ref()?.window.ui()));
    runtime.with_app(count).flatten().unwrap_or(0)
}

/// 用滑鼠點第 `row` 列標題右邊的空白處。
fn click_row(runtime: &Runtime, row: usize) {
    /// 離視窗左緣多遠，以及第一行字的中間離這一列上緣多遠；邏輯像素。
    const X: f64 = 400.0;
    const TITLE_LINE: f64 = 17.0;
    let ui = runtime.with_app(|app| Some(app.ui.main.as_ref()?.window.as_ref()?.window.ui().clone_strong()));
    let rows = ElementQuery::from_root(&ui.flatten().unwrap())
        .match_descendants()
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all();
    let item = rows.iter().find(|item| item.accessible_item_index() == Some(row)).expect("a visible row");
    let window = handle(runtime, main_handle).unwrap();
    let scale = display::window_scale(window);
    let y = (f64::from(item.absolute_position().y) + TITLE_LINE) * scale;
    iigy_win::test_desktop::post_click(window, (X * scale) as i32, y as i32);
}

/// 捲到第 10 列。
const SCROLLED: f32 = 650.0;

fn scroll_to(runtime: &Runtime, offset: f32) {
    let scroll = |app: &mut App| {
        let window = app.ui.main.as_ref()?.window.as_ref()?;
        ui::RunListData::get(window.window.ui()).set_offset(offset);
        Some(())
    };
    runtime.with_app(scroll).flatten().expect("an open window");
}

/// 清單捲到哪裡，以及那裡的列建立了沒有。
fn scrolled(runtime: &Runtime) -> Option<(f32, bool)> {
    let scrolled = |app: &mut App| {
        let window = app.ui.main.as_ref()?.window.as_ref()?;
        let list = ui::RunListData::get(window.window.ui());
        let offset = list.get_offset();
        let built = list.get_rows().iter().any(|row| (row.top..row.top + row.height).contains(&offset));
        Some((offset, built))
    };
    runtime.with_app(scrolled).flatten()
}

/// 選取的是第幾列。
fn selected(runtime: &Runtime) -> Option<i32> {
    let row = |app: &mut App| {
        let window = app.ui.main.as_ref()?.window.as_ref()?;
        Some(ui::RunListData::get(window.window.ui()).get_selected())
    };
    runtime.with_app(row).flatten()
}

fn state(runtime: &Runtime) -> Option<ShowState> {
    handle(runtime, main_handle).map(window_control::show_state)
}

fn is_maximized(runtime: &Runtime) -> Option<bool> {
    runtime
        .with_app(|app| {
            let window = app.ui.main.as_ref()?.window.as_ref()?;
            Some(ui::Chrome::get(window.window.ui()).get_maximized())
        })
        .flatten()
}

thread_local! {
    static RUNTIME: RefCell<Weak<Runtime>> = const { RefCell::new(Weak::new()) };
    static REENTERED: Cell<bool> = const { Cell::new(false) };
}

/// 像真的 Shell 一樣，在返回之前處理訊息：這時排進來的事件要當場處理，不是等它返回。
fn open_folder_with_nested_loop() {
    let runtime = RUNTIME.with_borrow(Weak::upgrade).expect("running");
    let first = runtime.with_app(|app| app.ui.main.as_ref()?.window.as_ref()?.list.run_at(0)).flatten().expect("a row");
    runtime.send(Event::RunList(RunListEvent::RowChosen { run_id: first, takes_focus: false }));
    for _ in 0..100 {
        while pump_one() {}
        if selected(&runtime) == Some(0) {
            return REENTERED.set(true);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn 從啟動到結束() {
    on_private_desktop(|| {
        let workspace = TempWorkspace::new();
        let time = Arc::new(SystemClock);
        let github = world::github(time.clone(), RUNS);
        let mut setup = stage::fake_setup("real-windows", &workspace, github, time.clone());
        setup.processes = Arc::new(world::SignedInGh);
        setup.outside.open_folder = Box::new(|_| {
            open_folder_with_nested_loop();
            Ok(())
        });
        let taskbar = Rc::new(FakeTaskbar::new(|_| true));
        let outcome: Rc<RefCell<Outcome>> = Rc::default();
        let ended = outcome.clone();

        startup::run_with(setup, time.utc_now(), |runtime| {
            RUNTIME.set(Rc::downgrade(runtime));
            script(taskbar.clone()).start(runtime, ended);
        });
        // 步驟用完就丟掉；工作列要留到最後，不然系統匣會說圖示不見了。
        drop(taskbar);

        let log = std::fs::read_to_string(workspace.paths().error_log_path()).unwrap_or_default();
        let outcome = outcome.borrow();
        assert_eq!(outcome.problem, None, "error.log：{log}");
        assert!(outcome.finished, "還沒做完就結束了；error.log：{log}");
        assert_eq!(log.matches("未處理的例外").count(), 1, "只有測試自己丟的那一個：{log}");
        // 收尾完成：資料庫的附屬檔不見了。
        assert!(!workspace.paths().root_directory().join("cache.db-wal").exists());
    });
}
