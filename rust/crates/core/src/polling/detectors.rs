//! Polling/Detectors.cs (spec §6.4).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::time::{TimeProvider, TimeSpan};
use crate::tuning;

/// 60, 120, 240, 480, 960 seconds. A success does not reset it: after the pause, every quiet
/// period as long as the last wait lowers it by one level.
pub struct SecondaryBackoff {
    time: Arc<dyn TimeProvider>,
    last: Mutex<LastLimit>,
}

#[derive(Default)]
struct LastLimit {
    /// 0: never limited.
    level: i32,
    at: i64,
    wait: TimeSpan,
}

impl SecondaryBackoff {
    pub fn new(time: Arc<dyn TimeProvider>) -> Self {
        Self { time, last: Mutex::default() }
    }

    pub fn level(&self) -> i32 {
        self.current_level(&self.last.lock().unwrap())
    }

    pub fn persistent(&self) -> bool {
        self.level() >= tuning::SECONDARY_BACKOFF_PERSISTENT_LEVEL
    }

    /// Returns how long to pause.
    pub fn on_limited(&self) -> TimeSpan {
        let mut last = self.last.lock().unwrap();
        let level = (self.current_level(&last) + 1).min(tuning::SECONDARY_BACKOFF_PERSISTENT_LEVEL);
        let wait = wait_for_level(level);
        *last = LastLimit { level, at: self.time.timestamp(), wait };
        wait
    }

    /// Does nothing on purpose: only quiet time lowers the level.
    pub fn on_success(&self) {}

    fn current_level(&self, last: &LastLimit) -> i32 {
        if last.level <= 0 {
            return 0;
        }

        let quiet = self.time.elapsed_since(last.at) - last.wait;
        if quiet < last.wait {
            return last.level;
        }

        let steps = quiet.ticks() / last.wait.ticks();
        if steps >= i64::from(last.level) { 0 } else { last.level - steps as i32 }
    }
}

/// min(initial × 2^(level−1), max); stops doubling at the limit, so it cannot overflow.
fn wait_for_level(level: i32) -> TimeSpan {
    let mut wait = tuning::SECONDARY_BACKOFF_INITIAL;
    for _ in 1..level {
        if wait >= tuning::SECONDARY_BACKOFF_MAX {
            break;
        }
        wait = wait + wait;
    }
    wait.min(tuning::SECONDARY_BACKOFF_MAX)
}

/// Three different repos answer with an unclassified 403 within 60 seconds.
pub struct ForbiddenBurstDetector {
    time: Arc<dyn TimeProvider>,
    last_seen: Mutex<HashMap<i64, i64>>,
}

impl ForbiddenBurstDetector {
    pub fn new(time: Arc<dyn TimeProvider>) -> Self {
        Self { time, last_seen: Mutex::default() }
    }

    /// True when this one reaches the threshold; the records are cleared then.
    pub fn record(&self, repo_id: i64) -> bool {
        let mut last_seen = self.last_seen.lock().unwrap();
        last_seen.insert(repo_id, self.time.timestamp());
        // Exactly 60 seconds is still inside the window.
        last_seen.retain(|_, seen_at| self.time.elapsed_since(*seen_at) <= tuning::FORBIDDEN_BURST_WINDOW);

        let reached = last_seen.len() >= tuning::FORBIDDEN_BURST_REPOS;
        if reached {
            last_seen.clear();
        }
        reached
    }
}

/// Offline after OFFLINE_THRESHOLD connection errors in a row.
#[derive(Default)]
pub struct OfflineDetector {
    consecutive_errors: Mutex<i32>,
}

impl OfflineDetector {
    pub fn is_offline(&self) -> bool {
        *self.consecutive_errors.lock().unwrap() >= tuning::OFFLINE_THRESHOLD
    }

    /// True when this error is the one that turns the state to offline.
    pub fn on_network_error(&self) -> bool {
        let mut errors = self.consecutive_errors.lock().unwrap();
        if *errors >= tuning::OFFLINE_THRESHOLD {
            return false;
        }
        *errors += 1;
        *errors >= tuning::OFFLINE_THRESHOLD
    }

    pub fn on_success(&self) {
        *self.consecutive_errors.lock().unwrap() = 0;
    }
}

/// Badge after SERVER_ERROR_BADGE_THRESHOLD 5xx responses in a row.
#[derive(Default)]
pub struct ServerErrorDetector {
    consecutive: Mutex<i32>,
}

impl ServerErrorDetector {
    pub fn is_active(&self) -> bool {
        *self.consecutive.lock().unwrap() >= tuning::SERVER_ERROR_BADGE_THRESHOLD
    }

    /// Stops counting at the threshold, so a long outage cannot overflow.
    pub fn on_server_error(&self) {
        let mut consecutive = self.consecutive.lock().unwrap();
        *consecutive = (*consecutive + 1).min(tuning::SERVER_ERROR_BADGE_THRESHOLD);
    }

    /// Any response that is not 5xx, 304 included.
    pub fn on_other_response(&self) {
        *self.consecutive.lock().unwrap() = 0;
    }
}
