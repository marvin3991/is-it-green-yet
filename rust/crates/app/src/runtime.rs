//! 處理佇列的地方：一次借用 App 一件事，借用期間不執行任何會處理訊息的東西。
//!
//! 重入的規則（`rust/ARCHITECTURE.md` 的「App」）：
//!
//! - Slint 的 callback、系統匣、計時器只排事件（[`Events::send`]），不碰 App。
//! - 只有 `Runtime::run_queue` 與按鍵（`Runtime::key_down`）借用 App；借不到就留在佇列，外面那一層會接著處理。
//! - 有自己訊息迴圈的動作（[`Outside`]）等 App 放開才做，期間再進來的 `pump` 就借得到。

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use iigy_core::error::attempt;
use iigy_win::{HiddenWindow, popup_menu};

use crate::app::App;
use crate::app_window::WindowId;
use crate::events::{Event, Events};
use crate::keys::KeyPress;
use crate::setup::Setup;

thread_local! {
    /// 這個執行緒上處理佇列的人。叫醒的工作要能從別的執行緒送過來（`Send`），不能直接帶著 `Rc`。
    static CURRENT: RefCell<Option<Weak<dyn Pump>>> = const { RefCell::new(None) };
}

/// 處理佇列的人：平常是 [`Runtime`]，啟動失敗時是只有一個錯誤對話框的那一個（`startup.rs`）。
pub(crate) trait Pump {
    fn pump(&self);
    fn events(&self) -> &Events;
    /// 登出與關機：返回之後行程隨時會被結束，要當場收尾。
    fn end_session(&self);
}

pub(crate) fn set_current<T: Pump + 'static>(pump: &Rc<T>) {
    let weak: Weak<T> = Rc::downgrade(pump);
    CURRENT.set(Some(weak));
}

fn current() -> Option<Rc<dyn Pump>> {
    CURRENT.with_borrow(|current| current.as_ref().and_then(Weak::upgrade))
}

pub struct Runtime {
    events: Events,
    setup: Rc<Setup>,
    window: HiddenWindow,
    app: RefCell<Option<App>>,
}

impl Runtime {
    /// 接上事件與按鍵，開始處理。丟掉回傳值之後，剩下的事件不再處理。
    pub fn start(app: App) -> Rc<Self> {
        let runtime = Rc::new(Self {
            events: app.ui.events.clone(),
            setup: app.ui.setup.clone(),
            window: app.ui.hidden_window().clone(),
            app: RefCell::new(Some(app)),
        });
        set_current(&runtime);
        let weak = Rc::downgrade(&runtime);
        runtime.events.set_key_handler(move |window, press| {
            weak.upgrade().is_some_and(|runtime| runtime.key_down(window, press))
        });
        // 啟動途中排進來的。
        runtime.run_queue();
        runtime
    }

    /// 處理到佇列空了為止。
    fn run_queue(&self) {
        while let Some(event) = self.events.next() {
            let outside = {
                let Ok(mut app) = self.app.try_borrow_mut() else {
                    // 正在處理別的事，而它讓訊息進來了：等它做完。
                    return self.events.put_back(event);
                };
                let Some(app) = app.as_mut() else { return };
                app.handle(event)
            };
            for action in outside {
                self.enter_native_loop(1);
                let done = action.run(&self.setup, &self.window);
                self.enter_native_loop(-1);
                self.events.send(done);
            }
        }
        // 系統自己的訊息迴圈（選單、拖曳視窗）裡沒有人替 Slint 做這件事，`.slint` 檔的 `changed` 就不會執行。
        let _ = attempt(|| {
            slint::platform::update_timers_and_animations();
            Ok(())
        });
    }

    /// 排一個事件，像使用者做的一樣。
    pub fn send(&self, event: Event) {
        self.events.send(event);
    }

    /// 看或改 App 的狀態；正在處理事件，或已經結束時是 `None`。測試與 demo 用。
    pub fn with_app<T>(&self, work: impl FnOnce(&mut App) -> T) -> Option<T> {
        self.app.try_borrow_mut().ok()?.as_mut().map(work)
    }

    fn enter_native_loop(&self, change: i32) {
        if let Ok(mut app) = self.app.try_borrow_mut()
            && let Some(app) = app.as_mut()
        {
            app.native_loops_changed(change);
        }
    }

    fn key_down(&self, window: WindowId, press: KeyPress) -> bool {
        // 按鍵是訊息迴圈直接送來的，這時 App 沒有被借用；真的借不到就當成沒有處理。
        self.app.try_borrow_mut().is_ok_and(|mut app| app.as_mut().is_some_and(|app| app.key_down(window, press)))
    }

    /// 取出 App 來收尾；之後的事件不再處理。已經取走時是 `None`。
    pub fn finish(&self) -> Option<App> {
        self.app.try_borrow_mut().ok()?.take()
    }
}

impl Pump for Runtime {
    fn pump(&self) {
        self.run_queue();
    }

    fn events(&self) -> &Events {
        &self.events
    }

    fn end_session(&self) {
        // 正在處理別的事時拿不走，離開訊息迴圈之後才收尾；來不及的話，資料庫下次開啟時自己接得上，頂多系統匣圖示晚一點才消失。
        if let Some(app) = self.finish() {
            app.end_session();
        }
        // 登出時 Windows 接著就結束這個行程。安裝程式請程式關掉時（Restart Manager）送的訊息一樣，但要自己離開，
        // 不然會留下一個沒有視窗、沒有圖示的行程，一直佔著 exe。選單有自己的訊息迴圈，開著的話要先關掉。
        popup_menu::dismiss();
        let _ = slint::quit_event_loop();
    }
}

/// 從別的執行緒叫醒時，在 UI 執行緒上執行的工作。
pub(crate) fn pump_current() {
    if let Some(current) = current() {
        current.pump();
    }
}

/// 引擎有事件：排進佇列再處理，和其他事件用同一個順序。
pub(crate) fn pump_host_events() {
    if let Some(current) = current() {
        current.events().send(Event::HostEvents);
        current.pump();
    }
}

pub(crate) fn end_session() {
    if let Some(current) = current() {
        current.end_session();
    }
}
