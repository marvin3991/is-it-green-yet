//! 清單的狀態：有哪些列、捲到哪裡、建立了哪幾列、鍵盤焦點在哪一列。
//!
//! 只建立看得見的列。有鍵盤焦點的那一列捲出去也留著，它裡面的按鈕才不會失去焦點（WPF 也是這樣）。

use std::collections::HashMap;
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
    /// 看得到的第一列；停在最上面時是 `None`，再打開時才看得到收起來期間的新的列。
    pub first: Option<FirstRow>,
    /// 鍵盤焦點在（或上次在）哪一列。
    pub focused: Option<i64>,
    /// 焦點在清單裡時，是那一列的哪一個；焦點不在清單裡時是 `None`。
    pub target: Option<ui::RowTarget>,
}

/// 捲到哪裡。用列記，不用距離：收起來期間上面可能多了列。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FirstRow {
    pub run_id: i64,
    /// 第幾列：那一筆不見了時，用接手這個位置的列。
    pub index: usize,
    /// 它上面被捲掉多少。
    pub hidden: f32,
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
    /// 視窗重新建立時要回到的地方；等到有列才用得到。
    pub returning_to: Option<RunListState>,

    pub selected: Option<i64>,
    /// 鍵盤焦點在（或上次在）哪一列。
    pub focused: Option<i64>,
    /// 有焦點的那一列不見了時，它原本是第幾列：方向鍵從那裡接著走。
    resume_at: usize,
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
            returning_to: None,
            selected: None,
            focused: None,
            resume_at: 0,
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

    /// 換成新的內容；看得到的列留在原本的地方，選取、焦點都照 run id 走。
    pub fn set_rows(&mut self, rows: &[Rc<RunRowView>]) {
        let geometry = RowGeometry::new(rows.iter().map(|row| super::row_height(row)));
        let index: HashMap<i64, usize> = rows.iter().enumerate().map(|(index, row)| (row.run_id, index)).collect();
        let offset = match self.returning_to {
            // 剛打開、還沒有列：先不要用掉。
            None | Some(_) if rows.is_empty() => 0.0,
            None => self.offset + self.shift(&geometry, &index),
            Some(state) => {
                self.returning_to = None;
                self.focused = state.focused;
                self.wanted_focus = state.target;
                self.focused_target =
                    state.focused.zip(state.target).filter(|(_, target)| *target != ui::RowTarget::None);
                state.first.map_or(0.0, |first| {
                    let row = index.get(&first.run_id).copied().unwrap_or(first.index.min(rows.len() - 1));
                    geometry.top(row) + first.hidden
                })
            }
        };
        if let Some(focused) = self.focused.filter(|run_id| !index.contains_key(run_id)) {
            self.resume_at = self.index_of(focused).unwrap_or_default();
            self.focused = None;
        }
        let still_there = |(run_id, target): &(i64, ui::RowTarget)| {
            index.get(run_id).is_some_and(|row| super::has_target(&rows[*row], *target))
        };
        if self.focused_target.take_if(|focused| !still_there(focused)).is_some() {
            // 有焦點的按鈕不見了（那一列移除了，或視窗變窄、分支藏起來）：焦點留在清單上，不然按鍵沒有人收。
            self.wanted_focus = Some(ui::RowTarget::None);
        }
        self.geometry = geometry;
        self.rows = rows.to_vec();
        self.arrange(offset, self.viewport);
    }

    /// 上面多了、少了列或列高變了時，要跟著捲多少，看得到的第一列才不會動。停在最上面時不跟：新的列要看得到。
    fn shift(&self, geometry: &RowGeometry, index: &HashMap<i64, usize>) -> f32 {
        /// 還沒排版過也找得到位置上的那一列。
        const AT_LEAST: f32 = 1.0;
        if self.offset <= 0.0 {
            return 0.0;
        }
        let visible = self.geometry.visible(self.offset, self.viewport.max(AT_LEAST));
        // 還在的列原本與現在的位置。
        let kept: Vec<(usize, usize)> =
            (0..self.rows.len()).filter_map(|old| Some((old, *index.get(&self.rows[old].run_id)?))).collect();
        // 看得到的第一列重跑、跳到最上面時，不能跟著它跑：原本在它前面（或後面）的列，過半數都跑到另一邊了。
        let jumped = |old: usize, new: usize| {
            [true, false].into_iter().any(|before| {
                let side = kept.iter().filter(|(other, _)| if before { *other < old } else { *other > old });
                let (crossed, all) = side
                    .fold((0, 0), |(crossed, all), (_, now)| (crossed + usize::from((*now < new) != before), all + 1));
                2 * crossed > all
            })
        };
        let mut on_screen = kept.iter().filter(|(old, _)| visible.contains(old));
        let anchor = on_screen.clone().find(|(old, new)| !jumped(*old, *new)).or(on_screen.next());
        anchor.map_or(0.0, |(old, new)| geometry.top(*new) - self.geometry.top(*old))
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
        let first = self.visible().next().filter(|_| self.offset > 0.0).map(|index| FirstRow {
            run_id: self.rows[index].run_id,
            index,
            hidden: self.offset - self.geometry.top(index),
        });
        RunListState { first, focused: self.focused, target }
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

    /// 按鍵之後焦點要到哪一列；Page Up／Page Down 會順便捲一頁。
    pub fn step(&mut self, step: ui::ListStep) -> Option<i64> {
        let last = self.rows.len().checked_sub(1)?;
        let current = self.focused.and_then(|run_id| self.index_of(run_id));
        let row = match (step, current) {
            (ui::ListStep::First, _) => 0,
            (ui::ListStep::Last, _) => last,
            (ui::ListStep::Stay, Some(row)) => row,
            // 第一次走進清單：選取的那一列，沒有的話是看得到的第一列。
            (ui::ListStep::Stay, None) => {
                self.selected.and_then(|run_id| self.index_of(run_id)).unwrap_or(self.visible().start.min(last))
            }
            (ui::ListStep::Next, Some(row)) => (row + 1).min(last),
            (ui::ListStep::Next, None) => self.resume_at.min(last),
            (ui::ListStep::Previous, Some(row)) => row.saturating_sub(1),
            (ui::ListStep::Previous, None) => self.resume_at.min(last + 1).saturating_sub(1),
            (ui::ListStep::PageUp | ui::ListStep::PageDown, _) => {
                let direction = if step == ui::ListStep::PageUp { Direction::Up } else { Direction::Down };
                let row = current.unwrap_or(self.resume_at.min(last));
                let (row, offset) = self.geometry.page(row, direction, self.offset, self.viewport);
                self.arrange(offset, self.viewport);
                row
            }
        };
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
