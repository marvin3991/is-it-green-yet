use std::collections::HashSet;
use std::sync::Arc;

use iigy_core::filtering::{RunFilterCriteria, RunRow, apply};
use iigy_core::models::{DisplayState, RepoInfo, RunInfo};
use iigy_core::tracking::map_run;
use serde_json::{Value, json};

use super::logic_samples::{compare, flag, list, maybe_owned, repo, run, text};

fn read_row(value: &Value) -> RunRow {
    let [repo_name, workflow, event, status, conclusion, branch, actor, title, tracked_failure] = list(value) else {
        panic!("row: {value}")
    };
    let run = RunInfo {
        event: text(event).into(),
        status: maybe_owned(status),
        conclusion: maybe_owned(conclusion),
        head_branch: maybe_owned(branch),
        actor_login: maybe_owned(actor),
        display_title: text(title).into(),
        ..run()
    };
    RunRow {
        state: map_run(&run),
        run: Arc::new(run),
        repo: Arc::new(RepoInfo { full_name: text(repo_name).into(), ..repo() }),
        workflow_name: text(workflow).into(),
        is_tracked_failure: flag(tracked_failure),
    }
}

fn read_set(value: &Value) -> HashSet<String> {
    list(value).iter().map(|item| text(item).to_owned()).collect()
}

#[test]
fn 篩選與搜尋相同() {
    let mut differences = Vec::new();
    for line in super::lines("run_filter") {
        if line["rows"].is_null() {
            // 只有標題有字的一列。
            let row = read_row(&json!(["", "", "", null, null, null, null, line["text"], false]));
            let criteria =
                RunFilterCriteria { search_text: maybe_owned(&line["search"]), ..RunFilterCriteria::empty() };
            let found = !apply(&[row], &criteria).is_empty();
            compare(&mut differences, &line, "found", &line["found"], &json!(found));
            continue;
        }

        let rows: Vec<RunRow> = list(&line["rows"]).iter().map(read_row).collect();
        let statuses = read_set(&line["statuses"]);
        let criteria = RunFilterCriteria {
            repos: read_set(&line["repos"]),
            workflows: read_set(&line["workflows"]),
            events: read_set(&line["events"]),
            statuses: DisplayState::ALL.into_iter().filter(|state| statuses.contains(state.name())).collect(),
            branches: read_set(&line["branches"]),
            actors: read_set(&line["actors"]),
            search_text: maybe_owned(&line["searchText"]),
            attention_only: flag(&line["attentionOnly"]),
        };

        let kept: Vec<_> = apply(&rows, &criteria)
            .into_iter()
            .map(|kept| rows.iter().position(|row| std::ptr::eq(row, kept)).unwrap())
            .collect();

        compare(&mut differences, &line, "kept", &line["kept"], &json!(kept));
    }
    super::assert_same("run_filter", &differences);
}
