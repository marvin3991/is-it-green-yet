use iigy_core::display::pr_number_resolver::resolve;
use iigy_core::models::{PullRequestInfo, RunInfo};
use serde_json::{Value, json};

use super::logic_samples::{compare, int, list, maybe_int, maybe_list, run, small, text};

fn read_pull_request(value: &Value) -> PullRequestInfo {
    PullRequestInfo {
        repo_id: int(&value[0]),
        number: small(&value[1]),
        head_repo_id: maybe_int(&value[2]),
        head_repo_full_name: None,
        head_ref: String::new(),
        head_sha: text(&value[3]).into(),
        html_url: String::new(),
    }
}

#[test]
fn PR編號相同() {
    let mut differences = Vec::new();
    for line in super::lines("display_pr_numbers") {
        let numbers = |value: &Value| list(value).iter().map(small).collect::<Vec<_>>();
        let run = RunInfo {
            event: text(&line["eventName"]).into(),
            head_sha: text(&line["sha"]).into(),
            head_repo_id: int(&line["headRepoId"]),
            pull_request_numbers: numbers(&line["numbers"]),
            ..run()
        };
        let open = maybe_list(&line["open"]).map(|open| open.iter().map(read_pull_request).collect::<Vec<_>>());

        let result = resolve(&run, open.as_deref(), &numbers(&line["stored"]));

        compare(&mut differences, &line, "result", &line["result"], &json!(result));
    }
    super::assert_same("display_pr_numbers", &differences);
}
