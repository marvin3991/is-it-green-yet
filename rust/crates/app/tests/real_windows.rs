//! 整個 App 在看不到的桌面上跑：真的視窗、真的引擎、假的 GitHub 與假的工作列。
//!
//! winit 一個行程只能開一次訊息迴圈，所以全部寫在一個測試裡，照順序做。使用電腦的人看不到任何東西，
//! 鍵盤與滑鼠也碰不到。

#[path = "support/mod.rs"]
mod support;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iigy_app::app::App;
use iigy_app::app_window::WindowId;
use iigy_app::events::Event;
use iigy_app::runtime::Runtime;
use iigy_app::startup;
use iigy_core::CoreError;
use iigy_core::time::TimeProvider;
use iigy_presenter::tray::TrayAction;
use iigy_presenter::window_navigator::DialogWindow;
use iigy_test_support::TempWorkspace;
use iigy_win::display::{self, Rect};
use iigy_win::test_desktop::{FakeTaskbar, on_private_desktop};
use iigy_win::window_control::{self, ShowState};
use iigy_win::{SystemClock, WindowHandle};
use slint::{Model, Timer, TimerMode};
use support::{stage, world};

const RUNS: usize = 60;

/// 一步：等到條件成立，再做下一步。
struct Step {
    name: &'static str,
    until: Box<dyn FnMut(&Runtime) -> bool>,
    then: Box<dyn FnOnce(&Runtime)>,
}

/// 依序做完全部的步驟；等太久就放棄並說是哪一步。
#[derive(Default)]
struct Script(VecDeque<Step>);

impl Script {
    fn step(
        mut self,
        name: &'static str,
        until: impl FnMut(&Runtime) -> bool + 'static,
        then: impl FnOnce(&Runtime) + 'static,
    ) -> Self {
        self.0.push_back(Step { name, until: Box::new(until), then: Box::new(then) });
        self
    }

    fn start(self, runtime: &Rc<Runtime>, outcome: Rc<RefCell<Outcome>>) {
        /// 只有程式真的寫錯時才會等滿；剛建好的 exe 第一次執行可能很慢。
        const LIMIT: Duration = Duration::from_secs(120);
        let (timer, steps, runtime) = (Rc::new(Timer::default()), RefCell::new(self.0), Rc::downgrade(runtime));
        let (keep, waiting_since) = (timer.clone(), Cell::new(Instant::now()));
        timer.start(TimerMode::Repeated, Duration::from_millis(15), move || {
            let Some(runtime) = runtime.upgrade() else { return keep.stop() };
            let Some(mut step) = steps.borrow_mut().pop_front() else {
                keep.stop();
                outcome.borrow_mut().finished = true;
                return runtime.send(Event::TrayMenuClosed(Some(TrayAction::Exit)));
            };
            let name = step.name;
            // panic 不能穿過訊息迴圈：迴圈會停在半路，測試就不會結束。記下來，結束後再失敗。
            let checked = panic::catch_unwind(AssertUnwindSafe(|| {
                if (step.until)(&runtime) {
                    println!("{:>6} ms  {name}", waiting_since.replace(Instant::now()).elapsed().as_millis());
                    (step.then)(&runtime);
                    return None;
                }
                Some(step)
            }));
            match checked {
                Ok(None) => return,
                Ok(Some(step)) if waiting_since.get().elapsed() <= LIMIT => {
                    return steps.borrow_mut().push_front(step);
                }
                Ok(Some(_)) => outcome.borrow_mut().problem = Some(format!("等不到：{name}")),
                Err(_) => outcome.borrow_mut().problem = Some(format!("失敗：{name}（訊息在上面）")),
            }
            keep.stop();
            runtime.send(Event::TrayMenuClosed(Some(TrayAction::Exit)));
        });
    }
}

#[derive(Default)]
struct Outcome {
    finished: bool,
    problem: Option<String>,
}

fn main_handle(app: &App) -> Option<WindowHandle> {
    app.ui.main.as_ref()?.window.as_ref()?.window.handle()
}

fn settings_handle(app: &App) -> Option<WindowHandle> {
    app.ui.settings.as_ref()?.window.handle()
}

fn handle(runtime: &Runtime, of: impl Fn(&App) -> Option<WindowHandle>) -> Option<WindowHandle> {
    runtime.with_app(|app| of(app)).flatten()
}

fn bounds(window: WindowHandle) -> Rect {
    window_control::bounds(window).expect("an open window")
}

fn center(area: Rect) -> (i32, i32) {
    ((area.left + area.right) / 2, (area.top + area.bottom) / 2)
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
        .step("引擎的快照畫進清單", move |runtime| rows(runtime) == RUNS, |_| {})
        .step(
            "最大化只佔工作區，再還原",
            |_| true,
            |runtime| {
                let window = handle(runtime, main_handle).unwrap();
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
                iigy_win::test_desktop::post_close(main);
            },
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
        .step("點系統匣圖示又打開，內容還在", move |runtime| shown(runtime) && rows(runtime) == RUNS, {
            move |runtime| {
                assert_ne!(handle(runtime, main_handle), compare.get());
                assert_eq!(bounds(handle(runtime, main_handle).unwrap()).width(), 1000);
                runtime.send(Event::Failed(CoreError::Panic("測試用的錯誤".to_owned())));
            }
        })
        .step(
            "處理常式出錯：跳一次錯誤對話框",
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
    use slint::Global;
    let count = runtime.with_app(|app| {
        let window = app.ui.main.as_ref()?.window.as_ref()?;
        Some(iigy_app::ui::RunListData::get(window.window.ui()).get_rows().row_count())
    });
    count.flatten().unwrap_or(0)
}

fn is_maximized(runtime: &Runtime) -> Option<bool> {
    use slint::Global;
    runtime
        .with_app(|app| {
            let window = app.ui.main.as_ref()?.window.as_ref()?;
            Some(iigy_app::ui::Chrome::get(window.window.ui()).get_maximized())
        })
        .flatten()
}

#[test]
fn 從啟動到結束() {
    on_private_desktop(|| {
        let workspace = TempWorkspace::new();
        let time = Arc::new(SystemClock);
        let github = world::github(time.clone(), RUNS);
        let mut setup = stage::fake_setup("real-windows", &workspace, github, time.clone());
        setup.processes = Arc::new(world::SignedInGh);
        let taskbar = Rc::new(FakeTaskbar::new(|_| true));
        let outcome: Rc<RefCell<Outcome>> = Rc::default();
        let ended = outcome.clone();

        startup::run_with(setup, time.utc_now(), |runtime| script(taskbar).start(runtime, ended));

        let log = std::fs::read_to_string(workspace.paths().error_log_path()).unwrap_or_default();
        let outcome = outcome.borrow();
        assert_eq!(outcome.problem, None, "error.log：{log}");
        assert!(outcome.finished, "還沒做完就結束了；error.log：{log}");
        assert_eq!(log.matches("未處理的例外").count(), 1, "只有測試自己丟的那一個：{log}");
        // 收尾完成：資料庫的附屬檔不見了。
        assert!(!workspace.paths().root_directory().join("cache.db-wal").exists());
    });
}
