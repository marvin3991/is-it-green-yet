//! 把畫面上的清單改成目標順序需要的最少步驟（CollectionSync.cs）。
//!
//! 給有清單模型的 UI 套件用：只做必要的移除、移動與插入，不整份重建（spec §10.10 差異更新）。
//! 沿用的項目保持不動，清單的選取、捲動位置與正在顯示的 tooltip 都不受影響。
//! 項目用鍵比對（列用 run id）；C# 的 `SameSequence` 在這裡就是 `current == target`。

use std::collections::HashSet;
use std::hash::Hash;

/// 要依序執行的一步；位置是執行到這一步時的位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncStep {
    Remove {
        index: usize,
    },
    /// 拿起 `from` 的項目，放到 `to`；`to` 一定在 `from` 前面。
    Move {
        from: usize,
        to: usize,
    },
    /// 目標清單的第 `index` 項是新的，插在同一個位置。
    Insert {
        index: usize,
    },
}

/// `target`：目標順序；同一個鍵不得出現兩次（呼叫端先去重）。
pub fn steps<K: Copy + Eq + Hash>(current: &[K], target: &[K]) -> Vec<SyncStep> {
    let mut steps = Vec::new();
    let mut list = current.to_vec();
    let wanted: HashSet<K> = target.iter().copied().collect();
    for index in (0..list.len()).rev() {
        if !wanted.contains(&list[index]) {
            list.remove(index);
            steps.push(SyncStep::Remove { index });
        }
    }

    for (index, key) in target.iter().copied().enumerate() {
        if list.get(index) == Some(&key) {
            continue;
        }

        let from = list.iter().skip(index + 1).position(|other| *other == key).map(|offset| index + 1 + offset);
        if let Some(from) = from {
            list.remove(from);
            steps.push(SyncStep::Move { from, to: index });
        } else {
            steps.push(SyncStep::Insert { index });
        }
        list.insert(index, key);
    }
    steps
}

/// 對一份 `Vec` 執行 [`steps`] 的結果；`target` 是要顯示的項目，順序同算步驟時的鍵。
pub fn apply<T: Clone>(list: &mut Vec<T>, steps: &[SyncStep], target: &[T]) {
    for step in steps {
        match *step {
            SyncStep::Remove { index } => {
                list.remove(index);
            }
            SyncStep::Move { from, to } => {
                let item = list.remove(from);
                list.insert(to, item);
            }
            SyncStep::Insert { index } => list.insert(index, target[index].clone()),
        }
    }
}
