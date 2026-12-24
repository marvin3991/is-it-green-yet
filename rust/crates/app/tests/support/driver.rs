//! 真的 `App`，沒有訊息迴圈：事件由測試一批一批交給 `App::handle`，和 `Runtime` 做的一樣。
//!
//! 要離開程式的動作（開瀏覽器、開資料夾）只記下來，不執行。

use std::cell::{Ref, RefCell};
use std::rc::Rc;

use iigy_app::app::App;
use iigy_app::events::{Event, Events};
use iigy_app::outside::Outside;
use iigy_app::shell::Ui;
use iigy_presenter::app_host::AppHost;
use iigy_presenter::unhandled_error_reporter::AppErrors;

use super::headless;

pub struct Driver {
    app: Rc<RefCell<App>>,
    pub events: Events,
    /// 到目前為止要離開程式做的事。
    outside: RefCell<Vec<Outside>>,
    /// 處理過的每一個事件的除錯輸出：PAT 不可以出現在裡面。
    pub seen: RefCell<Vec<String>>,
}

impl Driver {
    pub fn new(host: AppHost, ui: Ui) -> Self {
        let events = ui.events.clone();
        let errors = AppErrors::new(host.paths().error_log_path(), host.redactor().clone());
        let app = Rc::new(RefCell::new(App::new(host, errors, ui)));
        let weak = Rc::downgrade(&app);
        events.set_key_handler(move |window, press| {
            weak.upgrade().is_some_and(|app| app.borrow_mut().key_down(window, press))
        });
        Self { app, events, outside: RefCell::default(), seen: RefCell::default() }
    }

    /// 排一個事件，像系統或視窗送來的一樣，然後處理完。
    pub fn send(&self, event: Event) {
        self.events.send(event);
        self.settle();
    }

    /// 處理到沒有事件、畫面也穩定了為止。
    pub fn settle(&self) {
        loop {
            headless::settle();
            let events = self.events.take();
            if events.is_empty() {
                return;
            }
            for event in events {
                self.seen.borrow_mut().push(format!("{event:?}"));
                let outside = self.app.borrow_mut().handle(event);
                self.outside.borrow_mut().extend(outside);
            }
        }
    }

    pub fn app(&self) -> Ref<'_, App> {
        self.app.borrow()
    }

    /// 直接看或改 App 的狀態，不重畫。
    pub fn change<T>(&self, change: impl FnOnce(&mut App) -> T) -> T {
        change(&mut self.app.borrow_mut())
    }

    /// 取走到目前為止要離開程式做的事。
    pub fn take_outside(&self) -> Vec<Outside> {
        self.outside.take()
    }
}
