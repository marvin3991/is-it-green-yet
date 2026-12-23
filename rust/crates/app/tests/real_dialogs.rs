//! repo 管理頁、確認與錯誤與授權對話框、提示：整個 App 在看不到的桌面上跑，真的視窗與引擎、假的 GitHub。
//! 內容與每一個按鍵在 `tests/dialogs.rs`；這裡看的是和 Windows 有關的：位置、大小、模態、焦點、最上層。
//!
//! winit 一個行程只能開一次訊息迴圈，所以全部寫在一個測試裡，照順序做。

#[path = "support/mod.rs"]
mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use i_slint_backend_testing::ElementHandle;
use iigy_app::app::App;
use iigy_app::app_window::WindowId;
use iigy_app::events::Event;
use iigy_app::runtime::Runtime;
use iigy_app::startup;
use iigy_app::ui;
use iigy_core::github::WriteAction;
use iigy_core::localization::write_text;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::notifications::ToastContent;
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_presenter::dialogs::{ConfirmDialogView, NoticesDialogView};
use iigy_presenter::main_window::MainEffect;
use iigy_presenter::settings_view_model::SettingsEffect;
use iigy_presenter::tray::TrayAction;
use iigy_presenter::window_navigator::DialogWindow;
use iigy_test_support::TempWorkspace;
use iigy_win::display::{self, Rect};
use iigy_win::test_desktop::{
    FakeTaskbar, is_cloaked, is_enabled, is_topmost, on_private_desktop, post_click, post_close, press_enter,
    press_escape,
};
use iigy_win::{SystemClock, WindowHandle, window_control};
use slint::{ComponentHandle, Global, Model};
use support::script::{Outcome, Script, bounds, center, handle};
use support::{dialogs, stage, world};

/// 25 筆一個 repo，所以是 3 個 repo。
const RUNS: usize = 60;

// ── 視窗 ────────────────────────────────────────────────────────────────

fn main_window(app: &App) -> Option<WindowHandle> {
    app.ui.main.as_ref()?.window.as_ref()?.window.handle()
}

fn settings(app: &App) -> Option<WindowHandle> {
    app.ui.settings.as_ref()?.window.handle()
}

fn repo_manager(app: &App) -> Option<WindowHandle> {
    app.ui.repo_manager.as_ref()?.window.handle()
}

fn confirm(app: &App) -> Option<WindowHandle> {
    app.ui.confirm.as_ref()?.window.handle()
}

fn error(app: &App) -> Option<WindowHandle> {
    app.ui.error.as_ref()?.window.handle()
}

fn notices(app: &App) -> Option<WindowHandle> {
    app.ui.notices.as_ref()?.window.handle()
}

fn toast(app: &App) -> Option<WindowHandle> {
    app.ui.toast.as_ref()?.window.as_ref()?.window.handle()
}

type Which = fn(&App) -> Option<WindowHandle>;

/// 顯示而且畫好了。
fn shown(which: Which) -> impl Fn(&Runtime) -> bool {
    move |runtime| {
        handle(runtime, which).is_some_and(|window| window_control::is_visible(window) && !is_cloaked(window))
    }
}

fn gone(which: Which) -> impl Fn(&Runtime) -> bool {
    move |runtime| handle(runtime, which).is_none()
}

fn open(runtime: &Runtime, which: Which) -> WindowHandle {
    handle(runtime, which).expect("an open window")
}

/// 邏輯像素換成這個視窗的實際像素。
fn pixels(window: WindowHandle, length: f64) -> i32 {
    (length * display::window_scale(window)).round() as i32
}

/// 用滑鼠點報讀名稱是 `label` 的元件。
fn click_label(window: WindowHandle, ui: &impl ComponentHandle, label: &str) {
    let element = ElementHandle::find_by_accessible_label(ui, label).next();
    let element = element.unwrap_or_else(|| panic!("no element is called {label}"));
    let (position, size) = (element.absolute_position(), element.size());
    let (x, y) = (position.x + size.width / 2.0, position.y + size.height / 2.0);
    post_click(window, pixels(window, x.into()), pixels(window, y.into()));
}

/// 離主螢幕工作區右下角多遠。
fn distance_from_corner(area: Rect) -> (i32, i32) {
    let work = display::primary_monitor().unwrap().work_area;
    (work.right - area.right, work.bottom - area.bottom)
}

