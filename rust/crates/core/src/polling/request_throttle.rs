//! 每分鐘上限、全域暫停與寫入之間的間隔（Polling/RequestThrottle.cs；spec §6.3、§6.4，第二階段 spec §3.2）。

use std::collections::VecDeque;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::time::{TimeProvider, TimeSpan};
use crate::tuning;

/// 請求優先序，數字越小越優先（spec §6.3）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RequestPriority {
    User = 0,
    RunningRepo = 1,
    PushedRepo = 2,
    Probe = 3,
    RunsPoll = 4,
    PullRequests = 5,
    Maintenance = 6,
}

impl RequestPriority {
    /// 依優先序；位置就是數字。
    pub const ALL: [Self; 7] = [
        Self::User,
        Self::RunningRepo,
        Self::PushedRepo,
        Self::Probe,
        Self::RunsPoll,
        Self::PullRequests,
        Self::Maintenance,
    ];
}

/// 老化最高升到第 2 級（repoRunning 的 repo），不會追上使用者操作（spec §6.3）。
const AGING_CEILING: RequestPriority = RequestPriority::RunningRepo;

struct Pause {
    started_at: i64,
    /// 一定大於 0。
    duration: TimeSpan,
    reason: String,
}

#[derive(Default)]
struct State {
    /// 視窗內每個已送出請求的單調時間戳，由舊到新。
    sent: VecDeque<i64>,
    pause: Option<Pause>,
    /// 上一個寫入請求送出時的單調時間戳；還沒送過寫入時是 `None`。
    last_mutative_at: Option<i64>,
}

/// 每分鐘上限（滑動視窗）、全域暫停（spec §6.3、§6.4）與寫入之間的間隔（第二階段 spec §3.2）。全部用單調時鐘，系統時間被調整不受影響。
/// 輪詢與使用者操作兩條工作共用同一個節流器（spec §3.1），所以所有狀態都在鎖內存取。
pub struct RequestThrottle {
    time: Arc<dyn TimeProvider>,
    state: Mutex<State>,
}

impl RequestThrottle {
    pub fn new(time: Arc<dyn TimeProvider>) -> Self {
        Self { time, state: Mutex::default() }
    }

    /// 排隊每滿 `PRIORITY_AGING_STEP` 升一級，最高升到 `RunningRepo`；`User` 不變。
    pub fn aged(priority: RequestPriority, waited: TimeSpan) -> RequestPriority {
        if priority <= AGING_CEILING || waited < tuning::PRIORITY_AGING_STEP {
            return priority;
        }

        let steps = waited.ticks() / tuning::PRIORITY_AGING_STEP.ticks();
        let max_steps = priority as i64 - AGING_CEILING as i64;
        RequestPriority::ALL[(priority as i64 - steps.min(max_steps)) as usize]
    }

    /// `None` 代表現在可以送；否則是還要等多久（全域暫停或每分鐘上限，取較久者）。
    pub fn time_until_allowed(&self) -> Option<TimeSpan> {
        let mut state = self.state.lock();
        let pause = self.current_pause_remaining(&mut state);
        let window = self.window_wait(&mut state);
        // None 比任何時間都小，所以只有一邊有值時就是那一邊。
        pause.max(window)
    }

    /// 每送出一個請求（含之後回 304 的）就記一次。
    pub fn record_sent(&self) {
        let mut state = self.state.lock();
        self.prune_expired(&mut state);
        state.sent.push_back(self.time.timestamp());
    }

    /// 距上一個寫入請求不到 `MUTATIVE_REQUEST_SPACING` 時回剩餘時間，否則回 `None`（第二階段 spec §3.2）。
    /// 只看寫入請求，不影響一般請求；寫入另外也要用 [`Self::time_until_allowed`] 與 [`Self::record_sent`] 算進每分鐘上限。
    pub fn time_until_mutative_allowed(&self) -> Option<TimeSpan> {
        let state = self.state.lock();
        let remaining = tuning::MUTATIVE_REQUEST_SPACING - self.time.elapsed_since(state.last_mutative_at?);
        (remaining > TimeSpan::ZERO).then_some(remaining)
    }

    /// 每送出一個寫入請求（POST）就記一次。
    pub fn record_mutative_sent(&self) {
        self.state.lock().last_mutative_at = Some(self.time.timestamp());
    }

    /// 全域暫停。已經在暫停中、而且剩餘時間比這次長時，保留原本的暫停（不會被較短的暫停縮短）。
    /// `duration` ≤ 0 時用 `MIN_RATE_LIMIT_WAIT`（spec §6.4 第 1 列）。
    pub fn pause_for(&self, duration: TimeSpan, reason: &str) {
        let duration = if duration <= TimeSpan::ZERO { tuning::MIN_RATE_LIMIT_WAIT } else { duration };

        let mut state = self.state.lock();
        if self.current_pause_remaining(&mut state).is_some_and(|remaining| remaining >= duration) {
            return;
        }

        state.pause = Some(Pause { started_at: self.time.timestamp(), duration, reason: reason.to_owned() });
    }

    pub fn clear_pause(&self) {
        self.state.lock().pause = None;
    }

    pub fn is_paused(&self) -> bool {
        self.pause_remaining().is_some()
    }

    pub fn pause_remaining(&self) -> Option<TimeSpan> {
        self.current_pause_remaining(&mut self.state.lock())
    }

    /// 沒有暫停時是 `None`。
    pub fn pause_reason(&self) -> Option<String> {
        let mut state = self.state.lock();
        self.current_pause_remaining(&mut state)?;
        state.pause.as_ref().map(|pause| pause.reason.clone())
    }

    /// 暫停的剩餘時間；已到期就清掉暫停並回 `None`。
    fn current_pause_remaining(&self, state: &mut State) -> Option<TimeSpan> {
        let pause = state.pause.as_ref()?;
        let elapsed = self.time.elapsed_since(pause.started_at).max(TimeSpan::ZERO);
        let remaining = pause.duration - elapsed;
        if remaining > TimeSpan::ZERO {
            return Some(remaining);
        }

        state.pause = None;
        None
    }

    /// 每分鐘上限要等多久；未達上限回 `None`。
    /// 視窗內超過上限（例如兩條工作各送了一個）時，要等到降回上限以下，也就是第（數量 − 上限 + 1）舊的那筆滿一個視窗。
    fn window_wait(&self, state: &mut State) -> Option<TimeSpan> {
        self.prune_expired(state);
        let blocking = state.sent.len().checked_sub(tuning::MAX_REQUESTS_PER_MINUTE)?;
        Some(tuning::REQUEST_WINDOW - self.time.elapsed_since(state.sent[blocking]))
    }

    /// 移除已滿 `REQUEST_WINDOW` 的紀錄（「滿 60 秒才放行」，spec §6.3）。
    fn prune_expired(&self, state: &mut State) {
        while let Some(&oldest) = state.sent.front()
            && self.time.elapsed_since(oldest) >= tuning::REQUEST_WINDOW
        {
            state.sent.pop_front();
        }
    }
}
