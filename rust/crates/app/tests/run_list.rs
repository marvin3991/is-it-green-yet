//! 主視窗的 run 清單與 run 選單：畫面邏輯給的內容怎麼畫、滑鼠與按鍵怎麼變成對畫面邏輯的呼叫。
//! 沒有引擎，也沒有真的視窗；事件由 `MainStage::pump` 交給和 App 同一個處理函式。

#[path = "support/mod.rs"]
mod support;

#[path = "run_list/breakpoints.rs"]
mod breakpoints;
#[path = "run_list/layout.rs"]
mod layout;
#[path = "run_list/links.rs"]
mod links;
#[path = "run_list/menu.rs"]
mod menu;
#[path = "run_list/moving.rs"]
mod moving;
#[path = "run_list/tips.rs"]
mod tips;

use std::sync::Arc;

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use iigy_app::ui;
use iigy_core::engine::MonitorSnapshot;
use iigy_core::filtering::RunRow;
use iigy_core::localization::AppLanguage;
use iigy_core::models::RunInfo;
use iigy_presenter::main_window::MainEffect;
use iigy_presenter::main_window::keyboard::FocusTarget;
use iigy_presenter::main_window::view::RunListView;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Global, LogicalPosition};
use support::headless::{self, center};
use support::stage::MainStage;

const LANGUAGE: AppLanguage = AppLanguage::TraditionalChinese;

/// 有 chip 的列的高度。
const ROW: f32 = 65.0;

// ── 看畫面 ──────────────────────────────────────────────────────────────

fn list(main: &MainStage) -> ui::RunListData<'_> {
    ui::RunListData::get(main.ui())
}

fn view(main: &MainStage) -> RunListView {
    main.logic.view(main.stage.host.settings()).run_list
}

/// 建立了的列，由上到下。
fn rows(main: &MainStage) -> Vec<ElementHandle> {
    let mut rows = ElementQuery::from_root(main.ui())
        .match_descendants()
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all();
    rows.sort_by_key(ElementHandle::accessible_item_index);
    // 同一個元件會被找到好幾次（它裡面每一層各一次）。
    rows.dedup_by_key(|row| row.accessible_item_index());
    rows
}

fn indexes(main: &MainStage) -> Vec<usize> {
    rows(main).iter().filter_map(ElementHandle::accessible_item_index).collect()
}

/// 選取的是哪一筆；畫面與畫面邏輯要一致。
fn selected(main: &MainStage) -> Option<i64> {
    let run_id = view(main).selected_run_id;
    let shown = usize::try_from(list(main).get_selected()).ok().and_then(|row| main.window.list.run_at(row));
    assert_eq!(shown, run_id);
    run_id
}

fn focus(main: &MainStage) -> Option<FocusTarget> {
    main.window.list.focus_target(main.ui())
}

fn offset(main: &MainStage) -> f32 {
    list(main).get_offset()
}

/// 這一筆在視窗裡的上緣；要是建立了的列。
fn top_of(main: &MainStage, run_id: i64) -> f32 {
    let index = view(main).rows.iter().position(|row| row.run_id == run_id).expect("in the list");
    let rows = rows(main);
    let row = rows.iter().find(|row| row.accessible_item_index() == Some(index)).expect("a row on screen");
    row.absolute_position().y
}

/// 每一列裡叫做 `id` 的元件（list.slint 裡的名稱），由上到下，含隱藏的。
fn parts(main: &MainStage, id: &str) -> Vec<ElementHandle> {
    let mut parts: Vec<_> = ElementHandle::find_by_element_id(main.ui(), &format!("RunRowItem::{id}")).collect();
    parts.sort_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y));
    // 同一個元件會被找到好幾次；一列只有一個。
    parts.dedup_by(|a, b| a.absolute_position().y == b.absolute_position().y);
    parts
}

fn part(main: &MainStage, id: &str, row: usize) -> ElementHandle {
    parts(main, id).swap_remove(row)
}

fn right_edge(element: &ElementHandle) -> f32 {
    element.absolute_position().x + element.size().width
}

