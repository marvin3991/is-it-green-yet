//! 主視窗在 Windows 上的樣子：拖曳與縮放的範圍、最大化、最小的大小、置頂、記住位置、下拉與打字，以及送到引擎的按鈕。
//!
//! 和 `real_windows.rs` 一樣是整個 App 在看不到的桌面上跑；winit 一個行程只能開一次訊息迴圈，所以也是一個測試照順序做。
//! 沒有測到的：用真的滑鼠拖曳、貼齊螢幕邊緣的預覽、不同縮放比例的螢幕，以及輸入法（這個桌面打不開，見
//! `iigy_win::input_method` 的測試）。

#[path = "support/mod.rs"]
mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iigy_app::app_window::WindowId;
use iigy_app::events::Event;
use iigy_app::runtime::Runtime;
use iigy_app::{startup, ui};
use iigy_core::auth::{ProcessResult, ProcessRunner};
use iigy_core::cancel::Cancel;
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::{BoxFuture, Result};
use iigy_presenter::main_window::MainEffect;
use iigy_presenter::tray::TrayAction;
use iigy_presenter::window_navigator::DialogWindow;
use iigy_test_support::{FakeGitHub, TempWorkspace};
use iigy_win::custom_frame::FramePart;
use iigy_win::display::{self, Rect};
use iigy_win::test_desktop::{self, FakeTaskbar, on_private_desktop};
use iigy_win::window_control::{self, ShowState};
use iigy_win::{SystemClock, WindowHandle};
use slint::{ComponentHandle, Global};
use support::script::{Outcome, Script};
use support::{headless, stage, world};

const RUNS: usize = 60;
/// VK_APPS：選單鍵。
const MENU_KEY: u16 = 0x5D;

/// 一開始沒有登入，之後登入的 gh。
#[derive(Default)]
struct Gh {
    signed_in: AtomicBool,
}

impl ProcessRunner for Gh {
    fn run<'a>(
        &'a self,
        file: &'a str,
        arguments: &'a [&'a str],
        removed: &'a std::collections::BTreeSet<&'a str>,
        timeout: TimeSpan,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ProcessResult>> {
        if self.signed_in.load(Ordering::Relaxed) {
            world::SignedInGh.run(file, arguments, removed, timeout, cancel)
        } else {
            stage::NoGh.run(file, arguments, removed, timeout, cancel)
        }
    }
}

// ── 看現在的狀態 ────────────────────────────────────────────────────────

fn main_ui(runtime: &Runtime) -> Option<ui::MainWindow> {
    let window = |app: &mut iigy_app::app::App| {
        let window = app.ui.main.as_ref()?.window.as_ref()?;
        Some(window.window.ui().clone_strong())
    };
    runtime.with_app(window).flatten()
}

/// 已經露出來的主視窗。
fn shown(runtime: &Runtime) -> Option<WindowHandle> {
    let handle = runtime.with_app(|app| app.ui.main.as_ref()?.window.as_ref()?.window.handle()).flatten()?;
    (window_control::is_visible(handle) && !test_desktop::is_cloaked(handle)).then_some(handle)
}

fn dialog(runtime: &Runtime) -> Option<WindowHandle> {
    runtime.with_app(|app| app.ui.settings.as_ref()?.window.handle()).flatten()
}

fn window(runtime: &Runtime) -> WindowHandle {
    shown(runtime).expect("the main window")
}

