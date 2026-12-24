//! 移到縮放比例不同的螢幕時：每個視窗的邏輯大小不變，提示還是貼著右下角。
//!
//! 整個 App 在看不到的桌面上跑，縮放是送一則 WM_DPICHANGED 假裝的；真的移到另一個螢幕、以及滑鼠範圍的換算
//! （看的是視窗真的在哪個螢幕上）沒有測到。每一種比例畫出來的樣子用 `examples/shots.rs` 看。

#[path = "support/mod.rs"]
mod support;

use std::sync::Arc;

use iigy_app::app::App;
use iigy_app::app_window::WindowId;
use iigy_app::events::Event;
use iigy_app::runtime::Runtime;
use iigy_core::github::WriteAction;
use iigy_core::localization::{self, write_text};
use iigy_core::notifications::ToastContent;
use iigy_core::time::TimeSpan;
use iigy_presenter::dialogs::ConfirmDialogView;
use iigy_presenter::main_window::MainEffect;
use iigy_test_support::TempWorkspace;
use iigy_win::SystemClock;
use iigy_win::display;
use iigy_win::test_desktop::{FakeTaskbar, change_dpi, on_private_desktop, press_escape};
use slint::ComponentHandle;
use support::real::{self, Which, confirm, gone, main_window, open, shown, toast};
use support::script::Script;
use support::{dialogs, stage, world};

const RUNS: usize = 5;

/// Slint 用的縮放比例，以及視窗的邏輯大小。
type Drawn = fn(&App) -> Option<(f32, slint::LogicalSize)>;

fn drawn(window: &slint::Window) -> (f32, slint::LogicalSize) {
    let scale = window.scale_factor();
    (scale, window.size().to_logical(scale))
}

fn drawn_main(app: &App) -> Option<(f32, slint::LogicalSize)> {
    Some(drawn(app.ui.main.as_ref()?.window.as_ref()?.window.ui().window()))
}

fn drawn_confirm(app: &App) -> Option<(f32, slint::LogicalSize)> {
    Some(drawn(app.ui.confirm.as_ref()?.window.ui().window()))
}

fn drawn_toast(app: &App) -> Option<(f32, slint::LogicalSize)> {
    Some(drawn(app.ui.toast.as_ref()?.window.as_ref()?.window.ui().window()))
}

/// 提示離工作區右下角多遠，實際像素。
fn corner(runtime: &Runtime) -> (i32, i32) {
    let work = display::primary_monitor().expect("a monitor").work_area;
    let area = real::bounds(open(runtime, toast));
    (work.right - area.right, work.bottom - area.bottom)
}

/// 換成每一種比例再換回來，`size` 是應有的邏輯大小。
fn through_every_scale(script: Script, which: Which, drawn: Drawn, size: (f32, f32)) -> Script {
    const DPIS: [u32; 6] = [120, 144, 168, 192, 144, 96];
    const NORMAL: f32 = 96.0;
    /// 視窗的大小是整數個像素，每換一次都照目前的大小再乘一次，所以會差幾個實際像素。
    const SLACK: f32 = 3.0;
    // 比螢幕大的不試：Windows 會把視窗縮到螢幕的大小。
    let work = display::primary_monitor().expect("a monitor").work_area;
    let fits = |dpi: &u32| {
        let scale = *dpi as f32 / NORMAL;
        size.0 * scale <= work.width() as f32 && size.1 * scale <= work.height() as f32
    };
    DPIS.into_iter().filter(fits).fold(script, |script, dpi| {
        script
            .step("換縮放比例", shown(which), move |runtime| {
                let (scale, _) = runtime.with_app(|app| drawn(app)).flatten().expect("an open window");
                change_dpi(open(runtime, which), scale.into(), dpi);
            })
            .step(
                "照新的比例畫",
                move |runtime| {
                    runtime.with_app(|app| drawn(app)).flatten().is_some_and(|(scale, _)| scale == dpi as f32 / NORMAL)
                },
                move |runtime| {
                    let (scale, drawn) = runtime.with_app(|app| drawn(app)).flatten().expect("an open window");
                    let near = |actual: f32, expected: f32| (actual - expected).abs() * scale < SLACK;
                    assert!(
                        near(drawn.width, size.0) && near(drawn.height, size.1),
                        "{dpi} DPI：{drawn:?}，應該是 {size:?}"
                    );
                },
            )
    })
}

fn script() -> Script {
    let script = Script::default().step("主視窗", |runtime| real::rows(runtime) == RUNS, |_| {});
    let script = through_every_scale(script, main_window, drawn_main, (1000.0, 640.0));
    let script = script.step(
        "確認對話框",
        |_| true,
        |runtime| {
            let text = write_text::confirm(WriteAction::Cancel, &dialogs::target(), localization::current());
            runtime.send(Event::MainEffect(MainEffect::ShowConfirm(ConfirmDialogView::new(&text))));
        },
    );
    let script = through_every_scale(script, confirm, drawn_confirm, (480.0, 238.0));
    let script = script
        .step("關掉它", |_| true, |runtime| press_escape(open(runtime, confirm)))
        .step("顯示提示", gone(confirm), |runtime| {
            let content = ToastContent { duration: TimeSpan::from_secs(120), ..dialogs::toast("long") };
            runtime.with_app(|app| app.ui.toast.as_mut().expect("the toast").logic.present(content));
            runtime.send(Event::Tick(WindowId::Toast));
        })
        .step("提示在右下角", shown(toast), |_| {});
    let script = through_every_scale(script, toast, drawn_toast, (422.0, 114.0));
    // 邊距照主螢幕真的比例，那沒有變。
    let margin = (16.0 * display::primary_monitor().expect("a monitor").scale).round() as i32;
    script.step("還是貼著右下角", move |runtime| corner(runtime) == (margin, margin), |_| {})
}

#[test]
fn 換了縮放比例_邏輯大小不變() {
    on_private_desktop(|| {
        let workspace = TempWorkspace::new();
        let time = Arc::new(SystemClock);
        let github = world::github(time.clone(), RUNS);
        let mut setup = stage::fake_setup("real-scaling", workspace.paths(), github, time.clone());
        setup.processes = Arc::new(world::SignedInGh);
        let _taskbar = FakeTaskbar::new(|_| true);
        let log = real::run(setup, |_| script());
        assert_eq!(log, "", "沒有任何錯誤");
    });
}
