//! 清單的狀態：有哪些列、捲到哪裡、建立了哪幾列、鍵盤焦點在哪一列。
//!
//! 只建立看得見的列。有鍵盤焦點的那一列捲出去也留著，它裡面的按鈕才不會失去焦點（WPF 也是這樣）。

use std::ops::Range;
use std::rc::Rc;

use iigy_presenter::collection_sync::SyncStep;
use iigy_presenter::main_window::keyboard::FocusTarget;
use iigy_presenter::run_row_view_model::RunRowView;

use super::{RunListEvent, draw};
use crate::events::{Event, Events};
use crate::row_geometry::{Direction, RowGeometry};
use crate::rows::KeyedRows;
use crate::ui;

/// 看得見的上下各多建立幾列：滾輪轉一格露出來的那一列先準備好，滑鼠下面馬上就有東西。
const OVERSCAN: usize = 1;

/// 主視窗收到系統匣之後還要記得的。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RunListState {
    /// 已經捲過的距離。
    pub offset: f32,
    /// 鍵盤焦點在（或上次在）哪一列。
    pub focused: Option<i64>,
    /// 焦點在清單裡時，是那一列的哪一個；焦點不在清單裡時是 `None`。
    pub target: Option<ui::RowTarget>,
}

/// 一個要建立的列。位置沒變、內容是同一個 `Rc` 時沿用上一次的，那一列就完全不動。
pub(super) struct PlacedRow {
    pub index: usize,
    pub top: f32,
    pub row: Rc<RunRowView>,
}

pub(super) struct ListState {
    events: Events,
    pub rows: Vec<Rc<RunRowView>>,
    pub geometry: RowGeometry,
    /// 已經建立的列，順序同整個清單。
    placed: Vec<Rc<PlacedRow>>,
    pub shown: KeyedRows<i64, PlacedRow, ui::RunRow>,
    pub offset: f32,
    /// 看得到的高度；還沒排版過時是 0。
    viewport: f32,

    pub selected: Option<i64>,
    /// 鍵盤焦點在（或上次在）哪一列。
    pub focused: Option<i64>,
    /// 焦點在清單本身（也就是 `focused` 那一列）。
    pub list_has_focus: bool,
    /// 焦點在哪一列的按鈕或連結上。
    pub focused_target: Option<(i64, ui::RowTarget)>,
    /// 要把焦點放到哪裡；下一次重畫時做。
    pub wanted_focus: Option<ui::RowTarget>,

    /// 滑鼠在哪一列的按鈕或連結上。
    pub pointer_over: Option<i64>,
    /// 左鍵按在一列上：拖曳時選取跟著滑鼠。
    pub dragging: bool,
    /// 看得見的列裡有會轉的圖示。
    pub spinning: bool,
}

impl ListState {
    pub fn new(events: Events) -> Self {
        Self {
            events,
            rows: Vec::new(),
            geometry: RowGeometry::default(),
            placed: Vec::new(),
            shown: KeyedRows::new(),
            offset: 0.0,
            viewport: 0.0,
            selected: None,
            focused: None,
            list_has_focus: false,
            focused_target: None,
            wanted_focus: None,
            pointer_over: None,
            dragging: false,
            spinning: false,
        }
    }

    pub fn send(&self, event: RunListEvent) {
        self.events.send(Event::RunList(event));
    }

    // ── 找列 ────────────────────────────────────────────────────────

    /// 第幾列，沒有時是 -1（`.slint` 檔用）。
    pub fn position(&self, run_id: Option<i64>) -> i32 {
        run_id.and_then(|run_id| self.index_of(run_id)).map_or(-1, super::int)
    }

    fn index_of(&self, run_id: i64) -> Option<usize> {
        self.rows.iter().position(|row| row.run_id == run_id)
    }

    /// `.slint` 檔回報的第幾列。
    pub fn run_id_of(&self, row: i32) -> Option<i64> {
        Some(self.rows.get(usize::try_from(row).ok()?)?.run_id)
    }

    /// 看得到的範圍裡，從上緣往下 `y` 的那一列。
    pub fn run_at(&self, y: f32) -> Option<i64> {
        self.geometry.row_at(self.offset.round() + y).map(|row| self.rows[row].run_id)
    }

    fn visible(&self) -> Range<usize> {
        self.geometry.visible(self.offset, self.viewport)
    }

