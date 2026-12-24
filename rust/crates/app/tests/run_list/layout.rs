//! 每一列的版面：寬度斷點、列高、放不下時截斷、時間欄。

use std::sync::Arc;

use iigy_core::tuning;
use slint::{LogicalSize, Model};

use super::support::data;
use super::*;

/// 視窗寬度 − 列內容的寬度（C# 版量出來的：外框、邊距、捲軸、列的內距與框線）。
const REST: f32 = 67.0;

const LIMITS: [f64; 3] = [tuning::HIDE_ACTOR_BELOW, tuning::HIDE_BRANCH_BELOW, tuning::HIDE_TIME_DETAIL_BELOW];

fn resize(main: &mut MainStage, width: f32, height: f32) {
    main.ui().window().set_size(LogicalSize::new(width, height));
    assert!(main.pump().is_empty());
}

#[test]
fn 寬度斷點依序藏起觸發者_分支_時間細節() {
    let mut main = showing(data::snapshot("docs"));
    let mut shown = |width: f32| {
        resize(&mut main, width, 640.0);
        let row = &view(&main).rows[0];
        (!row.actor_segment.is_empty(), row.show_branch_chip, row.show_start_time)
    };
    let widths = LIMITS.map(|limit| limit as f32 + REST);
    assert_eq!(shown(widths[0]), (true, true, true));
    assert_eq!(shown(widths[0] - 1.0), (false, true, true));
    assert_eq!(shown(widths[1]), (false, true, true));
    assert_eq!(shown(widths[1] - 1.0), (false, false, true));
    assert_eq!(shown(widths[2]), (false, false, true));
    assert_eq!(shown(widths[2] - 1.0), (false, false, false));
    assert_eq!(shown(widths[0]), (true, true, true), "拉寬就回來");
}

/// 沒有捲軸時寬 17，但欄位的取捨不變：否則會「藏起來 → 變矮 → 捲軸消失 → 變寬 → 又出現」一直來回。
#[test]
fn 捲軸出現或消失不改變隱藏的欄位() {
    let width = LIMITS[1] as f32 + REST - 1.0;
    let mut main = sized(data::snapshot("docs"), width, 640.0);
    assert!(!view(&main).rows[0].show_branch_chip);
    let narrow = list(&main).get_view_width();
    resize(&mut main, width, 1200.0);
    assert_eq!(list(&main).get_view_width(), narrow + 17.0);
    assert!(!view(&main).rows[0].show_branch_chip);
}

#[test]
fn 列高照第二行有什麼() {
    let heights = |main: &MainStage| rows(main).iter().map(|row| row.size().height).collect::<Vec<_>>();
    let mut main = showing(data::snapshot("docs"));
    assert!(heights(&main).iter().all(|height| *height == ROW));
    // 分支藏起來：第 1 列有「第 2 次嘗試」，第 2 列有進度條，其他只有文字。
    resize(&mut main, 777.0, 640.0);
    assert_eq!(heights(&main)[..4], [65.0, 59.0, 51.0, 51.0]);
    resize(&mut main, 776.0, 640.0);
    assert_eq!(heights(&main)[..4], [65.0, 56.0, 56.0, 56.0]);

    // 有鈴鐺、沒有進度條（還沒有預估）。
    let mut without_estimate = data::snapshot("docs");
    without_estimate.eta = Arc::default();
    let main = sized(without_estimate, 777.0, 640.0);
    assert_eq!(heights(&main)[..3], [65.0, 53.0, 51.0]);
}

