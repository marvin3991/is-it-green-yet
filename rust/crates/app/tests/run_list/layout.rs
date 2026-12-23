//! 每一列的版面：寬度斷點、列高、放不下時截斷、時間欄，以及斷點的量測。

use std::sync::Arc;

use iigy_core::time::TimeSpan;
use iigy_core::tracking::EtaInfo;
use iigy_core::tuning;
use slint::LogicalSize;

use super::support::data;
use super::support::headless::has_font;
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

#[test]
fn 時間欄每一列一樣寬_跟著最寬的文字() {
    let main = sized(data::snapshot("docs"), 1200.0, 640.0);
    let edges: Vec<f32> = parts(&main, "title").iter().map(right_edge).collect();
    assert!(edges.windows(2).all(|pair| pair[0] == pair[1]), "{edges:?}");
    let widths: Vec<f32> = parts(&main, "duration").iter().map(|text| text.size().width).collect();
    assert!(widths.iter().all(|width| *width <= widths[1]), "{widths:?}");
    assert_eq!(part(&main, "duration", 1).absolute_position().x, edges[1] + 12.0);
}

// ── 斷點的量測（說明在 iigy_core::tuning 的 HIDE_ACTOR_BELOW）─────────────

/// 每一種隱藏的狀態下，第二行不截斷需要的列內容寬度；資料和 C# 版的量測殼相同
/// （docs/design-notes.md 的「寬度斷點的量測」：偏長的一列，加上一列兩位數分鐘的進行中）。
///
/// 字比 WPF 窄一點（WPF 每個字的寬度取整數），所以斷點沿用 C# 版的，這裡確認它們夠寬。
#[test]
fn 寬度斷點夠寬_三項都藏起來之前不會截斷() {
    if !has_font("Consolas") || !has_font("Microsoft JhengHei UI") {
        println!("沒有 Consolas 或微軟正黑體，量出來的寬度沒有意義，跳過");
        return;
    }
    let median = TimeSpan::from_mins(57);
    let eta = EtaInfo { elapsed: TimeSpan::ZERO, median: Some(median), remaining: None, overrun: None, progress: None };
    let mut snapshot = with_rows(data::snapshot("docs"), |rows| {
        change_run(&mut rows[0], |run| {
            run.head_branch = Some("feature/login-重新整理".to_owned());
            run.actor_login = Some("octocat".to_owned());
            run.run_attempt = 2;
        });
        let started = data::now() - (TimeSpan::from_mins(12) + TimeSpan::from_secs(34));
        change_run(&mut rows[1], |run| run.run_started_at = Some(started));
    });
    Arc::make_mut(&mut snapshot.eta).insert(5009, eta);

    let mut main = sized(snapshot, 1200.0, 640.0);
    assert_eq!(view(&main).rows[1].duration_text, "已執行 12m 34s · 約剩 45m");
    let mut needed = [0.0; 4];
    // 每一種狀態各選一個寬度：全部、藏觸發者、再藏分支、再藏時間細節。
    let widths = [1200.0, LIMITS[0] as f32 + REST - 1.0, LIMITS[1] as f32 + REST - 1.0, LIMITS[2] as f32 + REST - 1.0];
    for (needed, width) in needed.iter_mut().zip(widths) {
        resize(&mut main, width, 640.0);
        *needed = needed_width(&main);
    }
    println!("需要的列內容寬度（全部、藏觸發者、再藏分支、再藏時間細節）：{needed:?}");
    for (needed, limit) in needed.into_iter().zip(LIMITS) {
        assert!(f64::from(needed) <= limit, "需要 {needed}，斷點 {limit}");
    }
}

/// 第 1 列的第二行剛好放得下時，列內容有多寬：現在的寬度扣掉文字右邊沒用到的。
fn needed_width(main: &MainStage) -> f32 {
    let text = right_edge(&part(main, "actor", 0)).max(right_edge(&part(main, "trigger", 0)));
    let spare = part(main, "attempt", 0).absolute_position().x - 6.0 - text;
    assert!(spare > 0.0, "這個寬度就已經截斷了");
    list(main).get_view_width() - 22.0 - spare
}
