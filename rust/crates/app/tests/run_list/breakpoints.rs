//! 寬度斷點夠不夠寬：每一種隱藏的狀態下，第二行不截斷需要的列內容寬度。說明在 `iigy_core::tuning` 的 `HIDE_ACTOR_BELOW`。
//!
//! 資料和 C# 版的量測殼相同（docs/design-notes.md 的「寬度斷點的量測」）：偏長的一列，加上一列兩位數分鐘的進行中。
//! 字比 WPF 窄一點（WPF 每個字的寬度取整數），所以斷點沿用 C# 版的，這裡確認它們夠寬。兩種語言各跑一次：
//! 語言是整個行程共用的，所以英文在 `run_list_english.rs`。

use std::sync::Arc;

use i_slint_backend_testing::ElementHandle;
use iigy_app::ui;
use iigy_core::localization::AppLanguage;
use iigy_core::time::TimeSpan;
use iigy_core::tracking::EtaInfo;
use iigy_core::tuning;
use slint::{ComponentHandle, Global, LogicalSize};

use super::support::stage::MainStage;
use super::support::{data, headless};

/// 視窗寬度 − 列內容的寬度，見 `layout.rs`。
const REST: f32 = 67.0;

const HEIGHT: f32 = 640.0;

fn snapshot() -> iigy_core::engine::MonitorSnapshot {
    let mut snapshot = data::snapshot("docs");
    let rows = Arc::make_mut(&mut snapshot.rows);
    let long = Arc::make_mut(&mut rows[0].run);
    long.head_branch = Some("feature/login-重新整理".to_owned());
    long.actor_login = Some("octocat".to_owned());
    long.run_attempt = 2;
    let running = Arc::make_mut(&mut rows[1].run);
    running.run_started_at = Some(data::now() - (TimeSpan::from_mins(12) + TimeSpan::from_secs(34)));
    let median = Some(TimeSpan::from_mins(57));
    let eta = EtaInfo { elapsed: TimeSpan::ZERO, median, remaining: None, overrun: None, progress: None };
    Arc::make_mut(&mut snapshot.eta).insert(running.id, eta);
    snapshot
}

#[test]
fn 寬度斷點夠寬_三項都藏起來之前不會截斷() {
    if !headless::has_font("Consolas") || !headless::has_font("Microsoft JhengHei UI") {
        println!("沒有 Consolas 或微軟正黑體，量出來的寬度沒有意義，跳過");
        return;
    }
    let limits = [tuning::HIDE_ACTOR_BELOW, tuning::HIDE_BRANCH_BELOW, tuning::HIDE_TIME_DETAIL_BELOW];
    // 每一種狀態各選一個寬度：全部、藏觸發者、再藏分支、再藏時間細節。
    let [first, second, third] = limits.map(|limit| limit as f32 + REST - 1.0);
    let widths = [first + 200.0, first, second, third];

    let mut main = MainStage::with(super::LANGUAGE, |_| {}, || Some(snapshot()), widths[0], HEIGHT);
    let running = main.logic.view(main.stage.host.settings()).run_list.rows[1].duration_text.clone();
    let expected = match super::LANGUAGE {
        AppLanguage::TraditionalChinese => "已執行 12m 34s · 約剩 45m",
        AppLanguage::English => "Elapsed 12m 34s · ~45m left",
    };
    assert_eq!(running, expected);
    let needed = widths.map(|width| {
        main.ui().window().set_size(LogicalSize::new(width, HEIGHT));
        assert!(main.pump().is_empty());
        needed_width(&main)
    });
    println!("需要的列內容寬度（全部、藏觸發者、再藏分支、再藏時間細節）：{needed:?}");
    for (needed, limit) in needed.into_iter().zip(limits) {
        assert!(f64::from(needed) <= limit, "需要 {needed}，斷點 {limit}");
    }
}

/// 第 1 列的第二行剛好放得下時，列內容有多寬：現在的寬度扣掉文字右邊沒用到的。
fn needed_width(main: &MainStage) -> f32 {
    // 最上面的那一個就是第 1 列的。
    let first = |id: &str| {
        let id = format!("RunRowItem::{id}");
        let parts = ElementHandle::find_by_element_id(main.ui(), &id);
        parts.min_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y))
    };
    let edge = |id: &str| first(id).map_or(0.0, |part| part.absolute_position().x + part.size().width);
    let text = edge("actor").max(edge("trigger"));
    let spare = first("attempt").expect("the second attempt").absolute_position().x - 6.0 - text;
    assert!(spare > 0.0, "這個寬度就已經截斷了");
    // 列的內距與框線左右共 22。
    ui::RunListData::get(main.ui()).get_view_width() - 22.0 - spare
}
