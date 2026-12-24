//! 事件佇列：畫面、計時器、系統匣與其他執行緒要 App 做的事，全部變成 [`Event`] 排進來，一次處理一件。
//!
//! # 為什麼不直接呼叫
//!
//! 處理一件事的途中，Windows 可能又送訊息進來：移動視窗、開選單、系統訊息框都會讓別的處理常式在裡面執行。
//! 直接呼叫的話，同一份狀態會被借用兩次（panic）。所以 Slint 的 callback 一律只做 [`Events::send`]；
//! 唯一的例外是按鍵，畫面邏輯要當場回答「這個鍵我處理了嗎」（[`Events::key_down`]）。

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fmt;
use std::rc::Rc;

use iigy_core::{CoreError, Result};
use iigy_presenter::dialogs::DialogEffect;
use iigy_presenter::main_window::MainEffect;
use iigy_presenter::repo_manager_view_model::RepoManagerEffect;
use iigy_presenter::settings_view_model::SettingsEffect;
use iigy_presenter::tray::TrayAction;
use iigy_presenter::unhandled_error_reporter::ErrorBox;
use iigy_win::{SessionEvent, TrayEvent};

use crate::app_window::{WindowId, WindowNotice};
use crate::keys::KeyPress;
use crate::windows::{HeaderEvent, NoticesEvent, RepoManagerEvent, RunListEvent, SettingsEvent, ToastEvent};

#[derive(Debug)]
pub enum Event {
    /// 有 `HostEvent` 在等（`AppHostPlatform::wake_ui`）。
    HostEvents,
    /// 顯示主視窗並叫到前景。
    OpenMainWindow,
    /// 這個視窗的計時器到了（主視窗、提示）。
    Tick(WindowId),
    /// 視窗本身的事：建好了、要關、大小變了。`serial` 是哪一個視窗：同一種視窗關掉又打開時，舊的通知不算。
    Window {
        window: WindowId,
        serial: u32,
        notice: WindowNotice,
    },

    // ── 使用者在各個視窗裡做的事；內容由那個視窗的模組定義 ──
    Header(HeaderEvent),
    RunList(RunListEvent),
    Settings(SettingsEvent),
    RepoManager(RepoManagerEvent),
    /// 確認對話框的答案。
    Confirm(bool),
    /// 錯誤對話框按了「確定」。
    ErrorClosed,
    Notices(NoticesEvent),
    Toast(ToastEvent),

    // ── 按鍵的動作：`key_down` 只回答處理了沒有，動作排到這裡才做 ──
    MainEffect(MainEffect),
    SettingsEffect(SettingsEffect),
    RepoManagerEffect(RepoManagerEffect),
    DialogEffect(WindowId, DialogEffect),

    // ── 系統 ──
    Tray(TrayEvent),
    Session(SessionEvent),
    /// 排在佇列最後面的「顯示未預期的錯誤」（`ErrorEffect::QueueDialog`）。
    QueuedError,
    /// 處理常式以外的地方攔到的錯誤：畫圖、系統訊息的回呼。
    Failed(CoreError),
    /// 畫面引擎畫不出來。
    DrawingFailed(CoreError),

    // ── 有自己訊息迴圈的動作做完了（`outside.rs`）──
    TrayMenuClosed(Option<TrayAction>),
    SystemMessageClosed(ErrorBox),
    LinkOpened(Opener, Result<()>),
    FolderOpened(Opener, Result<()>),
}

/// 是誰要開連結或資料夾，結果交還給它。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opener {
    Main,
    Settings,
    Toast,
    Tray,
}

type KeyHandler = Box<dyn Fn(WindowId, KeyPress) -> bool>;

/// 佇列的把手，可以複製，只在 UI 執行緒用。
#[derive(Clone)]
pub struct Events(Rc<Queue>);

struct Queue {
    waiting: RefCell<VecDeque<Event>>,
    /// 已經叫醒過、還沒開始處理。
    woken: Cell<bool>,
    wake: Box<dyn Fn()>,
    key_handler: RefCell<Option<KeyHandler>>,
    /// 使用者最近一次用的是鍵盤，不是滑鼠（WPF 的 `MostRecentInputDevice`）。
    keyboard_used_last: Cell<bool>,
}

impl fmt::Debug for Events {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Events").field("waiting", &self.0.waiting.borrow().len()).finish_non_exhaustive()
    }
}

impl Events {
    /// `wake`：排一次「處理佇列」到訊息迴圈，不可以當場執行。
    pub fn new(wake: impl Fn() + 'static) -> Self {
        Self(Rc::new(Queue {
            waiting: RefCell::default(),
            woken: Cell::new(false),
            wake: Box::new(wake),
            key_handler: RefCell::new(None),
            keyboard_used_last: Cell::new(false),
        }))
    }

    /// 沒有人處理的佇列：單獨畫一個視窗的測試用，事件用 [`Self::take`] 看。
    pub fn unattended() -> Self {
        Self::new(|| {})
    }

    /// 排到最後面，等目前的事處理完才輪到。
    pub fn send(&self, event: Event) {
        self.0.waiting.borrow_mut().push_back(event);
        if !self.0.woken.replace(true) {
            (self.0.wake)();
        }
    }

    pub fn extend(&self, events: impl IntoIterator<Item = Event>) {
        for event in events {
            self.send(event);
        }
    }

    pub(crate) fn next(&self) -> Option<Event> {
        self.0.woken.set(false);
        self.0.waiting.borrow_mut().pop_front()
    }

    /// 還不能處理：放回最前面，等佔著的那一層做完。
    pub(crate) fn put_back(&self, event: Event) {
        self.0.waiting.borrow_mut().push_front(event);
    }

    /// 取走目前排著的事件。
    pub fn take(&self) -> Vec<Event> {
        self.0.woken.set(false);
        self.0.waiting.take().into()
    }

    /// 按鍵先問畫面邏輯；回 `true` 是它處理掉了，不要再交給有焦點的元件。
    pub fn key_down(&self, window: WindowId, press: KeyPress) -> bool {
        self.0.key_handler.borrow().as_ref().is_some_and(|handler| handler(window, press))
    }

    /// 程式替使用者設定焦點時要不要畫焦點框，看他最近用的是什麼。
    pub fn is_keyboard_used_last(&self) -> bool {
        self.0.keyboard_used_last.get()
    }

    pub(crate) fn set_keyboard_used_last(&self, keyboard: bool) {
        self.0.keyboard_used_last.set(keyboard);
    }

    /// 處理常式裡不可以再呼叫 Slint 會送出按鍵的函式。
    pub fn set_key_handler(&self, handler: impl Fn(WindowId, KeyPress) -> bool + 'static) {
        *self.0.key_handler.borrow_mut() = Some(Box::new(handler));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 處理之前只叫醒一次_處理過才再叫() {
        let wakes = Rc::new(Cell::new(0));
        let counted = wakes.clone();
        let events = Events::new(move || counted.set(counted.get() + 1));
        events.send(Event::HostEvents);
        events.send(Event::QueuedError);
        assert_eq!(wakes.get(), 1);

        assert!(matches!(events.next(), Some(Event::HostEvents)));
        events.put_back(Event::OpenMainWindow);
        events.send(Event::ErrorClosed);
        assert_eq!(wakes.get(), 2);
        assert!(matches!(&events.take()[..], [Event::OpenMainWindow, Event::QueuedError, Event::ErrorClosed]));
        assert!(events.next().is_none());
    }
}
