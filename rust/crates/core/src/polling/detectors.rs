//! 次級限流的退避，以及離線、5xx、多個 repo 回 403 的偵測（Polling/Detectors.cs；spec §6.4）。

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::time::{TimeProvider, TimeSpan};
use crate::tuning;

/// 次級限流的退避等級（spec §6.4）：60、120、240、480、960 秒，第 5 次起固定 960 秒並標示「持續被限流」。
/// 成功不會直接歸零：安靜一段不短於上一次等待的時間後才降一級。
///
/// 安靜期從上一次的等待（全域暫停）結束後才開始算，暫停本身不算安靜；否則每次暫停一結束就降級，
/// 限流時好時壞時會永遠停在 60 秒、每分鐘撞一次（spec §6.4 降級）。
/// 降級只看「沒有限流回應」的時間，不需要有成功回應，所以等級是用單調時鐘即時算出來的。
/// 等級最高停在 `SECONDARY_BACKOFF_PERSISTENT_LEVEL`（此時等待已達上限 960 秒），避免長時間被限流後要很久才降得下來。
pub struct SecondaryBackoff {
    time: Arc<dyn TimeProvider>,
    last: Mutex<LastLimit>,
}

/// 最近一次限流。
#[derive(Default)]
struct LastLimit {
    /// 限流後的等級；0 代表從沒被限流或已完全降回來。
    level: i32,
    /// 限流的單調時間戳。
    at: i64,
    /// 限流的等待時間，也是每次降級所需的安靜時間。
    wait: TimeSpan,
}

/// 每多一次限流等待時間加倍：SECONDARY_BACKOFF_INITIAL × 2^(n−1)（spec §6.4）。
const BACKOFF_FACTOR: f64 = 2.0;

impl SecondaryBackoff {
    pub fn new(time: Arc<dyn TimeProvider>) -> Self {
        Self { time, last: Mutex::default() }
    }

    pub fn level(&self) -> i32 {
        self.current_level(&self.last.lock())
    }

    pub fn persistent(&self) -> bool {
        self.level() >= tuning::SECONDARY_BACKOFF_PERSISTENT_LEVEL
    }

    /// 回傳這次要暫停多久。
    pub fn on_limited(&self) -> TimeSpan {
        let mut last = self.last.lock();
        // 先套用到目前為止的降級，再升一級。
        let level = (self.current_level(&last) + 1).min(tuning::SECONDARY_BACKOFF_PERSISTENT_LEVEL);
        let wait = wait_for_level(level);
        *last = LastLimit { level, at: self.time.timestamp(), wait };
        wait
    }

    /// 收到成功回應。成功本身不改變等級（不歸零）；降級只看距離上一次限流的安靜時間，已由 [`Self::level`] 即時反映。
    pub fn on_success(&self) {}

    fn current_level(&self, last: &LastLimit) -> i32 {
        if last.level <= 0 {
            return 0;
        }

        let quiet = self.time.elapsed_since(last.at) - last.wait;
        if quiet < last.wait {
            return last.level;
        }

        // 每安靜滿一段上一次的等待時間降一級。
        let steps = quiet.ticks() / last.wait.ticks();
        if steps >= i64::from(last.level) { 0 } else { last.level - steps as i32 }
    }
}

/// min(SECONDARY_BACKOFF_INITIAL × 2^(level−1), SECONDARY_BACKOFF_MAX)；逐次加倍、碰到上限就停，不會溢位。
fn wait_for_level(level: i32) -> TimeSpan {
    let mut wait = tuning::SECONDARY_BACKOFF_INITIAL;
    for _ in 1..level {
        if wait >= tuning::SECONDARY_BACKOFF_MAX {
            break;
        }
        wait = wait * BACKOFF_FACTOR;
    }
    wait.min(tuning::SECONDARY_BACKOFF_MAX)
}

/// 60 秒內有 3 個以上不同 repo 出現無法分類的 403（spec §6.4 第 5 列，Q23）。
pub struct ForbiddenBurstDetector {
    time: Arc<dyn TimeProvider>,
    /// 每個 repo 最近一次出現 403 的單調時間戳；同一個 repo 只算一個。
    last_seen: Mutex<HashMap<i64, i64>>,
}

impl ForbiddenBurstDetector {
    pub fn new(time: Arc<dyn TimeProvider>) -> Self {
        Self { time, last_seen: Mutex::default() }
    }

    /// 這次記錄後達到門檻時回 `true`，並清空紀錄。
    pub fn record(&self, repo_id: i64) -> bool {
        let mut last_seen = self.last_seen.lock();
        last_seen.insert(repo_id, self.time.timestamp());
        // 「60 秒內」含剛好 60 秒；超過的紀錄移除。
        last_seen.retain(|_, seen_at| self.time.elapsed_since(*seen_at) <= tuning::FORBIDDEN_BURST_WINDOW);
        if last_seen.len() < tuning::FORBIDDEN_BURST_REPOS {
            return false;
        }

        last_seen.clear();
        true
    }
}

/// 連續 `OFFLINE_THRESHOLD` 次連線層錯誤、中間沒有任何成功，就判定離線。
#[derive(Default)]
pub struct OfflineDetector {
    /// 停在門檻：到了就是離線，不再累計。
    consecutive_errors: Mutex<i32>,
}

impl OfflineDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_offline(&self) -> bool {
        *self.consecutive_errors.lock() >= tuning::OFFLINE_THRESHOLD
    }

    /// 連線層錯誤：DNS、連線被拒、TLS、用戶端 `HTTP_TIMEOUT` 逾時（spec §6.4）。這次錯誤讓狀態剛轉為離線時回 `true`。
    pub fn on_network_error(&self) -> bool {
        let mut errors = self.consecutive_errors.lock();
        // 已經離線時不再累計，也不重複回報。
        if *errors >= tuning::OFFLINE_THRESHOLD {
            return false;
        }

        *errors += 1;
        *errors >= tuning::OFFLINE_THRESHOLD
    }

    /// 收到回應（連線層成功）：恢復連線，連續錯誤重新計算。
    pub fn on_success(&self) {
        *self.consecutive_errors.lock() = 0;
    }
}

/// 連續 `SERVER_ERROR_BADGE_THRESHOLD` 個 5xx、中間沒有 2xx 或 304，就加角標。
#[derive(Default)]
pub struct ServerErrorDetector {
    consecutive_server_errors: Mutex<i32>,
}

impl ServerErrorDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        *self.consecutive_server_errors.lock() >= tuning::SERVER_ERROR_BADGE_THRESHOLD
    }

    pub fn on_server_error(&self) {
        let mut errors = self.consecutive_server_errors.lock();
        // 到門檻後就不再累加，長時間異常也不會溢位。
        *errors = (*errors + 1).min(tuning::SERVER_ERROR_BADGE_THRESHOLD);
    }

    /// 收到任何非 5xx 的回應（含 304）。
    pub fn on_other_response(&self) {
        *self.consecutive_server_errors.lock() = 0;
    }
}
