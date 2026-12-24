//! UI 執行緒的計時器（C# 的 `DispatcherTimer`）。
//!
//! 用 Windows 的計時器訊息，不用 UI 套件的：系統匣選單、系統訊息框與拖曳視窗都有自己的訊息迴圈，
//! 那期間只有訊息照常處理，UI 套件的計時器停著。

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use iigy_core::Result;
use iigy_core::time::TimeSpan;
use windows_sys::Win32::UI::WindowsAndMessaging::{USER_TIMER_MAXIMUM, WM_TIMER};

use crate::hidden_window::{HiddenWindow, Subscription};

/// 這個範圍的編號給 [`UiTimer`]；更小的是隱藏視窗自己的服務。
static NEXT_ID: AtomicUsize = AtomicUsize::new(0x100);

/// 響一次的計時器；要再響就再設一次。丟掉時停止。
pub struct UiTimer {
    window: HiddenWindow,
    id: usize,
    running: std::rc::Rc<Cell<bool>>,
    _subscription: Subscription,
}

impl UiTimer {
    /// 時間到時在 UI 執行緒上呼叫 `on_due`。一開始是停著的。
    pub fn new(window: &HiddenWindow, on_due: impl Fn() + 'static) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let running = std::rc::Rc::new(Cell::new(false));
        let (timer_window, is_running) = (window.timer_target(), running.clone());
        let subscription = window.subscribe(move |message| {
            if message.id != WM_TIMER || message.wparam != id {
                return None;
            }
            timer_window.kill_timer(id);
            // 停掉之前就已經排進佇列的那一則不算。
            if is_running.replace(false) {
                on_due();
            }
            Some(0)
        });
        Self { window: window.clone(), id, running, _subscription: subscription }
    }

    /// `after` 之後響一次；已經設過的改成新的時間。`None` 是停止，不大於 0 是盡快。
    /// 計時器用完（系統資源不足）時回錯誤。
    pub fn set(&self, after: Option<TimeSpan>) -> Result<()> {
        let Some(after) = after else {
            self.running.set(false);
            self.window.kill_timer(self.id);
            return Ok(());
        };
        self.window.set_timer(self.id, milliseconds(after))?;
        self.running.set(true);
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        self.running.get()
    }
}

impl Drop for UiTimer {
    fn drop(&mut self) {
        self.window.kill_timer(self.id);
    }
}

/// 進位到毫秒：太早響的話，畫面邏輯會說「還沒到」，又要再設一次。太久的先響，由畫面邏輯再設。
fn milliseconds(span: TimeSpan) -> u32 {
    let rounded_up = (span.total_milliseconds().ceil()).clamp(0.0, f64::from(USER_TIMER_MAXIMUM));
    rounded_up as u32
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::test_desktop::{Recorder, hidden_window, on_private_desktop, pump_one, pump_until};

    #[test]
    fn 進位到毫秒_超出範圍時停在上下限() {
        assert_eq!(milliseconds(TimeSpan::from_millis(-5)), 0);
        assert_eq!(milliseconds(TimeSpan::ZERO), 0);
        assert_eq!(milliseconds(TimeSpan::from_ticks(1)), 1);
        assert_eq!(milliseconds(TimeSpan::from_millis(1500)), 1500);
        assert_eq!(milliseconds(TimeSpan::from_secs(60 * 60 * 24 * 365)), USER_TIMER_MAXIMUM);
    }

    #[test]
    fn 時間到響一次_停掉或丟掉就不響() {
        on_private_desktop(|| {
            let window = hidden_window();
            let calls = Recorder::default();
            let record = |name: &'static str| {
                let calls = calls.clone();
                move || calls.push(name)
            };
            let first = UiTimer::new(&window, record("first"));
            let stopped = UiTimer::new(&window, record("stopped"));
            let dropped = UiTimer::new(&window, record("dropped"));
            for timer in [&first, &stopped, &dropped] {
                assert!(!timer.is_running());
                timer.set(Some(TimeSpan::from_millis(10))).unwrap();
                assert!(timer.is_running());
            }
            stopped.set(None).unwrap();
            drop(dropped);

            pump_until("第一次響", || calls.len() == 1);
            assert!(!first.is_running());

            first.set(Some(TimeSpan::from_millis(-1))).unwrap();
            pump_until("第二次響", || calls.len() == 2);
            while pump_one() {}
            assert_eq!(calls.take(), ["first", "first"]);
        });
    }

    /// 響的時候再設下一次，是畫面邏輯最常見的用法。
    #[test]
    fn 響的時候可以再設一次() {
        on_private_desktop(|| {
            let window = hidden_window();
            let calls = Recorder::default();
            let slot: Rc<std::cell::OnceCell<UiTimer>> = Rc::default();
            let (again, record) = (Rc::downgrade(&slot), calls.clone());
            let timer = UiTimer::new(&window, move || {
                record.push("due");
                if record.len() < 3 {
                    let slot = again.upgrade().unwrap();
                    slot.get().unwrap().set(Some(TimeSpan::ZERO)).unwrap();
                }
            });
            assert!(slot.set(timer).is_ok());
            slot.get().unwrap().set(Some(TimeSpan::ZERO)).unwrap();
            pump_until("響三次", || calls.len() == 3);
            assert!(!slot.get().unwrap().is_running());
        });
    }
}
