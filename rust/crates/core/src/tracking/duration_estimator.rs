//! 耗時與預估剩餘時間（Tracking/DurationEstimator.cs；spec §8）。時間一律用 GitHub 的 UTC 時間戳和呼叫端傳入的牆鐘 now
//! 相減（spec §3.1）。回傳的都是實際差值，「約」與無條件進位到分鐘交給 `DisplayFormatter`。

use super::run_state_mapper::classify;
use crate::models::{DisplayState, RunInfo};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tuning;

/// 進行中 run 的已執行時間與預估（spec §8.2）。樣本不足時 `median`、`remaining`、`overrun`、`progress` 都是 `None`。
#[derive(Clone, Debug, PartialEq)]
pub struct EtaInfo {
    pub elapsed: TimeSpan,
    pub median: Option<TimeSpan>,
    pub remaining: Option<TimeSpan>,
    pub overrun: Option<TimeSpan>,
    pub progress: Option<f64>,
}

/// 偶數筆時取中間兩筆的平均：位置 count / 2 和它前一筆（spec §8.2）。
const HALVES: usize = 2;

// 細進度條的範圍：0 是剛開始，1 是滿格（spec §8.2）。
const PROGRESS_EMPTY: f64 = 0.0;
const PROGRESS_FULL: f64 = 1.0;

/// 已完成 run 的耗時：updated_at − (run_started_at ?? created_at)；未完成回 `None`，負值當 0。
pub fn completed_duration(run: &RunInfo) -> Option<TimeSpan> {
    // 等待核准不算完成（`RunCategory::is_completed`），不產生耗時。
    let (_, category, _) = classify(run.status.as_deref(), run.conclusion.as_deref());
    category.is_completed().then(|| non_negative(run.updated_at - start_of(run)))
}

/// 最近 `ETA_SAMPLE_SIZE` 筆的中位數；少於 `ETA_MIN_SAMPLES` 筆回 `None`。
pub fn median(samples_newest_first: &[TimeSpan]) -> Option<TimeSpan> {
    // 傳入順序是新到舊，所以前 ETA_SAMPLE_SIZE 筆就是最近的；複製一份再排序，不動呼叫端的清單。
    let mut recent: Vec<TimeSpan> =
        samples_newest_first.iter().take(tuning::ETA_SAMPLE_SIZE).copied().map(non_negative).collect();
    if recent.len() < tuning::ETA_MIN_SAMPLES {
        return None;
    }

    recent.sort();
    let middle = recent.len() / HALVES;
    let upper = recent[middle];
    if !recent.len().is_multiple_of(HALVES) {
        return Some(upper);
    }

    // 兩筆都不是負值，lower + (upper − lower) / 2 不會溢位。
    let lower = recent[middle - 1];
    Some(TimeSpan::from_ticks(lower.ticks() + (upper.ticks() - lower.ticks()) / HALVES as i64))
}

/// 只對 in_progress 的 run 有值；排隊中回 `None`。
pub fn estimate(run: &RunInfo, samples_newest_first: &[TimeSpan], now: DateTimeOffset) -> Option<EtaInfo> {
    // 排隊中只顯示「排隊 1m 05s」，等待核准與完成的 run 也不預估。
    let (display, _, _) = classify(run.status.as_deref(), run.conclusion.as_deref());
    if display != DisplayState::InProgress {
        return None;
    }

    // GitHub 的時間戳可能比本機快（時鐘誤差），已執行時間不得為負。
    let elapsed = non_negative(now - start_of(run));
    let Some(median) = median(samples_newest_first) else {
        return Some(EtaInfo { elapsed, median: None, remaining: None, overrun: None, progress: None });
    };

    if elapsed > median {
        // 超過預估：進度條滿格，改用 Warning 色由 App 決定。
        return Some(EtaInfo {
            elapsed,
            median: Some(median),
            remaining: None,
            overrun: Some(elapsed - median),
            progress: Some(PROGRESS_FULL),
        });
    }

    // median 為 0 時 elapsed 也只能是 0，視為已到預估時間，避免 0 ÷ 0。
    let progress = if median == TimeSpan::ZERO {
        PROGRESS_FULL
    } else {
        (elapsed.ticks() as f64 / median.ticks() as f64).clamp(PROGRESS_EMPTY, PROGRESS_FULL)
    };
    Some(EtaInfo {
        elapsed,
        median: Some(median),
        remaining: Some(median - elapsed),
        overrun: None,
        progress: Some(progress),
    })
}

/// 排隊中的 run 已經排了多久（「排隊 1m 05s」，spec §8.2）：now − (run_started_at ?? created_at)，負值當 0。
/// 不看 run_attempt：重跑時 GitHub 保留最初的 created_at，run_started_at 換成這次嘗試的開始時間；
/// 重跑剛送出時的回應 run_attempt 還是舊的，但 run_started_at 已經是新的。第 1 次嘗試的 run_started_at 和 created_at 相同。
pub fn queued_duration(run: &RunInfo, now: DateTimeOffset) -> TimeSpan {
    non_negative(now - start_of(run))
}

/// 重跑會重設 run_started_at，所以算的是最新一次 attempt；缺值時退回 created_at（spec §8.1）。
fn start_of(run: &RunInfo) -> DateTimeOffset {
    run.run_started_at.unwrap_or(run.created_at)
}

fn non_negative(value: TimeSpan) -> TimeSpan {
    value.max(TimeSpan::ZERO)
}
