//! 可手動控制的時間（ManualTimeProvider.cs 與 EngineClock.cs 合在一起）。

use std::sync::Arc;
use std::task::{Poll, Waker};

use iigy_core::BoxFuture;
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use parking_lot::Mutex;

/// 台北時間，沒有日光節約時間。
pub const TAIPEI: TimeSpan = TimeSpan::from_hours(8);

type Zone = Arc<dyn Fn(DateTimeOffset) -> TimeSpan + Send + Sync>;
type Hook = Arc<dyn Fn() + Send + Sync>;

/// 牆鐘與單調時鐘分開，才能模擬「系統時間被往回調、單調時鐘照走」。
/// 計時器只在測試推進時間、跨過到期時間時才觸發，不必等真實時間。
pub struct ManualClock {
    state: Mutex<State>,
}

struct State {
    utc_now: DateTimeOffset,
    timestamp: i64,
    zone: Zone,
    before_utc_now: Option<Hook>,
    timers: Vec<Arc<Timer>>,
}

struct Timer {
    due_at: i64,
    fired: Mutex<(bool, Option<Waker>)>,
}

impl ManualClock {
    /// 本地時區是 UTC。
    pub fn new(utc_now: DateTimeOffset) -> Arc<Self> {
        Self::with_offset(utc_now, TimeSpan::ZERO)
    }

    pub fn with_offset(utc_now: DateTimeOffset, offset: TimeSpan) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                utc_now: utc_now.to_utc(),
                // 從一個不為 0 的值開始，避免程式把 0 當成「沒有值」。
                timestamp: TimeSpan::TICKS_PER_DAY,
                zone: Arc::new(move |_| offset),
                before_utc_now: None,
                timers: Vec::new(),
            }),
        })
    }

    /// 只改牆鐘（可往回調），單調時鐘不動。
    pub fn set_utc_now(&self, utc_now: DateTimeOffset) {
        self.state.lock().utc_now = utc_now.to_utc();
    }

    /// 只推進單調時鐘，例如模擬睡眠期間照走。不觸發計時器（同 C# 版的 `Manual.AdvanceMonotonic`）。
    pub fn advance_monotonic(&self, delta: TimeSpan) {
        assert!(delta >= TimeSpan::ZERO);
        self.state.lock().timestamp += delta.ticks();
    }

    /// 牆鐘與單調時鐘一起前進，觸發所有已到期的計時器。
    pub fn advance(&self, delta: TimeSpan) {
        assert!(delta >= TimeSpan::ZERO);
        let due = {
            let mut state = self.state.lock();
            state.utc_now = state.utc_now + delta;
            state.timestamp += delta.ticks();
            let now = state.timestamp;
            let (due, waiting) = std::mem::take(&mut state.timers).into_iter().partition(|timer| timer.due_at <= now);
            state.timers = waiting;
            due
        };
        let due: Vec<Arc<Timer>> = due;
        for timer in due {
            timer.fire();
        }
    }

    pub fn set_local_offset(&self, offset: TimeSpan) {
        self.set_local_zone(move |_| offset);
    }

    /// 時差依時刻而不同的時區（例如有日光節約時間）。
    pub fn set_local_zone(&self, zone: impl Fn(DateTimeOffset) -> TimeSpan + Send + Sync + 'static) {
        self.state.lock().zone = Arc::new(zone);
    }

    /// 每次讀牆鐘之前呼叫：測試用它在引擎執行到某個方法時注入失敗
    /// （`iigy_core::hooks::called_from` 判斷在哪裡，`panic!` 相當於 C# 的丟例外）。
    pub fn before_utc_now(&self, hook: impl Fn() + Send + Sync + 'static) {
        self.state.lock().before_utc_now = Some(Arc::new(hook));
    }

    pub fn clear_before_utc_now(&self) {
        self.state.lock().before_utc_now = None;
    }

    /// 還沒到期的計時器有幾個。
    pub fn pending_timers(&self) -> usize {
        self.state.lock().timers.iter().filter(|timer| Arc::strong_count(timer) > 1).count()
    }
}

impl Timer {
    fn fire(&self) {
        let waker = {
            let mut fired = self.fired.lock();
            fired.0 = true;
            fired.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl TimeProvider for ManualClock {
    fn utc_now(&self) -> DateTimeOffset {
        // 掛鉤可能 panic，也可能回頭讀時間，不能在鎖裡呼叫。
        let hook = self.state.lock().before_utc_now.clone();
        if let Some(hook) = hook {
            hook();
        }
        self.state.lock().utc_now
    }

    fn timestamp(&self) -> i64 {
        self.state.lock().timestamp
    }

    fn local_offset(&self, at: DateTimeOffset) -> TimeSpan {
        let zone = self.state.lock().zone.clone();
        zone(at)
    }

    fn delay(&self, delay: TimeSpan) -> BoxFuture<'static, ()> {
        if delay <= TimeSpan::ZERO {
            return Box::pin(std::future::ready(()));
        }
        let timer = {
            let mut state = self.state.lock();
            // 已經被丟掉的計時器順便清掉。
            state.timers.retain(|timer| Arc::strong_count(timer) > 1);
            let timer = Arc::new(Timer {
                due_at: state.timestamp.saturating_add(delay.ticks()),
                fired: Mutex::new((false, None)),
            });
            state.timers.push(timer.clone());
            timer
        };
        Box::pin(std::future::poll_fn(move |cx| {
            let mut fired = timer.fired.lock();
            if fired.0 {
                return Poll::Ready(());
            }
            fired.1 = Some(cx.waker().clone());
            Poll::Pending
        }))
    }
}
