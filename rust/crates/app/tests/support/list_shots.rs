//! 清單的圖：只比清單那一塊，上面的標題列與篩選列不算。參考圖的座標在 `json/<名稱>.json`。

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use iigy_app::ui;
use iigy_core::localization::AppLanguage::{self, English, TraditionalChinese};
use serde_json::Value;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Global, LogicalPosition, LogicalSize};

use super::picture::Picture;
use super::stage::MainStage;
use super::{data, headless};

/// 名稱（同參考圖）、語言、資料、畫好之後再做什麼。
type Shot = (&'static str, AppLanguage, &'static str, fn(&mut MainStage));

const SHOTS: &[Shot] = &[
    ("main-1000x640", TraditionalChinese, "docs", |_| {}),
    ("main-1000x640-en", English, "docs", |_| {}),
    ("main-1000x640-scrolled", TraditionalChinese, "docs", |stage| scroll_to(stage, 209.0)),
    ("main-600x400", TraditionalChinese, "docs", |_| {}),
    ("main-600x400-en", English, "docs", |_| {}),
    ("main-1200x760", TraditionalChinese, "docs", |_| {}),
    ("main-1200x760-en", English, "docs", |_| {}),
    ("main-1047-actor-shown", TraditionalChinese, "docs", |_| {}),
    ("main-1046-actor-hidden", TraditionalChinese, "docs", |_| {}),
    ("main-957-branch-shown", TraditionalChinese, "docs", |_| {}),
    ("main-956-branch-hidden", TraditionalChinese, "docs", |_| {}),
    ("main-777-time-shown", TraditionalChinese, "docs", |_| {}),
    ("main-776-time-hidden", TraditionalChinese, "docs", |_| {}),
    ("main-few", TraditionalChinese, "few", |_| {}),
    ("main-long-1200", TraditionalChinese, "long", |_| {}),
    ("main-long-1000", TraditionalChinese, "long", |_| {}),
    ("main-long-600", TraditionalChinese, "long", |_| {}),
    ("main-states", TraditionalChinese, "states", |_| {}),
    ("main-states-en", English, "states", |_| {}),
    ("main-row-hover", TraditionalChinese, "docs", |stage| hover(stage, 400.0, 97.0)),
    ("main-row-selected", TraditionalChinese, "docs", |stage| {
        stage.logic.select_run(5009);
        stage.refresh();
    }),
    ("main-row-focused", TraditionalChinese, "docs", |stage| focus_row(stage, 1)),
    ("main-row-selected-hover", TraditionalChinese, "docs", |stage| {
        stage.logic.select_run(5009);
        stage.refresh();
        hover(stage, 400.0, 227.0);
    }),
    ("main-row-more-hover", TraditionalChinese, "docs", |stage| hover(stage, 930.0, 33.0)),
    ("main-row-more-pressed", TraditionalChinese, "docs", |stage| {
        hover(stage, 930.0, 33.0);
        let (x, y) = at(stage, 930.0, 33.0);
        let press =
            WindowEvent::PointerPressed { position: LogicalPosition::new(x, y), button: PointerEventButton::Left };
        stage.ui().window().dispatch_event(press);
        headless::settle();
    }),
    ("main-row-more-focused", TraditionalChinese, "docs", |stage| tab_from_first_row(stage, 4)),
    ("main-row-branch-hover", TraditionalChinese, "docs", |stage| hover(stage, 640.0, 42.0)),
    ("main-row-branch-focused", TraditionalChinese, "docs", |stage| tab_from_first_row(stage, 3)),
    ("main-row-repo-hover", TraditionalChinese, "docs", |stage| hover(stage, 100.0, 42.0)),
    ("main-row-trigger-hover", TraditionalChinese, "docs", |stage| hover(stage, 300.0, 42.0)),
    ("main-scrollbar-hover", TraditionalChinese, "docs", |stage| hover(stage, 963.0, 100.0)),
    ("main-scrollbar-drag", TraditionalChinese, "docs", |stage| {
        hover(stage, 963.0, 100.0);
        let (x, y) = at(stage, 963.0, 100.0);
        let press =
            WindowEvent::PointerPressed { position: LogicalPosition::new(x, y), button: PointerEventButton::Left };
        stage.ui().window().dispatch_event(press);
        headless::settle();
    }),
    ("main-cancelling", TraditionalChinese, "writes", |stage| {
        let mut snapshot = data::snapshot("writes");
        let cancelling = snapshot.cancelling[&5004];
        Arc::make_mut(&mut snapshot.cancelling).insert(5009, cancelling);
        stage.logic.on_snapshot(&stage.stage.host, Arc::new(snapshot));
        stage.refresh();
        stage.pump();
    }),
    ("menu-run-failed", TraditionalChinese, "docs", |stage| open_menu(stage, 0)),
    ("menu-run-running", TraditionalChinese, "docs", |stage| open_menu(stage, 1)),
    ("menu-run-queued", TraditionalChinese, "docs", |stage| open_menu(stage, 6)),
    ("menu-run-neutral", TraditionalChinese, "docs", |stage| open_menu(stage, 4)),
    ("menu-run-failed-writes", TraditionalChinese, "writes", |stage| open_menu(stage, 0)),
    ("menu-run-running-writes", TraditionalChinese, "writes", |stage| open_menu(stage, 1)),
    ("menu-run-queued-force", TraditionalChinese, "writes", |stage| open_menu(stage, 6)),
    ("menu-run-neutral-pending", TraditionalChinese, "writes", |stage| open_menu(stage, 4)),
    ("menu-run-failed-writes-en", English, "writes", |stage| open_menu(stage, 0)),
    ("menu-run-hover", TraditionalChinese, "writes", |stage| {
        open_menu(stage, 0);
        headless::hover_on(stage.ui(), "開啟 commit");
    }),
    ("menu-run-keyboard", TraditionalChinese, "writes", |stage| {
        open_menu(stage, 0);
        stage.press(&[], Key::DownArrow);
        stage.press(&[], Key::DownArrow);
    }),
    ("menu-run-sending", TraditionalChinese, "writes", |stage| {
        open_menu(stage, 0);
        headless::click_on(stage.ui(), "重跑失敗的 job");
        stage.pump();
        assert!(stage.logic.answer_confirm(true).is_some(), "開始送出");
        stage.refresh();
        open_menu(stage, 0);
    }),
    ("menu-run-tooltip-completed", TraditionalChinese, "writes", |stage| rest_on_item(stage, 0, "取消這次執行")),
    ("menu-run-tooltip-not-completed", TraditionalChinese, "writes", |stage| rest_on_item(stage, 1, "重跑失敗的 job")),
    ("menu-run-tooltip-rerun-pending", TraditionalChinese, "writes", |stage| rest_on_item(stage, 4, "整個 run 重跑")),
    ("tooltip-title", TraditionalChinese, "long", |stage| rest(stage, 300.0, 17.0)),
    ("tooltip-repo", TraditionalChinese, "docs", |stage| rest(stage, 105.0, 42.0)),
    ("tooltip-trigger", TraditionalChinese, "docs", |stage| rest(stage, 315.0, 42.0)),
    ("tooltip-meta", TraditionalChinese, "docs", |stage| rest(stage, 210.0, 42.0)),
    ("tooltip-branch", TraditionalChinese, "long", |stage| rest(stage, 640.0, 42.0)),
    ("tooltip-status", TraditionalChinese, "docs", |stage| rest(stage, 19.0, 214.0)),
    ("tooltip-start", TraditionalChinese, "docs", |stage| rest(stage, 885.0, 17.0)),
    ("tooltip-bell", TraditionalChinese, "docs", |stage| rest(stage, 696.0, 107.0)),
    ("tooltip-more", TraditionalChinese, "docs", |stage| rest(stage, 930.0, 33.0)),
];

