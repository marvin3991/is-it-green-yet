use std::sync::Arc;

use iigy_core::models::{PullRequestInfo, RepoInfo, RunAttemptRecord, RunInfo, WorkflowInfo};
use iigy_core::tracking::{
    RepoTrackingInput, default_branch_seed_candidates, evaluate, pull_request_seed_candidates, unknown_workflow_ids,
};
use serde_json::{Value, json};

use super::logic_samples::{
    compare, from_now, int, list, maybe_int, maybe_list, maybe_owned, now, repo, run, since_now, small, text,
};

fn read_run(value: &Value) -> Arc<RunInfo> {
    let [id, repo_id, workflow, number, attempt, event, status, conclusion, branch, sha, head_repo, created, updated] =
        list(value)
    else {
        panic!("run: {value}")
    };
    Arc::new(RunInfo {
        id: int(id),
        repo_id: int(repo_id),
        workflow_id: int(workflow),
        run_number: small(number),
        run_attempt: small(attempt),
        event: text(event).into(),
        status: maybe_owned(status),
        conclusion: maybe_owned(conclusion),
        head_branch: maybe_owned(branch),
        head_sha: text(sha).into(),
        head_repo_id: int(head_repo),
        created_at: from_now(created),
        updated_at: from_now(updated),
        ..run()
    })
}

fn read_attempt(value: &Value) -> RunAttemptRecord {
    RunAttemptRecord {
        run_id: int(&value[0]),
        attempt: small(&value[1]),
        status: maybe_owned(&value[2]),
        conclusion: maybe_owned(&value[3]),
        run_started_at: None,
        updated_at: from_now(&value[4]),
    }
}

fn read_workflow(value: &Value) -> WorkflowInfo {
    WorkflowInfo {
        repo_id: int(&value[0]),
        id: int(&value[1]),
        name: String::new(),
        path: String::new(),
        state: text(&value[2]).into(),
        html_url: String::new(),
    }
}

fn read_pull_request(value: &Value) -> PullRequestInfo {
    PullRequestInfo {
        repo_id: int(&value[0]),
        number: small(&value[1]),
        head_repo_id: maybe_int(&value[2]),
        head_repo_full_name: None,
        head_ref: text(&value[3]).into(),
        head_sha: text(&value[4]).into(),
        html_url: String::new(),
    }
}

#[test]
fn 追蹤鍵與補抓候選相同() {
    let mut differences = Vec::new();
    for line in super::lines("tracking_evaluate") {
        let input = RepoTrackingInput {
            repo: RepoInfo { default_branch: text(&line["defaultBranch"]).into(), ..repo() },
            workflows: list(&line["workflows"]).iter().map(read_workflow).collect(),
            runs: list(&line["runs"]).iter().map(read_run).collect(),
            attempts_by_run: list(&line["attempts"])
                .iter()
                .map(|pair| (int(&pair[0]), list(&pair[1]).iter().map(read_attempt).collect()))
                .collect(),
            open_pull_requests: maybe_list(&line["pullRequests"])
                .map(|pull_requests| pull_requests.iter().map(read_pull_request).collect()),
        };

        let keys = evaluate(&input, now());

        let written_keys: Vec<Value> = keys
            .iter()
            .map(|k| {
                json!([
                    format!("{:?}", k.kind),
                    k.key.repo_id,
                    k.key.workflow_id,
                    k.key.head_repo_id,
                    k.key.head_branch,
                    k.latest.id,
                    k.latest.run_attempt,
                    since_now(k.latest.updated_at),
                    k.pending,
                    k.last_decisive.map(|category| format!("{category:?}")),
                    k.last_decisive_group_run_ids,
                    k.last_decisive_at.map(since_now),
                    k.failing,
                ])
            })
            .collect();
        let seeds: Vec<Value> = pull_request_seed_candidates(&input)
            .iter()
            .map(|pr| json!([pr.number, pr.head_repo_id, pr.head_ref, pr.head_sha]))
            .collect();
        for (what, actual) in [
            ("keys", json!(written_keys)),
            ("unknown", json!(unknown_workflow_ids(&input))),
            ("branchSeeds", json!(default_branch_seed_candidates(&input, &keys))),
            ("pullRequestSeeds", json!(seeds)),
        ] {
            compare(&mut differences, &line, what, &line[what], &actual);
        }
    }
    super::assert_same("tracking_evaluate", &differences);
}
