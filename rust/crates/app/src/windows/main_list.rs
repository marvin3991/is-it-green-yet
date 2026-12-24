//! 主視窗的 run 清單與 run 選單（ui/main/list.slint）。也是其他視窗模組的範本：`view()` 怎麼變成畫面、沒變的列怎麼不動、
//! 事件怎麼回來。
//!
//! 每一列的高度這裡都算得出來（[`second_line`]），所以哪些列看得見、捲到哪裡都由這裡決定（[`state`]），`.slint` 檔照著畫。
//! 捲動時要馬上知道露出了哪些列，不能等事件輪到，所以狀態放在 `Rc<RefCell<…>>` 給 callback 直接用；借用只在一個函式裡，
//! 中間不會跑訊息迴圈，也不會叫到別人的程式。其他的 callback 一樣只排事件，見 [`crate::events`]。

mod state;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use iigy_presenter::app_host::AppHost;
use iigy_presenter::main_window::keyboard::FocusTarget;
use iigy_presenter::main_window::list_width::ListMetrics;
use iigy_presenter::main_window::run_menu::{RunCommand, RunMenuEntry, RunMenuView};
use iigy_presenter::main_window::view::MainView;
use iigy_presenter::main_window::{MainEffect, MainWindow, RowPart};
use iigy_presenter::run_row_view_model::RunRowView;
use iigy_presenter::run_row_view_model::status_icon::{StatusGlyph, StatusIconView, StatusRing, StatusTone};
use slint::private_unstable_api::re_exports::{ItemWeak, WindowInner};
use slint::{ComponentHandle, Global, ModelRc, SharedString, VecModel};

use crate::app::App;
use crate::events::{Event, Events};
use crate::ui;

pub use state::RunListState;
use state::{ListState, PlacedRow};

/// 使用者在清單裡做的事。發生的當下就換成 run id：排隊期間列的位置可能變了。
#[derive(Debug)]
pub enum RunListEvent {
    /// 按下、或報讀軟體選了這一列：選取，焦點也在這一列。`takes_focus` 時還要把鍵盤焦點放到清單上。
    RowChosen {
        run_id: i64,
        takes_focus: bool,
    },
    /// 按住左鍵拖到這個高度（看得到的範圍的上緣是 0，可能在範圍外）。
    Dragged {
        y: f32,
    },
    /// 方向鍵、Page、Home、End；`Stay` 是用 Tab 走進來，或按空白鍵。
    Stepped(ui::ListStep),
    LinkClicked {
        run_id: i64,
        part: RowPart,
    },
    /// 右鍵或 ⋯。
    MenuRequested {
        run_id: i64,
        anchor: MenuAnchor,
    },
    /// 選單的第幾項。
    MenuItemChosen(i32),
    MenuDismissed,
    /// 滑鼠進出列上的按鈕或連結。處理時才看現在在不在上面：從一顆直接滑到另一顆時，中間不算離開過。
    PointerOverButtonChanged,
    /// 清單自己的狀態變了（看得見的列裡有沒有會轉的圖示、焦點在哪一列）：只為了重算一次畫面。
    StateChanged,
    /// 清單的尺寸變了（第一次排版、調整視窗、捲軸出現或消失）。
    MetricsChanged(ListMetrics),
}

/// run 選單開在哪裡，座標是視窗裡的。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MenuAnchor {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// 開在這個範圍的正中間，不是下面。
    pub centered: bool,
}

/// 上一次畫的內容。
pub struct RunList {
    state: Rc<RefCell<ListState>>,
    texts: Option<ListTexts>,
    menu: Option<RunMenuView>,
    /// 剛剛的右鍵或 ⋯ 要開在哪裡；沒有的話選單是用鍵盤打開的。
    menu_anchor: Option<MenuAnchor>,
    /// 選單關掉之後，焦點還給有焦點的那一列的哪一個。
    focus_after_menu: ui::RowTarget,
}