/// 標題列那一區畫的內容；視窗沒開著時是 `None`。
fn header<T>(runtime: &Runtime, read: impl FnOnce(&ui::HeaderData<'_>) -> T) -> Option<T> {
    main_ui(runtime).map(|ui| read(&ui::HeaderData::get(&ui)))
}

fn rows(runtime: &Runtime) -> usize {
    main_ui(runtime).map_or(0, |ui| stage::row_count(&ui))
}

fn dropdown(runtime: &Runtime) -> Option<ui::HeaderDropdown> {
    header(runtime, |data| data.get_dropdown())
}

fn edit_menu(runtime: &Runtime) -> Option<bool> {
    main_ui(runtime).map(|ui| ui::EditMenu::get(&ui).get_open())
}

fn state(runtime: &Runtime) -> Option<ShowState> {
    shown(runtime).map(window_control::show_state)
}

fn is_drawn_maximized(runtime: &Runtime) -> bool {
    main_ui(runtime).is_some_and(|ui| ui::Chrome::get(&ui).get_maximized())
}

/// 畫面排版用的寬度，邏輯像素。
fn drawn_width(runtime: &Runtime) -> Option<f32> {
    main_ui(runtime).map(|ui| ui.window().size().to_logical(ui.window().scale_factor()).width)
}

fn bounds(runtime: &Runtime) -> Rect {
    window_control::bounds(window(runtime)).expect("an open window")
}

/// 邏輯像素換成視窗裡的實際像素。
fn pixels(window: WindowHandle, length: f64) -> i32 {
    (length * display::window_scale(window)).round() as i32
}

/// 滑鼠在這裡（邏輯像素）按下去是什麼意思。
fn part(runtime: &Runtime, x: f64, y: f64) -> FramePart {
    let window = window(runtime);
    test_desktop::part_at(window, pixels(window, x), pixels(window, y)).expect("a known part")
}

// ── 做事 ────────────────────────────────────────────────────────────────

fn click_at(runtime: &Runtime, x: f64, y: f64) {
    let window = window(runtime);
    test_desktop::post_click(window, pixels(window, x), pixels(window, y));
}

/// 點報讀名稱是 `label` 的元件。
fn click(runtime: &Runtime, label: &str) {
    let (x, y) = headless::center(&headless::find(&main_ui(runtime).unwrap(), label));
    click_at(runtime, f64::from(x), f64::from(y));
}

fn tray(runtime: &Runtime, action: TrayAction) {
    runtime.send(Event::TrayMenuClosed(Some(action)));
}

fn set_state(runtime: &Runtime, state: ShowState) {
    window_control::set_show_state(window(runtime), state);
}

/// 測試的環境，步驟之間共用。
struct World {
    taskbar: FakeTaskbar,
    github: Arc<FakeGitHub>,
    gh: Arc<Gh>,
    /// 記下來等一下比對的位置。
    remembered: Cell<Rect>,
}

fn script(world: World) -> Script {
    let world = Rc::new(world);
    let script = Script::default();
    let script = signing_in(script, &world);
    let script = dragging_and_dropdowns(script);
    let script = maximizing(script, &world);
    let script = placement(script, &world);
    let script = pinning(script, &world);
    let script = typing(script);
    messages_and_retry(script, &world)
}

fn signing_in(script: Script, world: &Rc<World>) -> Script {
    let world = world.clone();
    script
        .step(
            "還沒登入：清單的位置說明怎麼做",
            |runtime| {
                shown(runtime).is_some()
                    && header(runtime, |data| data.get_empty_title() == "尚未登入 GitHub") == Some(true)
            },
            move |runtime| {
                world.gh.signed_in.store(true, Ordering::Relaxed);
                click(runtime, "重新檢查");
            },
        )
        .step("「重新檢查」送到引擎：登入了，清單出現", |runtime| rows(runtime) == RUNS, |_| {})
}

fn dragging_and_dropdowns(script: Script) -> Script {
    script
        .step(
            "標題列可以拖，按鈕不行，邊緣可以縮放",
            |_| true,
            |runtime| {
                use FramePart::{Bottom, BottomRight, Caption, Client, Left, Right, Top, TopLeft};
                let points = [
                    ((300.0, 20.0), Caption),
                    ((300.0, 44.0), Caption),
                    ((300.0, 46.0), Client),
                    // 四顆按鈕從 849 到 993，上下置中。
                    ((848.0, 23.0), Caption),
                    ((850.0, 23.0), Client),
                    ((992.0, 23.0), Client),
                    ((0.0, 0.0), TopLeft),
                    ((500.0, 5.0), Top),
                    ((2.0, 300.0), Left),
                    ((997.0, 300.0), Right),
                    ((500.0, 637.0), Bottom),
                    ((998.0, 638.0), BottomRight),
                ];
                for ((x, y), expected) in points {
                    assert_eq!(part(runtime, x, y), expected, "({x}, {y})");
                }
                assert!(test_desktop::has_window_commands(window(runtime)), "貼齊、最大化與系統選單要有這些樣式");
                click(runtime, "Status");
            },
        )
        .step(
            "下拉開著時整個視窗都是內容：點標題列是關掉下拉",
            |runtime| dropdown(runtime) == Some(ui::HeaderDropdown::Status),
            |runtime| {
                assert_eq!(part(runtime, 300.0, 20.0), FramePart::Client);
                assert_eq!(part(runtime, 2.0, 300.0), FramePart::Client);
                click_at(runtime, 300.0, 20.0);
            },
        )
        .step(
            "關掉之後標題列又可以拖",
            |runtime| {
                dropdown(runtime) == Some(ui::HeaderDropdown::None) && part(runtime, 300.0, 20.0) == FramePart::Caption
            },
            |runtime| {
                // 這個桌面永遠不在前景，Windows 不會自己送。
                test_desktop::post_activation(window(runtime), true);
                click(runtime, "Status");
            },
        )
        .step(
            "下拉又打開",
            |runtime| dropdown(runtime) == Some(ui::HeaderDropdown::Status),
            |runtime| test_desktop::post_activation(window(runtime), false),
        )
        .step(
            "切到別的視窗：下拉收起來，外框變淡",
            |runtime| {
                let active = main_ui(runtime).map(|ui| ui::Chrome::get(&ui).get_active());
                active == Some(false) && dropdown(runtime) == Some(ui::HeaderDropdown::None)
            },
            |runtime| test_desktop::post_activation(window(runtime), true),
        )
}

fn maximizing(script: Script, world: &Rc<World>) -> Script {
    let (before, hide, check) = (world.clone(), world.clone(), world.clone());
    script
        .step(
            "標題列按兩下最大化",
            |runtime| main_ui(runtime).map(|ui| ui::Chrome::get(&ui).get_active()) == Some(true),
            move |runtime| {
                before.remembered.set(bounds(runtime));
                test_desktop::post_caption_double_click(window(runtime));
            },
        )
        .step(
            "最大化只佔工作區；沒有框線，標題列與按鈕貼齊上緣",
            |runtime| state(runtime) == Some(ShowState::Maximized) && is_drawn_maximized(runtime),
            move |runtime| {
                let window = window(runtime);
                let work = display::monitor_of_window(window).unwrap().work_area;
                assert_eq!(window_control::client_bounds(window), Some(work));
                let width = f64::from(work.width()) / display::window_scale(window);
                assert_eq!(part(runtime, 0.0, 0.0), FramePart::Caption, "邊緣不縮放");
                // ✕ 離右緣 6、離上緣 4。
                assert_eq!(part(runtime, width - 7.0, 5.0), FramePart::Client);
                assert_eq!(part(runtime, width - 5.0, 5.0), FramePart::Caption);
                assert_eq!(part(runtime, width - 7.0, 2.0), FramePart::Caption);
                hide.taskbar.hide_at_left();
                set_state(runtime, ShowState::Normal);
            },
        )
        .step(
            "還原成原本的位置，再最大化一次",
            move |runtime| state(runtime) == Some(ShowState::Normal) && !is_drawn_maximized(runtime),
            move |runtime| {
                assert_eq!(bounds(runtime), check.remembered.get());
                set_state(runtime, ShowState::Maximized);
            },
        )
        .step(
            "工作列靠左自動隱藏：那一邊留兩個像素，滑鼠才叫得出工作列",
            |runtime| state(runtime) == Some(ShowState::Maximized) && is_drawn_maximized(runtime),
            |runtime| {
                let window = window(runtime);
                let work = display::monitor_of_window(window).unwrap().work_area;
                let expected = Rect { left: work.left + 2, ..work };
                assert_eq!(window_control::client_bounds(window), Some(expected));
                test_desktop::post_close(window);
            },
        )
}

fn placement(script: Script, world: &Rc<World>) -> Script {
    let (open, check, moved, reopen, compare) =
        (world.clone(), world.clone(), world.clone(), world.clone(), world.clone());
    script
        .step(
            "最大化時收到系統匣",
            |runtime| main_ui(runtime).is_none(),
            move |runtime| {
                let saved = runtime.with_app(|app| app.host.settings().window.clone()).unwrap();
                assert!(saved.maximized);
                open.taskbar.click_icon();
            },
        )
        .step(
            "再打開還是最大化，還原之後在原本的位置",
            |runtime| state(runtime) == Some(ShowState::Maximized) && is_drawn_maximized(runtime),
            |runtime| set_state(runtime, ShowState::Normal),
        )
        .step(
            "不能縮得比 600x400 小",
            |runtime| state(runtime) == Some(ShowState::Normal),
            move |runtime| {
                assert_eq!(bounds(runtime), check.remembered.get());
                let window = window(runtime);
                let (width, height) = (pixels(window, 600.0), pixels(window, 400.0));
                assert_eq!(test_desktop::minimum_size(window), (width, height));
                let place = Rect { left: 80, top: 90, right: 80 + width, bottom: 90 + height };
                window_control::set_bounds(window, place);
            },
        )
        .step(
            "最小的時候篩選列換行",
            |runtime| drawn_width(runtime) == Some(600.0),
            move |runtime| {
                let ui = main_ui(runtime).unwrap();
                let top = |label| headless::find(&ui, label).absolute_position().y;
                assert!(top("只看需要注意") > top("Repo") + 28.0);
                let window = window(runtime);
                let (width, height) = (pixels(window, 700.0), pixels(window, 500.0));
                let place = Rect { left: 120, top: 130, right: 120 + width, bottom: 130 + height };
                window_control::set_bounds(window, place);
                moved.remembered.set(place);
                test_desktop::post_close(window);
            },
        )
        .step("移動過的位置記下來了", |runtime| main_ui(runtime).is_none(), move |_| reopen.taskbar.click_icon())
        .step(
            "再打開在同一個位置、同樣的大小",
            |runtime| shown(runtime).is_some(),
            move |runtime| assert_eq!(bounds(runtime), compare.remembered.get()),
        )
}

fn pinning(script: Script, world: &Rc<World>) -> Script {
    let world = world.clone();
    script
        .step(
            "一開始沒有置頂",
            |_| true,
            |runtime| {
                assert!(!test_desktop::is_topmost(window(runtime)));
                click(runtime, "視窗置頂");
            },
        )
        .step(
            "置頂之後在所有視窗上面",
            |runtime| shown(runtime).is_some_and(test_desktop::is_topmost),
            // 叫到前景會先短暫置頂再還原：置頂中的不能被還原掉。
            |runtime| runtime.send(Event::OpenMainWindow),
        )
        .step(
            "叫到前景之後還是置頂",
            |_| true,
            |runtime| {
                assert!(test_desktop::is_topmost(window(runtime)));
                tray(runtime, TrayAction::OpenDialog(DialogWindow::Settings));
            },
        )
        .step(
            "置頂時開的對話框不會被主視窗蓋住",
            |runtime| dialog(runtime).is_some_and(window_control::is_visible),
            |runtime| {
                let dialog = dialog(runtime).unwrap();
                assert!(test_desktop::is_topmost(dialog));
                test_desktop::post_close(dialog);
            },
        )
        .step(
            "對話框關掉",
            |runtime| runtime.with_app(|app| app.ui.settings.is_none()) == Some(true),
            |runtime| test_desktop::post_close(window(runtime)),
        )
        .step("置頂時收到系統匣", |runtime| main_ui(runtime).is_none(), move |_| world.taskbar.click_icon())
        .step(
            "再打開還是置頂",
            |runtime| shown(runtime).is_some_and(test_desktop::is_topmost),
            |runtime| click(runtime, "取消視窗置頂"),
        )
        .step(
            "取消之後不再置頂",
            |runtime| shown(runtime).is_some_and(|window| !test_desktop::is_topmost(window)),
            |_| {},
        )
}

fn typing(script: Script) -> Script {
    let search_focused = |runtime: &Runtime| main_ui(runtime).is_some_and(|ui| ui.get_search_focused());
    script
        .step("焦點移到搜尋框", |_| true, |runtime| runtime.send(Event::MainEffect(MainEffect::FocusSearch)))
        .step("搜尋框收得到鍵盤", search_focused, |runtime| {
            for key in "NIGHTLY".bytes() {
                test_desktop::press_key(window(runtime), key.into());
            }
        })
        .step(
            "打的字篩選清單",
            |runtime| header(runtime, |data| data.get_search_text() == "nightly") == Some(true) && rows(runtime) < RUNS,
            |runtime| {
                assert!(rows(runtime) > 0);
                test_desktop::press_escape(window(runtime));
            },
        )
        .step(
            "Esc 清掉搜尋，視窗還開著",
            |runtime| header(runtime, |data| data.get_search_text() == "") == Some(true) && rows(runtime) == RUNS,
            |runtime| test_desktop::press_key(window(runtime), MENU_KEY),
        )
        .step(
            "輸入框的右鍵選單開著時，標題列也是內容",
            |runtime| edit_menu(runtime) == Some(true) && part(runtime, 300.0, 20.0) == FramePart::Client,
            |runtime| click_at(runtime, 300.0, 20.0),
        )
        .step(
            "點標題列只關掉選單，之後又可以拖",
            |runtime| edit_menu(runtime) == Some(false) && part(runtime, 300.0, 20.0) == FramePart::Caption,
            |_| {},
        )
}

fn messages_and_retry(script: Script, world: &Rc<World>) -> Script {
    let (down, up, check) = (world.clone(), world.clone(), world.clone());
    let before_retry = Rc::new(Cell::new(0));
    let (remember, compare) = (before_retry.clone(), before_retry);
    script
        .step(
            "訊息條",
            |_| true,
            |runtime| {
                let show = |app: &mut iigy_app::app::App| {
                    app.ui.main.as_mut().unwrap().logic.show_message("測試的訊息");
                };
                runtime.with_app(show).unwrap();
                runtime.send(Event::Tick(WindowId::Main));
            },
        )
        .step("訊息條出現", |runtime| header(runtime, |data| data.get_message() == "測試的訊息") == Some(true), |_| {})
        .step(
            "時間到自己收起",
            |runtime| header(runtime, |data| data.get_message() == "") == Some(true),
            move |runtime| {
                down.github.set_network_down(true);
                tray(runtime, TrayAction::Refresh);
            },
        )
        .step(
            "離線：橫幅出現，清單還在",
            |runtime| header(runtime, |data| data.get_banner_text().starts_with("離線")) == Some(true),
            move |runtime| {
                assert_eq!(rows(runtime), RUNS);
                up.github.set_network_down(false);
                remember.set(up.github.requests().len());
                click(runtime, "立即重試");
            },
        )
        .step(
            "「立即重試」送到引擎：重新連上，橫幅消失",
            |runtime| header(runtime, |data| data.get_banner_text() == "") == Some(true),
            move |_| assert!(check.github.requests().len() > compare.get()),
        )
}

#[test]
fn 主視窗在windows上() {
    on_private_desktop(|| {
        let workspace = TempWorkspace::new();
        let time = Arc::new(SystemClock);
        let github = world::github(time.clone(), RUNS);
        let gh = Arc::new(Gh::default());
        let mut setup = stage::fake_setup("real-main-window", &workspace, github.clone(), time.clone());
        setup.processes = gh.clone();
        let world = World { taskbar: FakeTaskbar::new(|_| true), github, gh, remembered: Cell::default() };
        let outcome: Rc<RefCell<Outcome>> = Rc::default();
        let ended = outcome.clone();

        startup::run_with(setup, time.utc_now(), |runtime| script(world).start(runtime, ended));

        let log = std::fs::read_to_string(workspace.paths().error_log_path()).unwrap_or_default();
        let outcome = outcome.borrow();
        assert_eq!(outcome.problem, None, "error.log：{log}");
        assert!(outcome.finished, "還沒做完就結束了；error.log：{log}");
        assert_eq!(log.matches("未處理的例外").count(), 0, "{log}");
    });
}
