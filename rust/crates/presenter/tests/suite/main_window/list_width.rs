use iigy_core::tuning;
use iigy_presenter::main_window::list_width::ListMetrics;

use super::support::{World, snapshot, succeeded};

const SCROLL_BAR: f64 = 17.0;
/// `Padding.Record` 的 10 加 `Thickness.Border.Standard` 的 1，左右各一。
const INSETS: f64 = 22.0;

fn metrics(list_width: f64, scroll_bar_visible: bool) -> ListMetrics {
    ListMetrics {
        viewport_width: if scroll_bar_visible { list_width - SCROLL_BAR } else { list_width },
        scroll_bar_visible,
        scroll_bar_width: SCROLL_BAR,
        list_width,
        row_insets: INSETS,
    }
}

/// 否則在斷點附近會不停來回切換。
#[test]
fn 捲軸出現或消失時寬度不變() {
    assert_eq!(metrics(1000.0, true).content_width(), 961.0);
    assert_eq!(metrics(1000.0, false).content_width(), 961.0);
}

#[test]
fn 還沒排版時用整個清單的寬度估() {
    let not_measured = ListMetrics { viewport_width: 0.0, ..metrics(1000.0, false) };
    assert_eq!(not_measured.content_width(), 961.0);
}

/// spec §10.10：觸發者 → 分支 chip → 時間細節；低於斷點才隱藏，剛好等於時顯示。
#[test]
fn 寬度不夠時依序隱藏() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    for (content, actor, branch, time) in [
        (tuning::HIDE_ACTOR_BELOW, true, true, true),
        (tuning::HIDE_ACTOR_BELOW - 1.0, false, true, true),
        (tuning::HIDE_BRANCH_BELOW - 1.0, false, false, true),
        (tuning::HIDE_TIME_DETAIL_BELOW, false, false, true),
        (tuning::HIDE_TIME_DETAIL_BELOW - 1.0, false, false, false),
    ] {
        world.main.set_list_metrics(&metrics(content + SCROLL_BAR + INSETS, false));
        let row = world.row(1);
        let shown = (!row.actor_segment.is_empty(), row.show_branch_chip, row.show_start_time);
        assert_eq!(shown, (actor, branch, time), "{content}");
        // 全文的 tooltip 與報讀名稱不看斷點。
        assert!(row.meta_tooltip.as_deref().is_some_and(|text| text.ends_with("by alice · main")));
        assert!(row.automation_name.contains("by alice"));
    }
}

/// 視窗還沒有大小時不能把欄位藏起來。
#[test]
fn 不合理的寬度不改變斷點() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    for width in [0.0, 10.0, f64::NAN, f64::INFINITY] {
        world.main.set_list_metrics(&metrics(width, false));
        assert!(world.row(1).show_start_time, "{width}");
    }
}
