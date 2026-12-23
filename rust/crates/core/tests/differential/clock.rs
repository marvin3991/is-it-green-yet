//! 測試共用的 [`ManualClock`] 加上計時器。時間由情境推進，到期的計時器一次只觸發一個（[`ScenarioClock::fire_next`]），
//! 等它引起的事都做完才觸發下一個：好幾個同時到期時，先後才固定，也才能和 C# 版比（rust/tools/engine-diff/ScenarioClock.cs）。
//! 還沒到期的計時器看得到（[`ScenarioClock::due`]）：引擎的迴圈閒下來時，它等的那一個就是「下一次什麼時候醒來」。

use std::collections::BTreeMap;
use std::future::poll_fn;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Poll, Waker};

use iigy_core::BoxFuture;
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_test_support::{ManualClock, TAIPEI};
use parking_lot::Mutex;

pub struct ScenarioClock {
    time: Arc<ManualClock>,
    start_timestamp: i64,
    pub start_utc: DateTimeOffset,
    /// 還沒觸發的計時器，鍵是建立的先後。
    timers: Arc<Mutex<BTreeMap<u64, Timer>>>,
    next_timer: AtomicU64,
    reads: AtomicU64,
}

struct Timer {
    due_at: i64,
    waker: Option<Waker>,
}

impl ScenarioClock {
    pub fn new(utc_now: DateTimeOffset) -> Arc<Self> {
        let time = ManualClock::with_offset(utc_now, TAIPEI);
        Arc::new(Self {
            start_timestamp: time.timestamp(),
            time,
            start_utc: utc_now,
            timers: Arc::default(),
            next_timer: AtomicU64::new(0),
            reads: AtomicU64::new(0),
        })
    }

    /// 被讀了幾次；兩次之間沒有變，代表沒有人在做事。
    pub fn reads(&self) -> u64 {
        self.reads.load(Ordering::Relaxed)
    }

    fn note_read(&self) {
        self.reads.fetch_add(1, Ordering::Relaxed);
    }

    /// 從情境開始經過的單調時間。
    pub fn elapsed(&self) -> TimeSpan {
        TimeSpan::from_ticks(self.time.timestamp() - self.start_timestamp)
    }

    /// 整數毫秒，情境裡的時間都用它。
    pub fn elapsed_millis(&self) -> i64 {
        self.elapsed().ticks() / TimeSpan::from_millis(1).ticks()
    }

    /// 伺服器的時間：不受這台電腦的牆鐘被調整影響。
    pub fn server_now(&self) -> DateTimeOffset {
        self.start_utc + self.elapsed()
    }

    /// 還沒觸發的計時器各在什麼時候到期（從情境開始起算），由早到晚。
    pub fn due(&self) -> Vec<TimeSpan> {
        let mut due: Vec<i64> = self.timers.lock().values().map(|timer| timer.due_at).collect();
        due.sort();
        due.into_iter().map(|at| TimeSpan::from_ticks(at - self.start_timestamp)).collect()
    }

    /// 牆鐘與單調時鐘一起前進；到期的計時器由 [`Self::fire_next`] 觸發。
    pub fn advance(&self, delta: TimeSpan) {
        self.time.advance(delta);
    }

    /// 只改牆鐘，單調時鐘照舊。
    pub fn shift_wall(&self, delta: TimeSpan) {
        self.time.set_utc_now(self.time.utc_now() + delta);
    }

    /// 只推進單調時鐘，牆鐘照舊。
    pub fn advance_monotonic(&self, delta: TimeSpan) {
        self.time.advance_monotonic(delta);
    }

    pub fn set_zone(&self, offset: TimeSpan) {
        self.time.set_local_offset(offset);
    }

    /// 觸發最早到期的那一個；沒有到期的回 `false`。同時到期時先建立的先。
    pub fn fire_next(&self) -> bool {
        let now = self.time.timestamp();
        let mut timers = self.timers.lock();
        let due = timers.iter().filter(|(_, timer)| timer.due_at <= now).min_by_key(|(_, timer)| timer.due_at);
        let Some(number) = due.map(|(number, _)| *number) else { return false };
        let waker = timers.remove(&number).and_then(|timer| timer.waker);
        drop(timers);
        self.note_read();
        if let Some(waker) = waker {
            waker.wake();
        }
        true
    }
}

/// 還沒觸發就被丟掉的計時器從清單移除。
struct Pending {
    number: u64,
    timers: Arc<Mutex<BTreeMap<u64, Timer>>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.timers.lock().remove(&self.number);
    }
}

impl TimeProvider for ScenarioClock {
    fn utc_now(&self) -> DateTimeOffset {
        self.note_read();
        self.time.utc_now()
    }

    fn timestamp(&self) -> i64 {
        self.note_read();
        self.time.timestamp()
    }

    fn local_offset(&self, at: DateTimeOffset) -> TimeSpan {
        self.time.local_offset(at)
    }

    fn delay(&self, delay: TimeSpan) -> BoxFuture<'static, ()> {
        self.note_read();
        // .NET 的 Task.Delay 捨去不到 1 毫秒的部分；照樣捨去，兩邊醒來的時刻才相同。
        let millisecond = TimeSpan::from_millis(1).ticks();
        let delay = TimeSpan::from_ticks(delay.ticks() / millisecond * millisecond);
        if delay <= TimeSpan::ZERO {
            return Box::pin(std::future::ready(()));
        }

        let number = self.next_timer.fetch_add(1, Ordering::Relaxed);
        let due_at = self.time.timestamp().saturating_add(delay.ticks());
        self.timers.lock().insert(number, Timer { due_at, waker: None });
        let pending = Pending { number, timers: self.timers.clone() };
        Box::pin(poll_fn(move |cx| match pending.timers.lock().get_mut(&pending.number) {
            Some(timer) => {
                timer.waker = Some(cx.waker().clone());
                Poll::Pending
            }
            None => Poll::Ready(()),
        }))
    }
}