/// 比提示出現前的 1 秒久一點。
const TOOLTIP_DELAY: Duration = Duration::from_millis(1100);

/// 清單裡的位置換成視窗裡的。
fn at(stage: &MainStage, x: f32, y: f32) -> (f32, f32) {
    let data = ui::RunListData::get(stage.ui());
    (data.get_view_x() + x, data.get_view_y() + y)
}

fn hover(stage: &mut MainStage, x: f32, y: f32) {
    let (x, y) = at(stage, x, y);
    headless::hover(stage.ui(), x, y);
    stage.pump();
}

/// 滑鼠停在這裡，等到提示出現。
fn rest(stage: &mut MainStage, x: f32, y: f32) {
    hover(stage, x, y);
    headless::wait(TOOLTIP_DELAY);
}

fn scroll_to(stage: &mut MainStage, offset: f32) {
    ui::RunListData::get(stage.ui()).set_offset(offset);
    stage.pump();
}

/// 點第 `row` 列（65 高）的 ⋯。
fn open_menu(stage: &mut MainStage, row: usize) {
    let (x, y) = at(stage, 930.0, 65.0 * row as f32 + 33.0);
    headless::click(stage.ui(), x, y, PointerEventButton::Left);
    stage.pump();
    // 選單一打開就停在它上面的滑鼠會讓第一項醒目；參考圖沒有滑鼠。
    headless::hover(stage.ui(), 5.0, 5.0);
}

