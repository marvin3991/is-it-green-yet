//! 主視窗上半部的英文，以及開著的時候換語言。
//!
//! 語言是整個行程共用的，同一個執行檔裡的測試會互相影響，所以這裡只有一個測試。

#[path = "support/mod.rs"]
mod support;

use i_slint_backend_testing::ElementHandle;
use iigy_app::ui;
use iigy_core::engine::{BannerInfo, BannerKind, MonitorSnapshot};
use iigy_core::localization::AppLanguage;
use slint::{Global, Model};
use support::app_stage::AppStage;
use support::{data, headless};

fn labels(stage: &AppStage, expected: &[&str]) {
    let ui = stage.ui();
    let missing: Vec<_> = expected.iter().filter(|label| !headless::exists(&ui, label)).collect();
    assert!(missing.is_empty(), "找不到 {missing:?}");
}

fn options(stage: &AppStage) -> Vec<String> {
    ui::HeaderData::get(&stage.ui()).get_options().iter().map(|entry| entry.text.into()).collect()
}

/// 像設定頁儲存之後那樣套用。
fn change_language(stage: &AppStage, language: AppLanguage) {
    stage.with(|app| {
        app.host.change_settings(|settings| settings.language = language);
        let changed = app.ui.main.as_mut().unwrap().logic.apply_saved_settings(app.host.settings());
        assert!(changed);
    });
}

#[test]
fn 英文與換語言() {
    let banner = || {
        let banner =
            BannerInfo { kind: BannerKind::DatabaseRecovered, text: "Rebuilt.".into(), until: None, notice_id: 1 };
        Some(MonitorSnapshot { banner: Some(banner), ..data::snapshot("docs") })
    };
    let filters = |settings: &mut iigy_core::models::AppSettings| {
        settings.filters.statuses = vec!["Failure".to_owned()];
    };
    let stage = AppStage::showing(AppLanguage::English, filters, banner, 1000.0, 640.0);
    labels(
        &stage,
        &[
            "Keep on top",
            "Repo manager",
            "Settings",
            "Close to tray",
            "Rebuilt.",
            "Open repo manager",
            "Close",
            "11 runs · 2 in progress · 1 failed · Last updated 01:22:49 · API 4870/5000 left · 2 repos can't be updated",
            "Auto-refresh: Auto",
            "Status (1)",
            "Search",
            "Needs attention only",
            "Clear filters",
        ],
    );
    let placeholder = headless::find(&stage.ui(), "Search").accessible_placeholder_text();
    assert_eq!(placeholder.as_deref(), Some("Search (Ctrl+F)"));

    headless::click_on(&stage.ui(), "Auto-refresh: Auto");
    stage.settle();
    assert_eq!(options(&stage), ["Auto", "30 sec", "1 min", "5 min", "Paused"]);

    // 開著的下拉也跟著換。
    change_language(&stage, AppLanguage::TraditionalChinese);
    assert_eq!(options(&stage), ["自動", "30 秒", "1 分", "5 分", "暫停"]);
    labels(
        &stage,
        &[
            "視窗置頂",
            "repo 管理",
            "設定",
            "收到系統匣",
            "開啟 repo 管理",
            "關閉",
            "自動更新：自動",
            "Status（1）",
            "搜尋",
            "只看需要注意",
            "清除篩選",
        ],
    );
    let left_over = ["Keep on top", "Needs attention only", "Clear filters", "Status (1)"];
    let ui = stage.ui();
    let remaining = |label: &&&str| ElementHandle::find_by_accessible_label(&ui, label).next().is_some();
    assert_eq!(left_over.iter().filter(remaining).count(), 0);

    // 空狀態與換回來。
    stage.publish(MonitorSnapshot { offline: true, ..data::empty() });
    labels(&stage, &["目前離線，還沒有任何資料。", "立即重試"]);
    change_language(&stage, AppLanguage::English);
    labels(&stage, &["You're offline, and there's no data yet.", "Retry now"]);
}
