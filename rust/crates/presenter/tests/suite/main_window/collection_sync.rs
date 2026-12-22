use iigy_presenter::collection_sync::{SyncStep, apply, steps};

#[test]
fn 順序相同時沒有任何步驟() {
    assert_eq!(steps(&[1, 2, 3], &[1, 2, 3]), []);
    assert_eq!(steps::<i64>(&[], &[]), []);
}

#[test]
fn 最上面多一筆時只插入那一筆() {
    assert_eq!(steps(&[2, 3], &[1, 2, 3]), [SyncStep::Insert { index: 0 }]);
}

#[test]
fn 移除由後往前位置才不會跑掉() {
    assert_eq!(steps(&[1, 2, 3, 4], &[2, 4]), [SyncStep::Remove { index: 2 }, SyncStep::Remove { index: 0 }]);
}

#[test]
fn 重排只移動換了位置的那一筆() {
    assert_eq!(steps(&[1, 2, 3], &[3, 1, 2]), [SyncStep::Move { from: 2, to: 0 }]);
}

#[test]
fn 依步驟執行就得到目標() {
    let target = ["c", "x", "a"];
    let mut list = vec!["a", "b", "c"];
    apply(&mut list, &steps(&["a", "b", "c"], &target), &target);
    assert_eq!(list, target);
}
