use std::collections::BTreeMap;

use iigy_core::discovery::{evaluate_listing, merge};
use iigy_core::models::RepoInfo;
use serde_json::{Value, json};

use super::logic_samples::{compare, flag, int, list, maybe_list, repo, small, text};

/// `merge` 的第一個參數。
const MY_USER_ID: i64 = 1;

fn read_repos(values: &[Value]) -> Vec<RepoInfo> {
    let read = |value: &Value| RepoInfo {
        id: int(&value[0]),
        full_name: text(&value[1]).into(),
        owner_id: int(&value[2]),
        ..repo()
    };
    values.iter().map(read).collect()
}

#[test]
fn 合併與消失與改名相同() {
    let mut differences = Vec::new();
    for line in super::lines("discovery_listing") {
        let list_a = read_repos(list(&line["listA"]));
        let list_b = maybe_list(&line["listB"]).map(read_repos);
        let known = read_repos(list(&line["known"]));
        let previous = list(&line["previous"]).iter().map(|pair| (int(&pair[0]), small(&pair[1]))).collect();

        let merged = merge(MY_USER_ID, &list_a, list_b.as_deref());
        let result = evaluate_listing(&known, &merged, flag(&line["complete"]), &previous);

        let merged: Vec<Value> =
            merged.iter().map(|repo| json!([repo.id, repo.full_name, format!("{:?}", repo.category)])).collect();
        let missing: Vec<_> = result.missing_rounds.into_iter().collect::<BTreeMap<_, _>>().into_iter().collect();
        for (what, actual) in [
            ("merged", json!(merged)),
            ("missing", json!(missing)),
            ("remove", json!(result.remove_ids)),
            ("renames", json!(result.renames)),
        ] {
            compare(&mut differences, &line, what, &line[what], &actual);
        }
    }
    super::assert_same("discovery_listing", &differences);
}