/// `Size` 與 16 的邊距都是邏輯像素。
fn assert_toast_in_corner(window: WindowHandle) {
    let margin = pixels(window, 16.0);
    assert_eq!(distance_from_corner(bounds(window)), (margin, margin));
}

/// 對話框開在 `owner` 上面置中，它停用、對話框是用中的。
fn assert_modal(dialog: WindowHandle, owner: WindowHandle) {
    let ((x, y), (over_x, over_y)) = (center(bounds(dialog)), center(bounds(owner)));
    assert!((x - over_x).abs() <= 1 && (y - over_y).abs() <= 1, "置中：({x}, {y}) 在 ({over_x}, {over_y}) 上面");
    assert!(!is_enabled(owner) && is_enabled(dialog));
    assert!(window_control::is_active(dialog));
}

fn assert_back_to(window: WindowHandle) {
    assert!(is_enabled(window) && window_control::is_active(window));
}

// ── 操作 ────────────────────────────────────────────────────────────────

fn repo_rows(runtime: &Runtime) -> Vec<ui::RepoRow> {
    let rows = |app: &mut App| {
        let ui = app.ui.repo_manager.as_ref()?.window.ui();
        Some(ui::RepoManagerData::get(ui).get_rows().iter().collect())
    };
    runtime.with_app(rows).flatten().unwrap_or_default()
}

fn is_compact(runtime: &Runtime) -> Option<bool> {
    runtime
        .with_app(|app| Some(ui::RepoManagerData::get(app.ui.repo_manager.as_ref()?.window.ui()).get_compact()))
        .flatten()
}

fn set_width(window: WindowHandle, width: f64) {
    let area = bounds(window);
    window_control::set_bounds(window, Rect { right: area.left + pixels(window, width), ..area });
}

fn present(runtime: &Runtime, content: ToastContent) {
    runtime.with_app(|app| app.ui.toast.as_mut().unwrap().logic.present(content)).expect("still running");
    // 沒有引擎的事件，用一個空的讓 App 重畫。
    runtime.send(Event::Tick(WindowId::Toast));
}

fn lasting(name: &str) -> ToastContent {
    ToastContent { duration: TimeSpan::from_secs(120), ..dialogs::toast(name) }
}

fn click_toast(runtime: &Runtime, label: &str) {
    let window = open(runtime, toast);
    runtime
        .with_app(|app| click_label(window, app.ui.toast.as_ref().unwrap().window.as_ref().unwrap().window.ui(), label))
        .expect("still running");
}

fn open_dialog(runtime: &Runtime, window: DialogWindow) {
    runtime.send(Event::TrayMenuClosed(Some(TrayAction::OpenDialog(window))));
}

/// 測試看得到的外面的世界。
#[derive(Clone, Default)]
struct Outside {
    urls: Rc<RefCell<Vec<String>>>,
    sounds: Rc<Cell<u32>>,
}

fn script(outside: &Outside) -> Script {
    let script = repo_manager_steps(Script::default());
    let script = toast_steps(script, outside);
    let script = dialog_steps(script, outside);
    without_main_window(script)
}

fn repo_manager_steps(script: Script) -> Script {
    script
        .step("主視窗出現", shown(main_window), |runtime| open_dialog(runtime, DialogWindow::RepoManager))
        .step(
            "管理頁在主視窗上面置中，主視窗停用，引擎抓回來的 repo 都在",
            |runtime| shown(repo_manager)(runtime) && repo_rows(runtime).len() == 3,
            |runtime| {
                let window = open(runtime, repo_manager);
                assert_modal(window, open(runtime, main_window));
                let area = bounds(window);
                assert_eq!((area.width(), area.height()), (pixels(window, 720.0), pixels(window, 560.0)));
                assert_eq!(is_compact(runtime), Some(false));
                set_width(window, 480.0);
            },
        )
        .step(
            "縮窄換成窄版",
            |runtime| is_compact(runtime) == Some(true),
            |runtime| {
                set_width(open(runtime, repo_manager), 720.0);
            },
        )
        .step(
            "拉寬又換回來，點第一個 repo 的「靜音」",
            |runtime| is_compact(runtime) == Some(false),
            |runtime| {
                let window = open(runtime, repo_manager);
                let label = repo_rows(runtime)[0].mute_name.clone();
                let click =
                    |app: &mut App| click_label(window, app.ui.repo_manager.as_ref().unwrap().window.ui(), &label);
                runtime.with_app(click).expect("still running");
            },
        )
        .step(
            "引擎存好之後變成略過，原因是已靜音",
            |runtime| repo_rows(runtime).first().is_some_and(|row| !row.monitored),
            |runtime| {
                let row = &repo_rows(runtime)[0];
                assert_eq!((row.reason.as_str(), row.can_force), ("已靜音", false));
                assert!(row.mute_text == "取消靜音" && !row.force_tip.is_empty());
                press_escape(open(runtime, repo_manager));
            },
        )
        .step("Esc 關掉管理頁，主視窗恢復而且拿回焦點", gone(repo_manager), |runtime| {
            assert_back_to(open(runtime, main_window));
        })
}

