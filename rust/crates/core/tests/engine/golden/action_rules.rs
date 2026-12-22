use iigy_core::engine::action_rules::{ActionContext, evaluate, is_finished};
use iigy_core::engine::{ActionBlock, CancellingInfo};
use iigy_core::models::{RunInfo, WorkflowInfo};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use serde_json::{Value, json};

use super::{assert_no_differences, lines};

const GLOBAL_BLOCKS: [ActionBlock; 7] = [
    ActionBlock::None,
    ActionBlock::InFlight,
    ActionBlock::MissingPermission,
    ActionBlock::NotLoggedIn,
    ActionBlock::VersionError,
    ActionBlock::Offline,
    ActionBlock::RateLimitPaused,
];

#[test]
fn 可操作性和csharp版相同() {
    let mut differences = Vec::new();
    for line in lines("engine_action_rules") {
        let (finished, result) = calculate(&line);
        if json!(finished) != line["finished"] || result != line["result"] {
            differences.push(format!("{line}: got {finished} {result}"));
        }
    }
    assert_no_differences(&differences);
}

fn calculate(line: &Value) -> (bool, Value) {
    let now = DateTimeOffset::new((2026, 10, 29), (2, 0, 0), TimeSpan::ZERO);
    let text = |key: &str| line[key].as_str().map(str::to_owned);
    let created_at = now - TimeSpan::from_ticks(line["age"].as_i64().unwrap());
    let run = RunInfo {
        id: 1,
        repo_id: 7,
        workflow_id: 3,
        workflow_name: None,
        path: String::new(),
        run_number: 1,
        run_attempt: line["attempt"].as_i64().unwrap() as i32,
        display_title: String::new(),
        event: "push".to_owned(),
        status: text("status"),
        conclusion: text("conclusion"),
        head_branch: None,
        head_sha: String::new(),
        head_repo_id: 7,
        head_repo_full_name: None,
        head_repo_html_url: None,
        actor_id: None,
        actor_login: None,
        triggering_actor_login: None,
        pull_request_numbers: Vec::new(),
        run_started_at: None,
        created_at,
        updated_at: created_at,
        html_url: String::new(),
    };
    let workflow = text("state").map(|state| WorkflowInfo {
        repo_id: 7,
        id: 3,
        name: "CI".to_owned(),
        path: String::new(),
        state,
        html_url: String::new(),
    });
    let block = line["block"].as_str().unwrap();
    let context = ActionContext {
        global_block: GLOBAL_BLOCKS.into_iter().find(|candidate| format!("{candidate:?}") == block).expect("block"),
        in_flight: line["inFlight"].as_bool().unwrap(),
        rerun_pending: line["rerunPending"].as_bool().unwrap(),
        cancelling: line["forceSent"].as_bool().map(|force_sent| CancellingInfo { accepted_at_utc: now, force_sent }),
        cancel_grace_elapsed: line["graceElapsed"].as_bool().unwrap(),
    };
    let actions = evaluate(&run, workflow.as_ref(), now, &context);
    let name = |block: ActionBlock| format!("{block:?}");
    let result = json!([
        actions.repo_id,
        actions.run_attempt,
        name(actions.rerun_failed_jobs),
        name(actions.rerun_all),
        name(actions.cancel),
        actions.show_force_cancel,
        name(actions.force_cancel)
    ]);
    (is_finished(&run), result)
}
