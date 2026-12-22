//! Polling/RequestThrottle.cs (spec §6.3, §6.4). All on the monotonic clock.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::time::{TimeProvider, TimeSpan};
use crate::tuning;

/// Smaller goes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RequestPriority {
    User,
    RunningRepo,
    PushedRepo,
    Probe,
    RunsPoll,
    PullRequests,
    Maintenance,
}

impl RequestPriority {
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

/// Aging never catches up with user requests.
const AGING_CEILING: RequestPriority = RequestPriority::RunningRepo;

struct Pause {
    started_at: i64,
    duration: TimeSpan,
    reason: String,
}

#[derive(Default)]
struct State {
    /// Timestamps of sent requests, oldest first.
    sent: VecDeque<i64>,
    pause: Option<Pause>,
    last_mutative_at: Option<i64>,
}

/// Requests per minute, the global pause and the spacing between writes.
pub struct RequestThrottle {
    time: Arc<dyn TimeProvider>,
    state: Mutex<State>,
}

impl RequestThrottle {
    pub fn new(time: Arc<dyn TimeProvider>) -> Self {
        Self { time, state: Mutex::default() }
    }

    /// One level up for every PRIORITY_AGING_STEP, at most to RunningRepo; User stays.
    pub fn aged(priority: RequestPriority, waited: TimeSpan) -> RequestPriority {
        if priority <= AGING_CEILING || waited < tuning::PRIORITY_AGING_STEP {
            return priority;
        }

        let steps = waited.ticks() / tuning::PRIORITY_AGING_STEP.ticks();
        let max_steps = priority as i64 - AGING_CEILING as i64;
        RequestPriority::ALL[(priority as i64 - steps.min(max_steps)) as usize]
    }

    /// None: may send now. Otherwise the longer of the pause and the per-minute window.
    pub fn time_until_allowed(&self) -> Option<TimeSpan> {
        let mut state = self.lock();
        let pause = self.pause_remaining_in(&mut state);
        let window = self.window_wait(&mut state);
        pause.max(window)
    }

    pub fn record_sent(&self) {
        let mut state = self.lock();
        self.prune_expired(&mut state);
        state.sent.push_back(self.time.timestamp());
    }

    /// Time left until the next write may go, None when it may go now.
    pub fn time_until_mutative_allowed(&self) -> Option<TimeSpan> {
        let last = self.lock().last_mutative_at?;
        let remaining = tuning::MUTATIVE_REQUEST_SPACING - self.time.elapsed_since(last);
        (remaining > TimeSpan::ZERO).then_some(remaining)
    }

    pub fn record_mutative_sent(&self) {
        self.lock().last_mutative_at = Some(self.time.timestamp());
    }

    /// A shorter pause never cuts a longer one that is running.
    pub fn pause_for(&self, duration: TimeSpan, reason: &str) {
        let duration = if duration <= TimeSpan::ZERO { tuning::MIN_RATE_LIMIT_WAIT } else { duration };

        let mut state = self.lock();
        if self.pause_remaining_in(&mut state).is_some_and(|remaining| remaining >= duration) {
            return;
        }

        state.pause = Some(Pause { started_at: self.time.timestamp(), duration, reason: reason.to_owned() });
    }

    pub fn clear_pause(&self) {
        self.lock().pause = None;
    }

    pub fn is_paused(&self) -> bool {
        self.pause_remaining().is_some()
    }

    pub fn pause_remaining(&self) -> Option<TimeSpan> {
        self.pause_remaining_in(&mut self.lock())
    }

    pub fn pause_reason(&self) -> Option<String> {
        let mut state = self.lock();
        self.pause_remaining_in(&mut state)?;
        state.pause.as_ref().map(|pause| pause.reason.clone())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Drops a pause that is over.
    fn pause_remaining_in(&self, state: &mut State) -> Option<TimeSpan> {
        let pause = state.pause.as_ref()?;
        let elapsed = self.time.elapsed_since(pause.started_at).max(TimeSpan::ZERO);
        let remaining = pause.duration - elapsed;
        if remaining > TimeSpan::ZERO {
            return Some(remaining);
        }

        state.pause = None;
        None
    }

    /// When the window holds more than the limit, wait until it is below the limit again.
    fn window_wait(&self, state: &mut State) -> Option<TimeSpan> {
        self.prune_expired(state);
        let over = state.sent.len().checked_sub(tuning::MAX_REQUESTS_PER_MINUTE)?;
        Some(tuning::REQUEST_WINDOW - self.time.elapsed_since(state.sent[over]))
    }

    fn prune_expired(&self, state: &mut State) {
        while let Some(&oldest) = state.sent.front()
            && self.time.elapsed_since(oldest) >= tuning::REQUEST_WINDOW
        {
            state.sent.pop_front();
        }
    }
}
