//! 完整的 App 接上假的 GitHub：真的引擎、真的視窗，沒有網路、沒有帳號，資料放在用完就刪的資料夾。量啟動時間、記憶體與 CPU 用；
//! `rust/tools/measure.ps1` 一次量完並整理成表格。
//!
//! ```text
//! cargo run -p iigy-app --release --example demo -- 200 window=20 tray=60 window=20 tray=60
//! ```
//!
//! 第一個參數是幾筆 run（預設 60），後面依序是「主視窗開著幾秒」、「收在系統匣幾秒」與「scroll=連續轉滾輪幾秒」（主視窗要先開著），
//! 做完就結束。每一步都印出來，連同行程編號，量的人照著取樣；另外印出從行程建立到主視窗露出來、第一份快照畫好各花多久。
//! 沒有步驟時主視窗一直開著，直到行程被結束。
//!
//! 和正式的不同：請求由假的 GitHub 回答。WinHTTP 照樣建立好、留著（載入的 DLL 一樣），但沒有真的連線用掉的記憶體。
//!
//! 預設在看不到的桌面上跑（工作列也是假的），不會打擾使用電腦的人。加上 `--visible` 才會出現在螢幕上，用真的系統匣；
//! 名稱與資料夾都和正式的不同，可以和安裝的那一份同時開著。

#[path = "../tests/support/mod.rs"]
mod support;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iigy_app::app::App;
use iigy_app::events::Event;
use iigy_app::runtime::Runtime;
use iigy_app::startup;
use iigy_app::ui;
use iigy_app::windows::HeaderEvent;
use iigy_core::time::TimeProvider;
use iigy_presenter::tray::TrayAction;
use iigy_test_support::TempWorkspace;
use iigy_win::memory_guard::WaitingAllocator;
use iigy_win::test_desktop::{self, FakeTaskbar, on_private_desktop_for};
use iigy_win::{SystemClock, WinHttpTransport};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, Global, LogicalPosition, Timer, TimerMode};
use support::real::{main_window, rows, shown};
use support::{headless, stage, world};

// 和正式的執行檔一樣，量出來的才準。
#[global_allocator]
static ALLOCATOR: WaitingAllocator = WaitingAllocator;

const DEFAULT_RUNS: usize = 60;

#[derive(Clone, Copy, Debug)]
enum Step {
    Window(Duration),
    Tray(Duration),
    Scroll(Duration),
}

struct Plan {
    runs: usize,
    steps: VecDeque<Step>,
    visible: bool,
}

impl Plan {
    fn parse(arguments: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut plan = Self { runs: DEFAULT_RUNS, steps: VecDeque::new(), visible: false };
        for argument in arguments {
            let seconds = |text: &str| text.parse().map(Duration::from_secs).map_err(|_| format!("看不懂 {argument}"));
            match argument.split_once('=') {
                Some(("window", text)) => plan.steps.push_back(Step::Window(seconds(text)?)),
                Some(("tray", text)) => plan.steps.push_back(Step::Tray(seconds(text)?)),
                Some(("scroll", text)) => plan.steps.push_back(Step::Scroll(seconds(text)?)),
                None if argument == "--visible" => plan.visible = true,
                None => plan.runs = argument.parse().map_err(|_| format!("看不懂 {argument}"))?,
                Some(_) => return Err(format!("看不懂 {argument}")),
            }
        }
        Ok(plan)
    }
}

fn main() {
    let plan = match Plan::parse(std::env::args().skip(1)) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("{error}；用法在 examples/demo.rs 的開頭");
            std::process::exit(2);
        }
    };
    if plan.visible {
        run(plan);
    } else {
        on_private_desktop_for(Duration::MAX, move || {
            let _taskbar = FakeTaskbar::new(|_| true);
            run(plan);
        });
    }
}

