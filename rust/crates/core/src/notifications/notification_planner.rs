//! 決定哪些完成觀察要通知（Notifications/NotificationPlanner.cs；spec §9.1～§9.3）：時間界線、去重、三種條件。

use std::collections::HashSet;
use std::sync::Arc;

use super::{CompletionObservation, NotificationKind, NotificationOptions, NotifiedStore, PlannedNotification};
use crate::models::{RunAttemptRecord, RunCategory, RunInfo};
use crate::time::DateTimeOffset;
use crate::tracking::category_of;
use crate::{Result, is_blank};

pub struct NotificationPlanner {
    store: Arc<dyn NotifiedStore>,
}

impl NotificationPlanner {
    pub fn new(store: Arc<dyn NotifiedStore>) -> Self {
        Self { store }
    }

    /// `previous` 是本地已知的同一 run 最新 attempt；`None` 代表第一次看到。
    /// 目前已完成，而且之前沒看過、或 attempt 比之前大、或同一 attempt 之前未完成，就是新的完成；比之前小的 attempt 是過時資料，不算。
    /// `previous` 不是同一筆 run 時 panic。
    pub fn is_new_completion(previous: Option<&RunAttemptRecord>, current: &RunInfo) -> bool {
        // 等待核准（waiting、completed＋action_required）與未完成都不是最終結果。
        if !category_of(current.status.as_deref(), current.conclusion.as_deref()).is_completed() {
            return false;
        }

        let Some(previous) = previous else {
            return true;
        };
        assert_eq!(previous.run_id, current.id, "previous 必須是同一筆 run 的 attempt 紀錄。");

        // 重跑讓 run_attempt 遞增，就是另一組 (run_id, run_attempt)。
        // 比本地紀錄舊的 attempt 是過時的資料（多區域延遲），不算新的完成。
        if current.run_attempt != previous.attempt {
            return current.run_attempt > previous.attempt;
        }

        !category_of(previous.status.as_deref(), previous.conclusion.as_deref()).is_completed()
    }

    /// `baseline_for_repo`：每個 repo 的時間界線 T0（spec §9.3）；updated_at 早於 T0 的只記 suppressed。
    pub fn plan(
        &self,
        completions: &[CompletionObservation],
        my_user_id: Option<i64>,
        options: NotificationOptions,
        baseline_for_repo: impl Fn(i64) -> DateTimeOffset,
        now: DateTimeOffset,
    ) -> Result<Vec<PlannedNotification>> {
        let mut planned = Vec::new();
        // 同一批裡重複的觀察（例如 E4 與 E6 都回了同一筆）只判定一次，不依賴 store 的寫入時機。
        let mut handled = HashSet::new();

        for observation in completions.iter().filter(|observation| observation.state.is_completed()) {
            let run = &observation.run;
            let conclusion = conclusion_key(run);
            if !handled.insert((run.id, run.run_attempt, conclusion))
                || self.store.contains(run.id, run.run_attempt, conclusion)?
            {
                continue;
            }

            let before_baseline = run.updated_at < baseline_for_repo(run.repo_id);
            let regular = regular_kind(observation, my_user_id, options);

            // N3 是你明確要求的，不受時間界線限制（Q14）；同時符合 N1／N2 時也只發這一則。
            let kind = if options.watched_run_done && observation.is_watched {
                Some(NotificationKind::WatchedRunDone)
            } else {
                regular.filter(|_| !before_baseline)
            };

            if let Some(kind) = kind {
                self.store.add(run.id, run.run_attempt, conclusion, Some(kind), false, now)?;
                planned.push(PlannedNotification {
                    run: Arc::clone(run),
                    state: observation.state.clone(),
                    repo_full_name: observation.repo_full_name.clone(),
                    kind,
                });
            } else if before_baseline {
                // 界線之前的完成只記下來不發（spec §9.3）；kind 記的是本來會發的種類，沒有就是 None。
                self.store.add(run.id, run.run_attempt, conclusion, regular, true, now)?;
            }

            // 界線之後、不符合任何條件（或選項關閉）的不通知，也不寫 notified。
        }

        Ok(planned)
    }
}

/// N1、N2（spec §9.1）；兩者的結論類別互斥。
fn regular_kind(
    observation: &CompletionObservation,
    my_user_id: Option<i64>,
    options: NotificationOptions,
) -> Option<NotificationKind> {
    match observation.state.category {
        RunCategory::Failure if options.tracked_failure && observation.is_tracked => {
            Some(NotificationKind::TrackedFailure)
        }
        // 比對 actor.id（Q10），不看 login，也不看 triggering_actor。
        RunCategory::Success
            if options.my_run_succeeded && my_user_id.is_some() && observation.run.actor_id == my_user_id =>
        {
            Some(NotificationKind::MyRunSucceeded)
        }
        _ => None,
    }
}

/// 去重鍵的 conclusion；API 回 null 或空白時（例如 status 本身是 startup_failure）用空字串。
fn conclusion_key(run: &RunInfo) -> &str {
    run.conclusion.as_deref().filter(|conclusion| !is_blank(conclusion)).unwrap_or_default()
}