/// 滑鼠停在第 `row` 列的選單的這一項上，等到提示出現。
fn rest_on_item(stage: &mut MainStage, row: usize, text: &str) {
    open_menu(stage, row);
    headless::hover_on(stage.ui(), text);
    headless::wait(TOOLTIP_DELAY);
}

/// 點第 `row` 列（65 高），滑鼠再移開。
fn focus_row(stage: &mut MainStage, row: usize) {
    let (x, y) = at(stage, 480.0, 65.0 * row as f32 + 5.0);
    headless::click(stage.ui(), x, y, PointerEventButton::Left);
    headless::hover(stage.ui(), 5.0, 5.0);
    stage.pump();
}

/// 第一列有焦點，再按幾次 Tab。參考圖直接把焦點放在按鈕上，那一列沒有選取。
fn tab_from_first_row(stage: &mut MainStage, tabs: usize) {
    focus_row(stage, 0);
    for _ in 0..tabs {
        stage.press(&[], Key::Tab);
    }
}

pub fn draw(folder: &Path, prefixes: &[String], references: Option<&Path>) -> std::io::Result<()> {
    for (name, language, snapshot, act) in SHOTS {
        let wanted = |prefix: &String| prefix.strip_prefix("list:").is_some_and(|prefix| name.starts_with(prefix));
        let Some(references) = references.filter(|_| prefixes.is_empty() || prefixes.iter().any(wanted)) else {
            continue;
        };
        let text = std::fs::read_to_string(references.join("json").join(format!("{name}.json")))?;
        let json: Value = serde_json::from_str(&text).expect("valid JSON");
        let number = |value: &Value| value.as_f64().expect("a number") as f32;
        let (width, height) = (number(&json["window"]["width"]), number(&json["window"]["height"]));
        let keys = json["key"].as_array();
        let top = keys.and_then(|keys| keys.iter().find(|key| key["label"] == "清單看得到的範圍"));
        // 選單與提示的圖沒有列出清單；視窗大小相同時位置也相同。
        let top = top.map_or(120.0, |key| number(&key["box"][1]));

        let mut stage = MainStage::with(*language, |_| {}, || Some(data::snapshot(snapshot)), width, height);
        let ours = ui::RunListData::get(stage.ui()).get_view_y();
        stage.ui().window().set_size(LogicalSize::new(width, height - top + ours));
        stage.pump();
        act(&mut stage);
        headless::settle();

        let size = (width as u32, (height - top) as u32);
        let drawn = Picture::of(stage.ui()).crop(0, ours as i32, size.0, size.1);
        let reference = Picture::open(&references.join(format!("{name}.png")))?;
        let reference = reference.crop(0, top as i32, size.0, size.1);
        drawn.save(&folder.join(format!("list-{name}.png")))?;
        reference.above(&drawn).save(&folder.join(format!("list-{name}.compare.png")))?;
        println!("list:{name} {}x{} 差異明顯的像素 {:.2}%", size.0, size.1, reference.difference(&drawn));
    }
    Ok(())
}