fn run(plan: Plan) {
    let workspace = TempWorkspace::new();
    let time = Arc::new(SystemClock);
    let github = world::github(time.clone(), plan.runs);
    let mut setup = stage::fake_setup("demo", workspace.paths(), github, time.clone());
    setup.processes = Arc::new(world::SignedInGh);
    setup.title = "IsItGreenYet (demo)".to_owned();
    let _session = WinHttpTransport::new().expect("WinHTTP");
    println!("行程 {}，{} 筆 run", std::process::id(), plan.runs);
    startup::run_with(setup, time.utc_now(), |runtime| {
        report_startup(runtime, plan.runs);
        if !plan.steps.is_empty() {
            next_step(runtime, Rc::new(RefCell::new(plan.steps)), Instant::now());
        }
    });
}

/// 主視窗露出來、清單畫出第一份快照時，印出離行程建立多久。
fn report_startup(runtime: &Rc<Runtime>, runs: usize) {
    /// 看有沒有好了；量到的時間最多晚這麼久。
    const EVERY: Duration = Duration::from_millis(5);
    type Milestone = (&'static str, Box<dyn Fn(&Runtime) -> bool>);
    let waiting: [Milestone; 2] = [
        ("主視窗露出來", Box::new(shown(main_window))),
        ("第一份快照畫好", Box::new(move |runtime| rows(runtime) == runs)),
    ];
    let (weak, timer, waiting) = (Rc::downgrade(runtime), Rc::new(Timer::default()), RefCell::new(waiting.into_iter()));
    let (keep, next) = (timer.clone(), RefCell::new(waiting.borrow_mut().next()));
    timer.start(TimerMode::Repeated, EVERY, move || {
        let Some(runtime) = weak.upgrade() else { return keep.stop() };
        let mut next = next.borrow_mut();
        while let Some((name, done)) = next.as_ref() {
            if !done(&runtime) {
                return;
            }
            println!("啟動 {:.0} 毫秒  {name}", test_desktop::process_age().as_secs_f64() * 1000.0);
            *next = waiting.borrow_mut().next();
        }
        keep.stop();
    });
}

/// 做下一步，時間到再做再下一步；沒有了就結束程式。
fn next_step(runtime: &Rc<Runtime>, steps: Rc<RefCell<VecDeque<Step>>>, started: Instant) {
    let step = steps.borrow_mut().pop_front();
    println!(
        "{:>7.1} 秒  {}",
        started.elapsed().as_secs_f64(),
        step.map_or("結束".to_owned(), |step| format!("{step:?}"))
    );
    let duration = match step {
        Some(Step::Window(duration)) => {
            runtime.send(Event::OpenMainWindow);
            duration
        }
        Some(Step::Tray(duration)) => {
            // 按 ✕：收到系統匣。
            runtime.send(Event::Header(HeaderEvent::CloseClicked));
            duration
        }
        Some(Step::Scroll(duration)) => {
            scroll(runtime, duration);
            duration
        }
        None => return runtime.send(Event::TrayMenuClosed(Some(TrayAction::Exit))),
    };
    let weak = Rc::downgrade(runtime);
    Timer::single_shot(duration, move || {
        if let Some(runtime) = weak.upgrade() {
            next_step(&runtime, steps, started);
        }
    });
}

/// 每 50 毫秒轉一格滾輪，到底就往回，像使用者一直捲。
fn scroll(runtime: &Rc<Runtime>, duration: Duration) {
    const EVERY: Duration = Duration::from_millis(50);
    let (weak, timer, started) = (Rc::downgrade(runtime), Rc::new(Timer::default()), Instant::now());
    let (keep, up) = (timer.clone(), Cell::new(false));
    timer.start(TimerMode::Repeated, EVERY, move || {
        let window = |app: &mut App| Some(app.ui.main.as_ref()?.window.as_ref()?.window.ui().clone_strong());
        let ui = weak.upgrade().and_then(|runtime| runtime.with_app(window)).flatten();
        let Some(ui) = ui.filter(|_| started.elapsed() < duration) else { return keep.stop() };
        let list = ui::RunListData::get(&ui);
        let bottom = list.get_content_height() - list.get_view_height();
        up.set(if up.get() { list.get_offset() > 0.0 } else { list.get_offset() >= bottom });
        let position = LogicalPosition::new(list.get_view_x() + 300.0, list.get_view_y() + 100.0);
        let delta_y = if up.get() { headless::NOTCH } else { -headless::NOTCH };
        ui.window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y });
    });
}