/// 只在換語言時變的文字。
#[derive(Clone, Copy, PartialEq)]
struct ListTexts {
    accessible_name: &'static str,
    more_actions: &'static str,
    watched: &'static str,
}

impl RunList {
    /// 接上模型與 callback；`.slint` 檔的 global 每個視窗一份，只要設一次。
    pub fn connect(ui: &ui::MainWindow, events: &Events) -> Self {
        let state = Rc::new(RefCell::new(ListState::new(events.clone())));
        let data = ui::RunListData::get(ui);
        data.set_rows(state.borrow().shown.model());

        let list = state.clone();
        data.on_arrange(move |offset, viewport| list.borrow_mut().arrange(offset, viewport));
        let resized = events.clone();
        data.on_metrics_changed(move |viewport, list, bar_visible, bar, insets| {
            resized.send(Event::RunList(RunListEvent::MetricsChanged(ListMetrics {
                viewport_width: viewport.into(),
                scroll_bar_visible: bar_visible,
                scroll_bar_width: bar.into(),
                list_width: list.into(),
                row_insets: insets.into(),
            })));
        });
        connect_pointer(&data, &state);
        connect_keyboard(ui, &data, &state);
        data.set_connected(true);
        Self { state, texts: None, menu: None, menu_anchor: None, focus_after_menu: ui::RowTarget::None }
    }

    pub fn refresh(&mut self, ui: &ui::MainWindow, view: &MainView) {
        let data = ui::RunListData::get(ui);
        let list = &view.run_list;
        let texts = ListTexts {
            accessible_name: list.accessible_name,
            more_actions: list.more_actions_label,
            watched: list.watched_tooltip,
        };
        if self.texts != Some(texts) {
            self.texts = Some(texts);
            data.set_accessible_name(texts.accessible_name.into());
            data.set_more_label(texts.more_actions.into());
            data.set_watched_tip(texts.watched.into());
        }

        let mut state = self.state.borrow_mut();
        // 同一個 `Rc` 就是沒變：不重算、不通知，那一列上的焦點與提示都留著。
        if !same(&state.rows, &list.rows) {
            state.set_rows(&list.rows);
            data.set_row_count(int(state.rows.len()));
            data.set_content_height(state.geometry.total());
            data.set_widest_time(widest_time(&state.rows).into());
        }
        state.selected = list.selected_run_id;
        data.set_offset(state.offset);
        // 選取與焦點用 run id 記，列的位置會變，所以每次都換算。
        data.set_selected(state.position(state.selected));
        data.set_focused_row(state.position(state.focused));
        if let Some(target) = state.wanted_focus.take() {
            request_focus(&data, target);
        }
        drop(state);
        self.refresh_menu(&data, view.run_menu.as_ref());
    }

    fn refresh_menu(&mut self, data: &ui::RunListData, menu: Option<&RunMenuView>) {
        if self.menu.as_ref() == menu {
            return;
        }
        let was_open = self.menu.is_some();
        self.menu = menu.cloned();
        let Some(menu) = menu else {
            data.set_menu_open(false);
            // 選單拿走的焦點，還給打開之前的地方。
            return request_focus(data, self.focus_after_menu);
        };
        // 開著的期間內容跟著快照更新，位置不變。
        let entries: Vec<ui::MenuEntry> = menu.entries.iter().map(menu_entry).collect();
        data.set_menu(ModelRc::new(VecModel::from(entries)));
        data.set_menu_has_check_column(menu.has_check_column);
        if was_open {
            return;
        }
        let state = self.state.borrow();
        self.focus_after_menu = state.focused_target.map_or(ui::RowTarget::None, |(_, target)| target);
        let anchor = self.menu_anchor.take().unwrap_or_else(|| keyboard_anchor(data, &state));
        data.set_menu_x(anchor.x);
        data.set_menu_y(anchor.y);
        data.set_menu_width(anchor.width);
        data.set_menu_height(anchor.height);
        data.set_menu_centered(anchor.centered);
        data.set_menu_open(true);
    }

    /// 有沒有看得見、會轉的圖示。
    pub fn has_spinning_row(&self) -> bool {
        self.state.borrow().spinning
    }

