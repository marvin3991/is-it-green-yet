use iigy_presenter::collection_sync::{SyncStep, apply, steps};
use serde_json::{Value, json};

use super::samples::{flag, int, list};

#[test]
fn 步驟和ObservableCollection收到的變更相同() {
    let mut differences = Vec::new();
    for line in super::lines("main_collection_sync") {
        let keys = |value: &Value| list(value).iter().map(int).collect::<Vec<i64>>();
        let (current, target) = (keys(&line["current"]), keys(&line["target"]));
        let steps = steps(&current, &target);
        let written: Vec<Value> = steps
            .iter()
            .map(|step| match step {
                SyncStep::Remove { index } => json!(["remove", index]),
                SyncStep::Move { from, to } => json!(["move", from, to]),
                SyncStep::Insert { index } => json!(["insert", index]),
            })
            .collect();
        if json!(written) != line["steps"] {
            differences.push(format!("{line}\n  Rust {written:?}"));
        }
        assert_eq!(flag(&line["same"]), current == target);

        let mut list = current;
        apply(&mut list, &steps, &target);
        assert_eq!(target, list, "{line}");
    }
    super::assert_same("main_collection_sync", &differences);
}