    // ── 內容與捲動 ──────────────────────────────────────────────────

    /// 換成新的內容。捲過的距離不變（同 WPF），選取與焦點照 run id 走。
    pub fn set_rows(&mut self, rows: &[Rc<RunRowView>]) {
        self.geometry = RowGeometry::new(rows.iter().map(|row| super::row_height(row)));
        self.rows = rows.to_vec();
        self.focused = self.focused.filter(|run_id| self.index_of(*run_id).is_some());
        let still_there = |(run_id, target): &(i64, ui::RowTarget)| {
            self.rows.iter().any(|row| row.run_id == *run_id && super::has_target(row, *target))
        };
        if self.focused_target.is_some_and(|focused| !still_there(&focused)) {
            // 有焦點的按鈕不見了（那一列移除了，或視窗變窄、分支藏起來）：焦點留在清單上，不然按鍵沒有人收。
            self.focused_target = None;
            self.wanted_focus = Some(ui::RowTarget::None);
        }
        self.arrange(self.offset, self.viewport);
    }

    /// 捲到 `offset`、看得到的高度是 `viewport`：建立需要的列。回傳修正過的位置。
    pub fn arrange(&mut self, offset: f32, viewport: f32) -> f32 {
        self.viewport = viewport;
        // 還沒排版過時不知道最多能捲多遠，先記著。
        self.offset = if viewport > 0.0 { self.geometry.clamp(offset, viewport) } else { offset };
        let visible = self.visible();
        let spinning = self.rows[visible.clone()].iter().any(|row| row.icon.spins);

        let end = (visible.end + OVERSCAN).min(self.rows.len());
        let mut wanted: Vec<usize> = (visible.start.saturating_sub(OVERSCAN)..end).collect();
        if let Some(focused) = self.focused.and_then(|run_id| self.index_of(run_id))
            && let Err(place) = wanted.binary_search(&focused)
        {
            wanted.insert(place, focused);
        }
        let placed: Vec<Rc<PlacedRow>> = wanted.into_iter().map(|index| self.place(index)).collect();
        if !super::same(&self.placed, &placed) {
            self.show(placed);
        }

        if self.spinning != spinning {
            self.spinning = spinning;
            self.send(RunListEvent::StateChanged);
        }
        self.offset
    }

    fn place(&self, index: usize) -> Rc<PlacedRow> {
        let (row, top) = (&self.rows[index], self.geometry.top(index));
        // 高度只看內容，內容是同一個 `Rc` 就不會變。
        let same = |placed: &&Rc<PlacedRow>| Rc::ptr_eq(&placed.row, row) && placed.index == index && placed.top == top;
        match self.placed.iter().find(same) {
            Some(placed) => placed.clone(),
            None => Rc::new(PlacedRow { index, top, row: row.clone() }),
        }
    }

    fn show(&mut self, placed: Vec<Rc<PlacedRow>>) {
        let mut keys: Vec<i64> = self.placed.iter().map(|placed| placed.row.run_id).collect();
        let steps = self.shown.update(&placed, |placed| placed.row.run_id, draw);
        self.placed = placed;
        for step in steps {
            // 移除與換位置都會丟掉那一列的元件；換位置的會重新建立，但焦點與滑鼠的狀態不會跟過去。
            let dropped = match step {
                SyncStep::Insert { index } => {
                    keys.insert(index, self.placed[index].row.run_id);
                    continue;
                }
                SyncStep::Remove { index } => keys.remove(index),
                SyncStep::Move { from, to } => {
                    let run_id = keys.remove(from);
                    keys.insert(to, run_id);
                    run_id
                }
            };
            if self.pointer_over == Some(dropped) {
                self.set_pointer_over(None);
            }
            if let Some((_, target)) = self.focused_target.filter(|(run_id, _)| *run_id == dropped) {
                self.wanted_focus = Some(target);
            }
        }
    }

    /// 視窗重新建立時要的東西。
    pub fn snapshot(&self) -> RunListState {
        let target = match self.focused_target {
            Some((_, target)) => Some(target),
            None => self.list_has_focus.then_some(ui::RowTarget::None),
        };
        RunListState { offset: self.offset, focused: self.focused, target }
    }

