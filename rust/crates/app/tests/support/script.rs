//! 照順序操作真的 App：等到畫面變成某個樣子，再做下一件事。給 `tests/real_*.rs` 用，在看不到的桌面上跑。

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::time::{Duration, Instant};

use iigy_app::app::App;
use iigy_app::events::Event;
use iigy_app::runtime::Runtime;
use iigy_presenter::tray::TrayAction;
use iigy_win::WindowHandle;
use iigy_win::display::Rect;
use iigy_win::window_control;
use slint::{Timer, TimerMode};

/// 一步：等到條件成立，再做下一步。
struct Step {
    name: &'static str,
    until: Box<dyn FnMut(&Runtime) -> bool>,
    then: Box<dyn FnOnce(&Runtime)>,
}

/// 依序做完全部的步驟；等太久就放棄並說是哪一步。
#[derive(Default)]
pub struct Script(VecDeque<Step>);

impl Script {
    pub fn step(
        mut self,
        name: &'static str,
        until: impl FnMut(&Runtime) -> bool + 'static,
        then: impl FnOnce(&Runtime) + 'static,
    ) -> Self {
        self.0.push_back(Step { name, until: Box::new(until), then: Box::new(then) });
        self
    }

    pub fn start(self, runtime: &Rc<Runtime>, outcome: Rc<RefCell<Outcome>>) {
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
pub struct Outcome {
    pub finished: bool,
    pub problem: Option<String>,
}

pub fn handle(runtime: &Runtime, of: impl Fn(&App) -> Option<WindowHandle>) -> Option<WindowHandle> {
    runtime.with_app(|app| of(app)).flatten()
}

pub fn bounds(window: WindowHandle) -> Rect {
    window_control::bounds(window).expect("an open window")
}

pub fn center(area: Rect) -> (i32, i32) {
    ((area.left + area.right) / 2, (area.top + area.bottom) / 2)
}