/// 每一列的東西由左到右不重疊；放不下的文字截斷，不會蓋到右邊。
#[test]
fn 第二行放不下時截斷_不會蓋到右邊的東西() {
    /// 排版的小數誤差。
    const ROUNDING: f32 = 0.01;
    let mut main = sized(data::snapshot("long"), 1200.0, 640.0);
    for width in [1200.0, 1100.0, 1000.0, 800.0, 700.0, 600.0] {
        resize(&mut main, width, 640.0);
        let view_right = list(&main).get_view_x() + list(&main).get_view_width();
        // 時間欄每一列一樣寬，最寬的那段文字從它的左緣開始。
        let times = parts(&main, "duration").into_iter().chain(parts(&main, "start"));
        let time_left = times.map(|text| text.absolute_position().x).fold(f32::MAX, f32::min);
        for (element, row) in rows(&main).iter().zip(&view(&main).rows) {
            // 寬度是 0 的文字找不到，所以照位置找，不能用第幾個。
            let (top, bottom) = (element.absolute_position().y, element.absolute_position().y + element.size().height);
            let inside = |part: &ElementHandle| (top..bottom).contains(&part.absolute_position().y);
            let find = |id: &str| parts(&main, id).into_iter().find(inside);
            let at = |id: &str| find(id).unwrap_or_else(|| panic!("寬 {width}：沒有 {id}"));
            assert_eq!(right_edge(&at("more")), view_right - 11.0);
            assert!(right_edge(&at("title")) <= time_left - 12.0 + ROUNDING, "寬 {width}：標題");
            let mut limit = time_left - 12.0 - if row.is_watched { 16.0 } else { 0.0 };
            if row.show_branch_chip {
                assert!(at("branch").size().width <= 220.0);
                limit = at("branch").absolute_position().x;
            }
            if !row.attempt_text.is_empty() {
                assert!(right_edge(&at("attempt")) <= limit);
                limit = at("attempt").absolute_position().x;
            }
            for id in ["repo", "middle", "trigger", "plain-trigger", "actor"] {
                let fits =
                    |text: ElementHandle| text.size().width == 0.0 || right_edge(&text) <= limit - 6.0 + ROUNDING;
                let fits = find(id).is_none_or(fits);
                assert!(fits, "寬 {width}：{id}");
            }
        }
    }
}

/// 第二行的四段文字看起來像一整行：只有一段會被截斷，它後面的都不見；截斷的那一段一定有「…」。
#[test]
fn 第二行只在一個地方截斷() {
    const TEXTS: [&str; 4] = ["repo", "middle", "trigger", "actor"];
    // 只有第 1 列；寬度是 0 的文字找不到。
    let widths = |main: &MainStage| {
        let bottom = rows(main)[0].absolute_position().y + ROW;
        TEXTS.map(|id| {
            let text = parts(main, id).into_iter().find(|text| text.absolute_position().y < bottom);
            text.map_or(0.0, |text| text.size().width)
        })
    };
    let mut main = sized(data::snapshot("long"), 2000.0, 640.0);
    let whole = widths(&main);
    assert!(whole.iter().all(|width| *width > 0.0), "{whole:?}");
    let mut cut_at = [false; TEXTS.len()];
    for width in (600..1900).step_by(7) {
        resize(&mut main, width as f32, 640.0);
        let shown = widths(&main);
        // 觸發者被斷點藏起來時，它本來就沒有寬度。
        let has_actor = !view(&main).rows[0].actor_segment.is_empty();
        let count = if has_actor { TEXTS.len() } else { TEXTS.len() - 1 };
        let Some(cut) = (0..count).find(|text| shown[*text] < whole[*text]) else { continue };
        cut_at[cut] = true;
        assert!(shown[cut] > 0.0, "寬 {width}：前一段後面放不下「…」，要截斷的是前一段 {shown:?}");
        assert!(shown[cut + 1..].iter().all(|width| *width == 0.0), "寬 {width}：{shown:?}");
    }
    assert_eq!(cut_at, [true; TEXTS.len()], "每一段都碰得到");
}

/// workflow 的名稱是使用者寫在 YAML 裡的，`name: >` 的寫法結尾就有一個換行；照畫的話第二行會擠成兩行。
#[test]
fn 名稱裡的換行變成空白() {
    let mut snapshot = data::snapshot("docs");
    Arc::make_mut(&mut snapshot.rows)[0].workflow_name = "Build and test\n".to_owned();
    let main = sized(snapshot, 1200.0, 640.0);
    let middle = &list(&main).get_rows().row_data(0).expect("a row").middle;
    assert_eq!(middle, " · Build and test  #128 · ");
}

#[test]
fn 時間欄每一列一樣寬_跟著最寬的文字() {
    let main = sized(data::snapshot("docs"), 1200.0, 640.0);
    let edges: Vec<f32> = parts(&main, "title").iter().map(right_edge).collect();
    assert!(edges.windows(2).all(|pair| pair[0] == pair[1]), "{edges:?}");
    let widths: Vec<f32> = parts(&main, "duration").iter().map(|text| text.size().width).collect();
    assert!(widths.iter().all(|width| *width <= widths[1]), "{widths:?}");
    assert_eq!(part(&main, "duration", 1).absolute_position().x, edges[1] + 12.0);
}