    /// 第 `row` 列的 run id。
    pub fn run_at(&self, row: usize) -> Option<i64> {
        self.state.borrow().rows.get(row).map(|row| row.run_id)
    }

    /// 焦點在哪一列（或它的按鈕上）；不在清單裡時是 `None`。
    pub fn focus_target(&self, _: &ui::MainWindow) -> Option<FocusTarget> {
        self.state.borrow().focus_target()
    }

    pub fn state(&self, _: &ui::MainWindow) -> RunListState {
        let mut state = self.state.borrow().snapshot();
        if self.menu.is_some() {
            state.target = Some(self.focus_after_menu);
        }
        state
    }

    /// 在第一次 [`Self::refresh`] 之前呼叫。
    pub fn restore(&self, _: &ui::MainWindow, state: &RunListState) {
        self.state.borrow_mut().restore(state);
    }

    /// 選單的第 `index` 項；分隔線沒有。
    fn command_at(&self, index: i32) -> Option<RunCommand> {
        match self.menu.as_ref()?.entries.get(usize::try_from(index).ok()?)? {
            RunMenuEntry::Item(item) => Some(item.command),
            RunMenuEntry::Separator => None,
        }
    }
}

/// 把焦點放到清單（`None`），或有焦點的那一列的按鈕上。
fn request_focus(data: &ui::RunListData, target: ui::RowTarget) {
    data.set_focus_target(target);
    data.set_focus_wanted(true);
}

/// 用鍵盤打開的選單，在有焦點的那一列正中間。
fn keyboard_anchor(data: &ui::RunListData, state: &ListState) -> MenuAnchor {
    let row = usize::try_from(state.position(state.focused)).ok();
    let (top, height) = row.map_or((0.0, data.get_view_height()), |row| {
        (state.geometry.top(row) - state.offset, state.geometry.bottom(row) - state.geometry.top(row))
    });
    let (x, y) = (data.get_view_x(), data.get_view_y() + top);
    MenuAnchor { x, y, width: data.get_view_width(), height, centered: true }
}

// ── 畫面的 callback ─────────────────────────────────────────────────────

fn connect_pointer(data: &ui::RunListData, state: &Rc<RefCell<ListState>>) {
    let list = state.clone();
    data.on_pressed(move |y| {
        let mut list = list.borrow_mut();
        let run_id = list.run_at(y);
        list.dragging = run_id.is_some();
        if let Some(run_id) = run_id {
            list.send(RunListEvent::RowChosen { run_id, takes_focus: false });
        }
        list.dragging
    });
    let list = state.clone();
    data.on_dragged(move |y| list.borrow().send(RunListEvent::Dragged { y }));
    let list = state.clone();
    data.on_context_menu(move |y, left, top| {
        let list = list.borrow();
        if let Some(run_id) = list.run_at(y) {
            list.send(RunListEvent::MenuRequested { run_id, anchor: at_pointer(left, top) });
        }
    });

    let list = state.clone();
    data.on_target_clicked(move |row, target, x, y, width, height| {
        let list = list.borrow();
        let Some(run_id) = list.run_id_of(row) else { return };
        let link = |part| RunListEvent::LinkClicked { run_id, part };
        list.send(match target {
            ui::RowTarget::Repo => link(RowPart::Repo),
            ui::RowTarget::Trigger => link(RowPart::Trigger),
            ui::RowTarget::Branch => link(RowPart::Branch),
            ui::RowTarget::More => {
                RunListEvent::MenuRequested { run_id, anchor: MenuAnchor { x, y, width, height, centered: false } }
            }
            ui::RowTarget::None => return,
        });
    });
    let list = state.clone();
    data.on_target_secondary(move |row, left, top| {
        let list = list.borrow();
        if let Some(run_id) = list.run_id_of(row) {
            // 按鈕與連結不收右鍵：等於在那一列上按右鍵。
            list.send(RunListEvent::RowChosen { run_id, takes_focus: false });
            list.send(RunListEvent::MenuRequested { run_id, anchor: at_pointer(left, top) });
        }
    });
    let list = state.clone();
    data.on_pointer_over_target(move |row, over| {
        let mut list = list.borrow_mut();
        let run_id = list.run_id_of(row);
        // 從一列的按鈕直接滑到另一列的：「進入」可能比「離開」先到，所以只收自己的。
        if over {
            list.set_pointer_over(run_id);
        } else if list.pointer_over == run_id {
            list.set_pointer_over(None);
        }
    });

    let list = state.clone();
    data.on_menu_chosen(move |index| list.borrow().send(RunListEvent::MenuItemChosen(index)));
    let list = state.clone();
    data.on_menu_dismissed(move || list.borrow().send(RunListEvent::MenuDismissed));
}