fn toast_steps(script: Script, outside: &Outside) -> Script {
    let first = Rc::new(Cell::new(None));
    let (remember, same) = (first.clone(), first);
    let (urls, urls_after) = (outside.urls.clone(), outside.urls.clone());
    script
        .step("準備好顯示提示", |_| true, |runtime| present(runtime, lasting("success")))
        .step("提示在右下角、最上層，不搶焦點", shown(toast), move |runtime| {
            let window = open(runtime, toast);
            assert_toast_in_corner(window);
            assert!(is_topmost(window));
            assert!(!window_control::is_active(window) && window_control::is_active(open(runtime, main_window)));
            remember.set(Some((window, bounds(window))));
            present(runtime, lasting("many"));
        })
        .step(
            "換成比較長的：同一個視窗變大，還是貼著右下角",
            move |runtime| {
                let Some((window, before)) = same.get() else { return false };
                let area = bounds(window);
                handle(runtime, toast) == Some(window)
                    && area.height() > before.height()
                    && distance_from_corner(area) == distance_from_corner(before)
            },
            |runtime| {
                assert_toast_in_corner(open(runtime, toast));
                present(runtime, lasting("short"));
            },
        )
        .step(
            "換成比較短的也一樣",
            |runtime| {
                handle(runtime, toast).is_some_and(|window| {
                    bounds(window).width() == pixels(window, 182.0)
                        && distance_from_corner(bounds(window)).0 == pixels(window, 16.0)
                })
            },
            |runtime| {
                assert_toast_in_corner(open(runtime, toast));
                present(runtime, lasting("many"));
            },
        )
        .step(
            "點其中一行",
            |runtime| handle(runtime, toast).is_some_and(|window| bounds(window).height() == pixels(window, 179.0)),
            |runtime| click_toast(runtime, "失敗（逾時）：octo-org/sample-app · Nightly #203"),
        )
        .step("開了那一筆的網址，提示關掉，焦點還在主視窗", gone(toast), move |runtime| {
            assert_eq!(urls.take(), ["https://github.com/octo-org/sample-app/actions/runs/2"]);
            assert!(window_control::is_active(open(runtime, main_window)));
            present(runtime, lasting("two"));
        })
        .step("別的程式要關掉提示：只是收起來", shown(toast), |runtime| post_close(open(runtime, toast)))
        .step("下一則照樣出得來", gone(toast), |runtime| present(runtime, lasting("failure")))
        .step("按 ✕", shown(toast), |runtime| click_toast(runtime, "關閉"))
        .step("按 ✕ 不會開連結", gone(toast), move |_| assert_eq!(urls_after.take(), [""; 0]))
}

