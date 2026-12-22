use std::sync::Arc;

use iigy_core::engine::{PollScheduler, PollTarget, TargetKind};
use iigy_core::polling::RequestPriority;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_test_support::ManualClock;
use serde_json::{Value, json};

use super::{assert_no_differences, lines};

#[test]
fn 排程器的操作序列和csharp版相同() {
    let mut differences = Vec::new();
    for (sequence, line) in lines("engine_poll_scheduler").iter().enumerate() {
        let time = ManualClock::new(DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO));
        let mut scheduler = PollScheduler::new(time.clone());
        for (index, step) in line["steps"].as_array().expect("steps").iter().enumerate() {
            let actual = apply(&time, &mut scheduler, step);
            if actual != *step {
                differences.push(format!("{sequence}/{index}: expected {step}, got {actual}"));
            }
        }
    }
    assert_no_differences(&differences);
}

/// 照這一步的參數執行，回傳填好結果的同一個物件。
fn apply(time: &Arc<ManualClock>, scheduler: &mut PollScheduler, step: &Value) -> Value {
    let mut actual = step.clone();
    let target = step["target"].as_str().map(parse);
    let priority = step["priority"].as_u64().map(|index| RequestPriority::ALL[index as usize]);
    let ticks = step["ticks"].as_i64().map(TimeSpan::from_ticks);
    match step["op"].as_str().expect("op") {
        "schedule" => scheduler.schedule(target.unwrap(), ticks.unwrap(), priority.unwrap()),
        "now" => scheduler.schedule_now(target.unwrap(), priority.unwrap()),
        "advance" => time.advance_monotonic(ticks.unwrap()),
        "take" => actual["result"] = json!(scheduler.take_next_due().as_ref().map(text)),
        "look" => {
            let target = target.unwrap();
            let mut scheduled: Vec<String> = scheduler.scheduled().iter().map(text).collect();
            scheduled.sort();
            actual["next"] = json!(scheduler.time_until_next_due().map(TimeSpan::ticks));
            actual["due"] = json!(scheduler.time_until_due(&target).map(TimeSpan::ticks));
            actual["priority"] = json!(scheduler.priority_of(&target).map(|priority| priority as i32));
            actual["contains"] = json!(scheduler.contains(&target));
            actual["scheduled"] = json!(scheduled);
        }
        "takeIfDue" => actual["taken"] = json!(scheduler.try_take_if_due(&target.unwrap())),
        "remove" => scheduler.remove(&target.unwrap()),
        "removeRepo" => scheduler.remove_repo(step["repoId"].as_i64().unwrap()),
        other => panic!("unknown operation {other}"),
    }
    actual
}

fn text(target: &PollTarget) -> String {
    let number = |value: Option<i64>| value.map(|value| value.to_string()).unwrap_or_default();
    format!(
        "{}|{}|{}|{}",
        target.kind as i32,
        number(target.repo_id),
        number(target.item_id),
        target.sha.as_deref().unwrap_or_default()
    )
}

fn parse(text: &str) -> PollTarget {
    let parts: Vec<&str> = text.split('|').collect();
    PollTarget {
        kind: TargetKind::ALL[parts[0].parse::<usize>().unwrap()],
        repo_id: parts[1].parse().ok(),
        item_id: parts[2].parse().ok(),
        sha: (!parts[3].is_empty()).then(|| parts[3].into()),
    }
}