fn connect_keyboard(ui: &ui::MainWindow, data: &ui::RunListData, state: &Rc<RefCell<ListState>>) {
    let (list_focus, target_focus) = (FocusMemory::new(ui), FocusMemory::new(ui));
    let list = state.clone();
    data.on_stepped(move |step| list.borrow().send(RunListEvent::Stepped(step)));
    let list = state.clone();
    data.on_row_chosen(move |row, takes_focus| {
        let list = list.borrow();
        if let Some(run_id) = list.run_id_of(row) {
            list.send(RunListEvent::RowChosen { run_id, takes_focus });
        }
    });
    let list = state.clone();
    data.on_list_focused(move |focused| {
        if list_focus.changed(focused) {
            list.borrow_mut().list_has_focus = focused;
        }
    });
    let list = state.clone();
    data.on_target_focused(move |row, target| {
        if !target_focus.changed(target != ui::RowTarget::None) {
            return;
        }
        let mut list = list.borrow_mut();
        if let Some(run_id) = list.run_id_of(row) {
            list.target_focused(run_id, target);
        }
    });
}

/// 分得出「焦點移走了」和「切到別的視窗」：兩種 Slint 都說失去焦點，但切回來時焦點還在原地。
/// 不分的話，不是用中的時候收到系統匣，再打開就沒有焦點了。
struct FocusMemory {
    ui: slint::Weak<ui::MainWindow>,
    /// 上次得到焦點的元件。
    item: Cell<ItemWeak>,
}

impl FocusMemory {
    fn new(ui: &ui::MainWindow) -> Self {
        Self { ui: ui.as_weak(), item: Cell::default() }
    }

    /// 元件說它得到或失去焦點；回 `false` 時不算數。
    fn changed(&self, focused: bool) -> bool {
        let Some(ui) = self.ui.upgrade() else { return false };
        // 不管是不是用中的視窗，Slint 都記著焦點在誰身上。
        let current = WindowInner::from_pub(ui.window()).focus_item.borrow().clone();
        let last = self.item.take();
        let still_here = last.upgrade().is_some_and(|item| current.upgrade() == Some(item));
        self.item.set(if focused { current } else { last });
        focused || !still_here
    }
}

/// 選單開在滑鼠的位置。
fn at_pointer(x: f32, y: f32) -> MenuAnchor {
    MenuAnchor { x, y, ..MenuAnchor::default() }
}

// ── 內容換成 `.slint` 檔的型別 ──────────────────────────────────────────

/// 兩份清單是不是完全一樣：每一項都是同一個 `Rc`。
fn same<T>(left: &[Rc<T>], right: &[Rc<T>]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(left, right)| Rc::ptr_eq(left, right))
}

