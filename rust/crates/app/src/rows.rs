//! 清單的資料：把畫面邏輯給的列（`Rc<…>`）放進 Slint 的模型，沒變的列完全不碰。
//!
//! Slint 以「第幾列」認列：插入與刪除有通知的話，後面的列只是移位，上面的焦點、滑過的狀態都留著。
//! 整份換掉（`set_vec`）就會全部重建，焦點與提示都不見，所以只在語意上真的是另一份清單時才用。

use std::hash::Hash;
use std::rc::Rc;

use iigy_presenter::collection_sync::{self, SyncStep};
use slint::{Model, ModelRc, VecModel};

/// `K` 是列的鍵（run id、repo id），`V` 是畫面邏輯的一列，`R` 是 `.slint` 檔裡的一列。
pub struct KeyedRows<K, V, R> {
    model: Rc<VecModel<R>>,
    shown: Vec<(K, Rc<V>)>,
}

impl<K: Copy + Eq + Hash, V, R: Clone + 'static> KeyedRows<K, V, R> {
    pub fn new() -> Self {
        Self { model: Rc::default(), shown: Vec::new() }
    }

    /// 設給 `.slint` 檔的屬性，只要設一次。
    pub fn model(&self) -> ModelRc<R> {
        self.model.clone().into()
    }

    /// 換成 `rows`。`draw` 只對新的與內容變了（不是同一個 `Rc`）的列呼叫。
    /// 回傳做了哪些移除、移動與插入，要調整捲動位置時用；空的表示順序沒變。
    pub fn update(&mut self, rows: &[Rc<V>], key: impl Fn(&V) -> K, draw: impl Fn(&V) -> R) -> Vec<SyncStep> {
        let current: Vec<K> = self.shown.iter().map(|(key, _)| *key).collect();
        let target: Vec<K> = rows.iter().map(|row| key(row)).collect();
        let steps = if current == target { Vec::new() } else { collection_sync::steps(&current, &target) };
        for step in &steps {
            match *step {
                SyncStep::Remove { index } => {
                    self.shown.remove(index);
                    self.model.remove(index);
                }
                SyncStep::Move { from, to } => {
                    let row = self.shown.remove(from);
                    self.shown.insert(to, row);
                    let drawn = self.model.remove(from);
                    self.model.insert(to, drawn);
                }
                SyncStep::Insert { index } => {
                    self.shown.insert(index, (target[index], rows[index].clone()));
                    self.model.insert(index, draw(&rows[index]));
                }
            }
        }
        for (index, row) in rows.iter().enumerate() {
            if !Rc::ptr_eq(&self.shown[index].1, row) {
                self.shown[index].1 = row.clone();
                self.model.set_row_data(index, draw(row));
            }
        }
        steps
    }

    pub fn len(&self) -> usize {
        self.shown.len()
    }

    pub fn is_empty(&self) -> bool {
        self.shown.is_empty()
    }

    /// 第 `index` 列；`.slint` 檔回報的位置是 `i32`，-1（沒有）與過時的位置都是 `None`。
    pub fn at(&self, index: i32) -> Option<(K, &Rc<V>)> {
        let (key, row) = self.shown.get(usize::try_from(index).ok()?)?;
        Some((*key, row))
    }

    /// 在第幾列，沒有時是 -1（`.slint` 檔用）。
    pub fn position(&self, key: Option<K>) -> i32 {
        let position = key.and_then(|key| self.shown.iter().position(|(shown, _)| *shown == key));
        position.and_then(|index| i32::try_from(index).ok()).unwrap_or(-1)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Rc<V>> {
        self.shown.iter().map(|(_, row)| row)
    }
}

impl<K: Copy + Eq + Hash, V, R: Clone + 'static> Default for KeyedRows<K, V, R> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    type Row = (i64, &'static str);

    fn drawn(rows: &KeyedRows<i64, Row, String>) -> Vec<String> {
        rows.model.iter().collect()
    }

    #[test]
    fn 只重畫新的與變了的列() {
        let calls = RefCell::new(Vec::new());
        let draw = |row: &Row| {
            calls.borrow_mut().push(row.0);
            row.1.to_owned()
        };
        let [a, b, c] = [(1, "a"), (2, "b"), (3, "c")].map(Rc::new);
        let mut rows = KeyedRows::new();
        rows.update(&[a.clone(), b.clone()], |row| row.0, draw);
        assert_eq!((drawn(&rows), calls.take()), (vec!["a".to_owned(), "b".to_owned()], vec![1, 2]));

        // 一樣的 Rc：什麼都不做。
        assert_eq!(rows.update(&[a.clone(), b.clone()], |row| row.0, draw), []);
        assert_eq!(calls.take(), [0_i64; 0]);

        // 新的在最前面，b 換了內容。
        let changed = Rc::new((2, "b2"));
        let steps = rows.update(&[c.clone(), a.clone(), changed], |row| row.0, draw);
        assert_eq!(steps, [SyncStep::Insert { index: 0 }]);
        assert_eq!((drawn(&rows), calls.take()), (vec!["c".to_owned(), "a".to_owned(), "b2".to_owned()], vec![3, 2]));

        // 換順序、移除：不必重畫。
        rows.update(&[a.clone(), c.clone()], |row| row.0, draw);
        assert_eq!((drawn(&rows), calls.take()), (vec!["a".to_owned(), "c".to_owned()], vec![]));
        assert_eq!((rows.position(Some(3)), rows.position(Some(2)), rows.position(None)), (1, -1, -1));
        assert_eq!(rows.at(1).map(|(key, _)| key), Some(3));
        assert!(rows.at(-1).is_none() && rows.at(2).is_none());
    }
}