// ── 操作 ────────────────────────────────────────────────────────────────

/// 清單裡的位置換成視窗裡的。
fn at(main: &MainStage, x: f32, y: f32) -> (f32, f32) {
    let list = list(main);
    (list.get_view_x() + x, list.get_view_y() + y)
}

fn position(main: &MainStage, x: f32, y: f32) -> LogicalPosition {
    let (x, y) = at(main, x, y);
    LogicalPosition::new(x, y)
}

fn send(main: &mut MainStage, event: WindowEvent) {
    main.ui().window().dispatch_event(event);
    assert!(main.pump().is_empty());
}

fn hover(main: &mut MainStage, x: f32, y: f32) {
    let position = position(main, x, y);
    send(main, WindowEvent::PointerMoved { position });
}

fn hover_element(main: &mut MainStage, element: &ElementHandle) {
    let (x, y) = center(element);
    send(main, WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
}

fn click(main: &mut MainStage, x: f32, y: f32, button: PointerEventButton) -> Vec<MainEffect> {
    let (x, y) = at(main, x, y);
    headless::click(main.ui(), x, y, button);
    main.pump()
}

fn click_element(main: &mut MainStage, element: &ElementHandle, button: PointerEventButton) -> Vec<MainEffect> {
    let (x, y) = center(element);
    headless::click(main.ui(), x, y, button);
    main.pump()
}

/// 左鍵點第 `row` 列的 `id`。
fn click_part(main: &mut MainStage, id: &str, row: usize) -> Vec<MainEffect> {
    let part = part(main, id, row);
    click_element(main, &part, PointerEventButton::Left)
}

fn key(main: &mut MainStage, key: Key) -> Vec<MainEffect> {
    main.press(&[], key)
}

fn scroll_to(main: &mut MainStage, offset: f32) {
    list(main).set_offset(offset);
    assert!(main.pump().is_empty());
}

/// 滾輪往下轉幾格；負的是往上。
fn wheel(main: &mut MainStage, x: f32, y: f32, notches: f32) {
    /// Slint 把一格換算成 60。
    const NOTCH: f32 = 60.0;
    let position = position(main, x, y);
    send(main, WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: -notches * NOTCH });
}

/// 開啟的是哪個網址。
fn opened(effects: &[MainEffect]) -> String {
    match effects {
        [MainEffect::OpenLink(uri)] => uri.to_string(),
        other => panic!("{other:?}"),
    }
}

// ── 資料 ────────────────────────────────────────────────────────────────

fn apply(main: &mut MainStage, snapshot: MonitorSnapshot) {
    main.logic.on_snapshot(&main.stage.host, Arc::new(snapshot));
    main.refresh();
    assert!(main.pump().is_empty());
}

fn with_rows(mut snapshot: MonitorSnapshot, change: impl FnOnce(&mut Vec<RunRow>)) -> MonitorSnapshot {
    change(Arc::make_mut(&mut snapshot.rows));
    snapshot
}

fn change_run(row: &mut RunRow, change: impl FnOnce(&mut RunInfo)) {
    change(Arc::make_mut(&mut row.run));
}

fn with_id(row: &RunRow, id: i64) -> RunRow {
    let mut row = row.clone();
    change_run(&mut row, |run| run.id = id);
    row
}

/// `docs` 的第一列（已完成）複製成 `count` 筆，run id 從 1 開始；每一列都有分支，一樣高。
fn many(count: i64) -> MonitorSnapshot {
    with_rows(support::data::snapshot("docs"), |rows| {
        let row = rows[0].clone();
        *rows = (1..=count).map(|id| with_id(&row, id)).collect();
    })
}

/// 預設的大小。
fn showing(snapshot: MonitorSnapshot) -> MainStage {
    sized(snapshot, 1000.0, 640.0)
}

fn sized(snapshot: MonitorSnapshot, width: f32, height: f32) -> MainStage {
    MainStage::with(LANGUAGE, |_| {}, || Some(snapshot), width, height)
}