fn int(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// 這一列現在有沒有這個可以點的東西。
fn has_target(row: &RunRowView, target: ui::RowTarget) -> bool {
    match target {
        ui::RowTarget::Trigger => row.trigger_link.is_some(),
        ui::RowTarget::Branch => row.show_branch_chip && row.branch_link.is_some(),
        ui::RowTarget::None | ui::RowTarget::Repo | ui::RowTarget::More => true,
    }
}

/// 第二行多高（C# 版的圖量出來的）。`.slint` 檔用它算那一行的東西放在哪裡。
fn second_line(row: &RunRowView) -> f32 {
    /// 分支或「第 N 次嘗試」：28，上面留 2。
    const WITH_CHIP: f32 = 30.0;
    /// 時間 14、間距 6、進度條 4。
    const WITH_PROGRESS: f32 = 24.0;
    /// 時間細節藏起來時，第一行右邊沒有東西，WPF 的 `Grid` 把 ⋯ 的一部分高度算進這一行。
    const WITHOUT_START: f32 = 21.0;
    /// 鈴鐺 16，上面留 2。
    const WITH_BELL: f32 = 18.0;
    /// 文字 14，上面留 2。
    const TEXT_ONLY: f32 = 16.0;
    if row.show_branch_chip || !row.attempt_text.is_empty() {
        WITH_CHIP
    } else if row.show_progress {
        WITH_PROGRESS
    } else if !row.show_start_time {
        WITHOUT_START
    } else if row.is_watched {
        WITH_BELL
    } else {
        TEXT_ONLY
    }
}

fn row_height(row: &RunRowView) -> f32 {
    /// 上下的內距與框線各 9，第一行 17。
    const REST: f32 = 35.0;
    REST + second_line(row)
}

/// 時間欄最寬的那段文字。實際多寬由 Slint 量；這裡只要比出哪一段最寬，中文字當成英文與數字的兩倍（實際是 1.82 倍）。
fn widest_time(rows: &[Rc<RunRowView>]) -> &str {
    fn width(text: &str) -> usize {
        text.chars().map(|character| if character < '\u{2E80}' { 1 } else { 2 }).sum()
    }
    let texts = rows.iter().flat_map(|row| {
        let start = row.show_start_time.then_some(row.start_text.as_str());
        start.into_iter().chain([row.duration_text.as_str()])
    });
    texts.max_by_key(|text| width(text)).unwrap_or_default()
}

fn draw(placed: &PlacedRow) -> ui::RunRow {
    let row = &placed.row;
    let icon = icon_of(row.icon);
    let text = |text: &Option<String>| SharedString::from(text.as_deref().unwrap_or_default());
    // 沒有自己的提示時用整行的。
    let or_meta = |tooltip: &Option<String>| text(if tooltip.is_some() { tooltip } else { &row.meta_tooltip });
    ui::RunRow {
        index: int(placed.index),
        top: placed.top,
        height: row_height(row),
        second_line: second_line(row),
        name: (&row.automation_name).into(),
        glyph: icon.glyph,
        tone: icon.tone,
        filled: icon.filled,
        arc: icon.arc,
        spins: icon.spins,
        state_label: row.state.label.as_ref().into(),
        title: (&row.title).into(),
        title_tip: text(&row.title_tooltip),
        repo: (&row.repo_name).into(),
        repo_tip: (&row.repo_full_name).into(),
        middle: format!("{}{}", row.workflow_segment, row.trigger_separator).into(),
        trigger: (&row.trigger_text).into(),
        trigger_is_link: row.trigger_link.is_some(),
        trigger_tip: or_meta(&row.trigger_tooltip),
        actor: (&row.actor_segment).into(),
        actor_tip: or_meta(&row.actor_tooltip),
        meta_tip: text(&row.meta_tooltip),
        attempt: (&row.attempt_text).into(),
        branch: (&row.branch_text).into(),
        show_branch: row.show_branch_chip,
        branch_enabled: row.branch_link.is_some(),
        watched: row.is_watched,
        start: (&row.start_text).into(),
        start_tip: (&row.start_tooltip).into(),
        show_start: row.show_start_time,
        duration: (&row.duration_text).into(),
        duration_tip: text(&row.duration_tooltip),
        show_progress: row.show_progress,
        percent: row.progress_percent as f32,
        overrun: row.progress_overrun,
    }
}

fn menu_entry(entry: &RunMenuEntry) -> ui::MenuEntry {
    match entry {
        RunMenuEntry::Separator => ui::MenuEntry { separator: true, ..Default::default() },
        RunMenuEntry::Item(item) => ui::MenuEntry {
            text: item.text.into(),
            accessible_name: item.accessible_name.into(),
            enabled: item.enabled,
            checked: item.checked,
            tip: item.disabled_reason.as_deref().unwrap_or_default().into(),
            ..Default::default()
        },
    }
}

/// 狀態圖示的 `.slint` 屬性。
struct Icon {
    glyph: ui::StatusGlyph,
    tone: ui::StatusTone,
    filled: bool,
    arc: bool,
    spins: bool,
}

fn icon_of(icon: StatusIconView) -> Icon {
    Icon {
        glyph: match icon.glyph {
            None => ui::StatusGlyph::None,
            Some(StatusGlyph::Check) => ui::StatusGlyph::Check,
            Some(StatusGlyph::Cross) => ui::StatusGlyph::Cross,
            Some(StatusGlyph::ClockHands) => ui::StatusGlyph::ClockHands,
            Some(StatusGlyph::Slash) => ui::StatusGlyph::Slash,
            Some(StatusGlyph::Dash) => ui::StatusGlyph::Dash,
            Some(StatusGlyph::Question) => ui::StatusGlyph::Question,
            Some(StatusGlyph::CenterDot) => ui::StatusGlyph::CenterDot,
        },
        tone: match icon.tone {
            StatusTone::Success => ui::StatusTone::Success,
            StatusTone::Failure => ui::StatusTone::Failure,
            StatusTone::Warning => ui::StatusTone::Warning,
            StatusTone::Muted => ui::StatusTone::Muted,
        },
        filled: icon.filled,
        arc: icon.ring == StatusRing::Arc,
        spins: icon.spins,
    }
}

// ── 處理 ────────────────────────────────────────────────────────────────

impl RunList {
    /// 交給主視窗的畫面邏輯；回傳它要 App 做的事。
    #[must_use]
    pub fn handle(&mut self, event: RunListEvent, logic: &mut MainWindow, host: &AppHost) -> Option<MainEffect> {
        // 不可以在 `match` 的條件裡借用：整個 `match` 期間都還借著。
        let chosen = match event {
            RunListEvent::RowChosen { run_id, takes_focus } => {
                if takes_focus {
                    self.state.borrow_mut().wanted_focus = Some(ui::RowTarget::None);
                }
                Some(run_id)
            }
            RunListEvent::Dragged { y } => self.state.borrow().drag_target(y),
            RunListEvent::Stepped(step) => self.state.borrow_mut().step(step),
            RunListEvent::LinkClicked { run_id, part } => return logic.open_row_link(host, run_id, part),
            RunListEvent::MenuRequested { run_id, anchor } => {
                if logic.open_run_menu(run_id) {
                    self.menu_anchor = Some(anchor);
                    self.state.borrow_mut().focused = Some(run_id);
                }
                None
            }
            RunListEvent::MenuItemChosen(index) => {
                let effect = self.command_at(index).and_then(|command| logic.run_command(host, command));
                logic.close_run_menu();
                return effect;
            }
            RunListEvent::MenuDismissed => {
                logic.close_run_menu();
                None
            }
            RunListEvent::PointerOverButtonChanged => {
                logic.set_pointer_over_row_button(self.state.borrow().pointer_over.is_some());
                None
            }
            RunListEvent::MetricsChanged(metrics) => {
                logic.set_list_metrics(&metrics);
                None
            }
            RunListEvent::StateChanged => None,
        };
        if let Some(run_id) = chosen {
            // 焦點移到哪一列就選取哪一列（單選）。
            self.state.borrow_mut().focus_row(run_id);
            logic.select_run(run_id);
        }
        None
    }
}

impl App {
    pub(crate) fn on_run_list(&mut self, event: RunListEvent) {
        let Some(main) = &mut self.ui.main else { return };
        let Some(window) = &mut main.window else { return };
        let effect = window.list.handle(event, &mut main.logic, &self.host);
        self.run_main(effect);
    }
}
