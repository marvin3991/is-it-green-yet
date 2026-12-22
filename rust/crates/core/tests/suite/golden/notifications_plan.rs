use std::sync::{Arc, Mutex};

use iigy_core::Result;
use iigy_core::localization::AppLanguage::English;
use iigy_core::models::{RunAttemptRecord, RunInfo};
use iigy_core::notifications::{
    CompletionObservation, NotificationKind, NotificationOptions, NotificationPlanner, NotifiedStore,
};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::map_run_in;
use serde_json::{Value, json};

use super::logic_samples::{compare, flag, from_now, int, list, maybe_int, maybe_owned, now, run, small};

#[derive(Default)]
struct RecordingStore(Mutex<Vec<Value>>);

impl NotifiedStore for RecordingStore {
    fn contains(&self, run_id: i64, run_attempt: i32, conclusion: &str) -> Result<bool> {
        let key = [json!(run_id), json!(run_attempt), json!(conclusion)];
        Ok(self.0.lock().unwrap().iter().any(|entry| list(entry)[..key.len()] == key))
    }

    fn add(
        &self,
        run_id: i64,
        run_attempt: i32,
        conclusion: &str,
        kind: Option<NotificationKind>,
        suppressed: bool,
        _: DateTimeOffset,
    ) -> Result<()> {
        let kind = kind.map(NotificationKind::name);
        self.0.lock().unwrap().push(json!([run_id, run_attempt, conclusion, kind, suppressed]));
        Ok(())
    }
}

fn read_observation(value: &Value) -> CompletionObservation {
    let [id, repo_id, attempt, status, conclusion, actor_id, updated, tracked, watched] = list(value) else {
        panic!("observation: {value}")
    };
    let run = RunInfo {
        id: int(id),
        repo_id: int(repo_id),
        run_attempt: small(attempt),
        status: maybe_owned(status),
        conclusion: maybe_owned(conclusion),
        actor_id: maybe_int(actor_id),
        updated_at: from_now(updated),
        ..run()
    };
    CompletionObservation {
        state: map_run_in(&run, English),
        run: Arc::new(run),
        repo_full_name: "o/r".into(),
        is_tracked: flag(tracked),
        is_watched: flag(watched),
    }
}

#[test]
fn 要通知的與寫入的紀錄相同() {
    let mut differences = Vec::new();
    for line in super::lines("notifications_plan") {
        if line["batches"].is_null() {
            let run = RunInfo {
                run_attempt: small(&line["attempt"]),
                status: maybe_owned(&line["status"]),
                conclusion: maybe_owned(&line["conclusion"]),
                ..run()
            };
            let previous = (!line["previous"].is_null()).then(|| RunAttemptRecord {
                run_id: run.id,
                attempt: small(&line["previous"][0]),
                status: maybe_owned(&line["previous"][1]),
                conclusion: maybe_owned(&line["previous"][2]),
                run_started_at: None,
                updated_at: now(),
            });
            let is_new = NotificationPlanner::is_new_completion(previous.as_ref(), &run);
            compare(&mut differences, &line, "isNew", &line["isNew"], &json!(is_new));
            continue;
        }

        let store = Arc::new(RecordingStore::default());
        let planner = NotificationPlanner::new(store.clone());
        for batch in list(&line["batches"]) {
            let options = NotificationOptions {
                tracked_failure: flag(&batch["options"][0]),
                my_run_succeeded: flag(&batch["options"][1]),
                watched_run_done: flag(&batch["options"][2]),
            };
            let observations: Vec<_> = list(&batch["observations"]).iter().map(read_observation).collect();
            let baseline = |repo_id| now() + TimeSpan::from_ticks(repo_id - 1);

            let planned = planner.plan(&observations, maybe_int(&batch["me"]), options, baseline, now()).unwrap();

            let planned: Vec<Value> =
                planned.iter().map(|p| json!([p.run.id, p.run.run_attempt, p.run.conclusion, p.kind.name()])).collect();
            compare(&mut differences, &line, "planned", &batch["planned"], &json!(planned));
        }
        compare(&mut differences, &line, "stored", &line["stored"], &json!(*store.0.lock().unwrap()));
    }
    super::assert_same("notifications_plan", &differences);
}