    /// 在第一次 [`Self::set_rows`] 之前呼叫。
    pub fn restore(&mut self, state: &RunListState) {
        self.offset = state.offset;
        self.focused = state.focused;
        self.wanted_focus = state.target;
        self.focused_target = state.focused.zip(state.target).filter(|(_, target)| *target != ui::RowTarget::None);
    }

    // ── 焦點與選取 ──────────────────────────────────────────────────

    pub fn focus_target(&self) -> Option<FocusTarget> {
        if let Some((run_id, _)) = self.focused_target {
            return Some(FocusTarget::RowButton(run_id));
        }
        self.focused.filter(|_| self.list_has_focus).map(FocusTarget::RunRow)
    }

    /// 焦點移到這一列，捲到整列看得見。
    pub fn focus_row(&mut self, run_id: i64) {
        let Some(row) = self.index_of(run_id) else { return };
        self.focused = Some(run_id);
        if self.focused_target.take().is_some() {
            self.wanted_focus = Some(ui::RowTarget::None);
        }
        let offset = self.geometry.reveal(row, self.offset, self.viewport);
        self.arrange(offset, self.viewport);
    }

    /// 焦點進了一列的按鈕或連結，或離開（`None`）。選取的列不變。
    pub fn target_focused(&mut self, run_id: i64, target: ui::RowTarget) {
        if target != ui::RowTarget::None {
            self.focused_target = Some((run_id, target));
            if self.focused.replace(run_id) != Some(run_id) {
                self.send(RunListEvent::StateChanged);
            }
        } else if self.focused_target.is_some_and(|(focused, _)| focused == run_id) {
            self.focused_target = None;
        }
    }

    /// 按鍵之後焦點要到哪一列。先捲回有焦點的那一列，再從那裡走（同 WPF）；Page Up／Page Down 會順便捲一頁。
    pub fn step(&mut self, step: ui::ListStep) -> Option<i64> {
        let last = self.rows.len().checked_sub(1)?;
        let current = match (step, self.focused.and_then(|run_id| self.index_of(run_id))) {
            (ui::ListStep::First, _) => return Some(self.rows[0].run_id),
            (ui::ListStep::Last, _) => return Some(self.rows[last].run_id),
            (_, Some(row)) => row,
            // 第一次走進清單，或有焦點的那一列不見了：選取的那一列，沒有的話是整列看得到的第一列。
            (_, None) => {
                let selected = self.selected.and_then(|run_id| self.index_of(run_id));
                let first = self.geometry.edge(Direction::Up, self.offset, self.viewport).min(last);
                return Some(self.rows[selected.unwrap_or(first)].run_id);
            }
        };
        let offset = self.geometry.reveal(current, self.offset, self.viewport);
        let (row, offset) = match step {
            ui::ListStep::Next => ((current + 1).min(last), offset),
            ui::ListStep::Previous => (current.saturating_sub(1), offset),
            ui::ListStep::PageUp => self.geometry.page(current, Direction::Up, offset, self.viewport),
            ui::ListStep::PageDown => self.geometry.page(current, Direction::Down, offset, self.viewport),
            ui::ListStep::Stay | ui::ListStep::First | ui::ListStep::Last => (current, offset),
        };
        self.arrange(offset, self.viewport);
        Some(self.rows[row].run_id)
    }

    /// 按住左鍵拖到 `y`：那裡的列；超出上下緣時是再過去的一列。
    pub fn drag_target(&self, y: f32) -> Option<i64> {
        if !self.dragging {
            return None;
        }
        let visible = self.visible();
        let row = if y < 0.0 {
            // 最上面那一列只露出一部分時先到它。
            let hidden = self.geometry.top(visible.start) < self.offset;
            if hidden { visible.start } else { visible.start.saturating_sub(1) }
        } else if y >= self.viewport {
            let end = visible.end.checked_sub(1)?;
            let hidden = self.geometry.bottom(end) > self.offset + self.viewport;
            if hidden { end } else { (end + 1).min(self.rows.len() - 1) }
        } else {
            self.geometry.row_at(self.offset.round() + y)?
        };
        Some(self.rows.get(row)?.run_id).filter(|run_id| self.focused != Some(*run_id))
    }

    pub fn set_pointer_over(&mut self, run_id: Option<i64>) {
        let was_over = self.pointer_over.is_some();
        self.pointer_over = run_id;
        if was_over != run_id.is_some() {
            self.send(RunListEvent::PointerOverButtonChanged);
        }
    }
}