fn dialog_steps(script: Script, outside: &Outside) -> Script {
    let (sounds, sounds_after) = (outside.sounds.clone(), outside.sounds.clone());
    script
        .step(
            "準備好跳確認對話框",
            |_| true,
            |runtime| {
                let text = write_text::confirm(WriteAction::Cancel, &dialogs::target(), localization::current());
                runtime.send(Event::MainEffect(MainEffect::ShowConfirm(ConfirmDialogView::new(&text))));
            },
        )
        .step("確認對話框在主視窗上面，高度照內容", shown(confirm), |runtime| {
            let window = open(runtime, confirm);
            assert_modal(window, open(runtime, main_window));
            let area = bounds(window);
            assert_eq!((area.width(), area.height()), (pixels(window, 480.0), pixels(window, 238.0)));
            press_enter(window);
        })
        .step("Enter 是「不要」，關掉之後焦點還給主視窗", gone(confirm), move |runtime| {
            assert_back_to(open(runtime, main_window));
            assert_eq!(sounds.get(), 0, "確認對話框沒有音效");
            let message = "很長的例外訊息\n".repeat(200);
            runtime.send(Event::MainEffect(MainEffect::ShowError(message)));
        })
        .step(
            "錯誤對話框出現時播一次音效，太長的訊息不會讓它超出螢幕",
            move |runtime| shown(error)(runtime) && sounds_after.get() == 1,
            |runtime| {
                let window = open(runtime, error);
                assert_modal(window, open(runtime, main_window));
                assert_eq!(bounds(window).height(), pixels(window, 489.0));
                let scrollable = |app: &mut App| app.ui.error.as_ref().unwrap().window.ui().get_message_scrollable();
                assert_eq!(runtime.with_app(scrollable), Some(true));
                press_enter(window);
            },
        )
        .step("Enter 關掉錯誤對話框", gone(error), |runtime| {
            assert_back_to(open(runtime, main_window));
            open_dialog(runtime, DialogWindow::Settings);
        })
        .step("從設定頁開授權", shown(settings), |runtime| {
            runtime.send(Event::SettingsEffect(SettingsEffect::ShowNotices(NoticesDialogView::new())));
        })
        .step("授權在設定頁上面，兩個視窗都停用", shown(notices), |runtime| {
            assert_modal(open(runtime, notices), open(runtime, settings));
            assert!(!is_enabled(open(runtime, main_window)));
            press_escape(open(runtime, notices));
        })
        .step("關掉授權回到設定頁，主視窗還停用著", gone(notices), |runtime| {
            assert_back_to(open(runtime, settings));
            assert!(!is_enabled(open(runtime, main_window)));
            press_escape(open(runtime, settings));
        })
        .step("再關掉設定頁", gone(settings), |runtime| {
            assert_back_to(open(runtime, main_window));
            post_close(open(runtime, main_window));
        })
}

/// 主視窗收在系統匣時：對話框沒有擁有者，擺在螢幕中間。
fn without_main_window(script: Script) -> Script {
    script
        .step("主視窗收到系統匣", gone(main_window), |runtime| open_dialog(runtime, DialogWindow::RepoManager))
        .step("管理頁自己開在螢幕中間", shown(repo_manager), |runtime| {
            let area = bounds(open(runtime, repo_manager));
            let monitors = display::monitors();
            assert!(monitors.iter().any(|monitor| center(monitor.work_area) == center(area)), "{area:?}");
            // 提示不受對話框影響，點空白處把主視窗叫出來。
            present(runtime, lasting("two"));
        })
        .step("對話框開著時提示照樣可以點", shown(toast), |runtime| {
            assert!(is_enabled(open(runtime, toast)));
            click_toast(runtime, "2 筆執行有變化（1 失敗、1 成功）");
        })
        .step(
            "主視窗出來了，提示關掉",
            |runtime| shown(main_window)(runtime) && gone(toast)(runtime),
            |runtime| {
                press_escape(open(runtime, repo_manager));
            },
        )
        .step("關掉管理頁", gone(repo_manager), |_| {})
}

#[test]
fn 管理頁_對話框與提示() {
    on_private_desktop(|| {
        let workspace = TempWorkspace::new();
        let time = Arc::new(SystemClock);
        let github = world::github(time.clone(), RUNS);
        let mut setup = stage::fake_setup("real-dialogs", &workspace, github, time.clone());
        setup.processes = Arc::new(world::SignedInGh);
        let outside = Outside::default();
        let urls = outside.urls.clone();
        setup.outside.open_url = Box::new(move |url| {
            urls.borrow_mut().push(url.to_string());
            Ok(())
        });
        let sounds = outside.sounds.clone();
        setup.outside.play_error_sound = Box::new(move || sounds.set(sounds.get() + 1));
        // 系統匣要加得進去，主視窗關掉時才會收起來。
        let _taskbar = FakeTaskbar::new(|_| true);
        let outcome: Rc<RefCell<Outcome>> = Rc::default();
        let ended = outcome.clone();

        startup::run_with(setup, time.utc_now(), |runtime| {
            assert_eq!(localization::current(), AppLanguage::TraditionalChinese);
            script(&outside).start(runtime, ended);
        });

        let log = std::fs::read_to_string(workspace.paths().error_log_path()).unwrap_or_default();
        let outcome = outcome.borrow();
        assert_eq!(outcome.problem, None, "error.log：{log}");
        assert!(outcome.finished, "還沒做完就結束了；error.log：{log}");
        assert_eq!(log, "", "沒有任何錯誤");
    });
}
