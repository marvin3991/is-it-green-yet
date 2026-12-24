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
use slint::{Timer, TimerMode};

/// 一步：等到條件成立，再做下一步。
struct Step {
    name: &'static str,
    until: Box<dyn FnMut(&Runtime) -> bool>,
    then: Box<dyn FnOnce(&Runtime)>,
}

/// 依序做完全部的步驟，然後結束程式；等太久就放棄並說是哪一步。
#[derive(Default)]
pub struct Script {
    steps: VecDeque<Step>,
    ends_by_itself: bool,
}

impl Script {
    pub fn step(
        mut self,
        name: &'static str,
        until: impl FnMut(&Runtime) -> bool + 'static,
        then: impl FnOnce(&Runtime) + 'static,
    ) -> Self {
        self.steps.push_back(Step { name, until: Box::new(until), then: Box::new(then) });
        self
    }

    /// 最後一步會讓程式自己結束：不替它按「結束」，結束不了就算失敗。
    pub fn ends_by_itself(self) -> Self {
        Self { ends_by_itself: true, ..self }
    }

    pub fn start(self, runtime: &Rc<Runtime>, outcome: Rc<RefCell<Outcome>>) {
        /// 只有程式真的寫錯時才會等滿。平常一步不到一秒；磁碟很忙時（例如旁邊在編譯），SQLite 等一次寫入落地實測過 8 秒，
        /// 第一份快照要寫好幾次。
        const LIMIT: Duration = Duration::from_secs(120);
        let ends_by_itself = self.ends_by_itself;
        let (timer, steps, runtime) = (Rc::new(Timer::default()), RefCell::new(self.steps), Rc::downgrade(runtime));
        let (keep, waiting_since) = (timer.clone(), Cell::new(Instant::now()));
        timer.start(TimerMode::Repeated, Duration::from_millis(15), move || {
            let Some(runtime) = runtime.upgrade() else { return keep.stop() };
            let Some(mut step) = steps.borrow_mut().pop_front() else {
                if ends_by_itself && waiting_since.get().elapsed() <= LIMIT {
                    return;
                }
                keep.stop();
                if ends_by_itself {
                    outcome.borrow_mut().problem = Some(format!("程式沒有自己結束\n{}", describe(&runtime)));
                }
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
                Ok(None) => return outcome.borrow_mut().finished = steps.borrow().is_empty(),
                Ok(Some(step)) if waiting_since.get().elapsed() <= LIMIT => {
                    return steps.borrow_mut().push_front(step);
                }
                Ok(Some(_)) => {
                    outcome.borrow_mut().problem = Some(format!("等不到：{name}\n{}", describe(&runtime)));
                }
                Err(_) => outcome.borrow_mut().problem = Some(format!("失敗：{name}（訊息在上面）")),
            }
            keep.stop();
            runtime.send(Event::TrayMenuClosed(Some(TrayAction::Exit)));
            if runtime.with_app(|_| ()).is_none() {
                // App 已經收掉了（登出），沒有人處理上面那一個；不離開的話測試永遠不會結束。
                let _ = slint::quit_event_loop();
            }
        });
    }
}

/// 等不到的時候，主視窗現在是什麼樣子：猜得出是哪裡卡住。
fn describe(runtime: &Runtime) -> String {
    let describe = |app: &mut App| {
        let main = app.ui.main.as_ref()?;
        let list = main.logic.view(app.host.settings()).run_list;
        let window = main.window.as_ref();
        let focus = window.map(|window| (window.list.focus_target(), window.window.is_active()));
        let dialogs = [app.ui.settings.is_some(), app.ui.repo_manager.is_some(), app.ui.error.is_some()];
        Some(format!(
            "看得到 {}、{} 筆、選取 {:?}、（清單的焦點, 用中）{focus:?}、（設定, 管理, 錯誤）{dialogs:?}",
            main.logic.is_visible(),
            list.rows.len(),
            list.selected_run_id,
        ))
    };
    runtime.with_app(describe).flatten().unwrap_or_else(|| "正在處理事件，或已經結束".to_owned())
}

#[derive(Default)]
pub struct Outcome {
    pub finished: bool,
    pub problem: Option<String>,
}
