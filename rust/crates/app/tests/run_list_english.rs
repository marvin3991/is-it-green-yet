//! 英文介面的 run 清單。語言是整個行程共用的，所以和 `run_list.rs` 分開。

#[path = "support/mod.rs"]
mod support;

#[path = "run_list/breakpoints.rs"]
mod breakpoints;

use i_slint_backend_testing::ElementHandle;
use iigy_app::ui;
use iigy_core::localization::AppLanguage;
use slint::platform::PointerEventButton;
use slint::{Global, Model};
use support::data;
use support::headless::{center, click, find};
use support::stage::MainStage;

const LANGUAGE: AppLanguage = AppLanguage::English;

/// 從 Rust 送過去的文字也換了語言；內容本身在 `iigy-presenter` 測過。
#[test]
fn 清單與選單的文字是英文() {
    let mut main = MainStage::with(LANGUAGE, |_| {}, || Some(data::snapshot("writes")), 1000.0, 640.0);
    let more = find(main.ui(), "More actions");
    let (x, y) = center(&more);
    click(main.ui(), x, y, PointerEventButton::Left);
    assert!(main.pump().is_empty());
    let texts: Vec<String> =
        ui::RunListData::get(main.ui()).get_menu().iter().map(|entry| entry.text.to_string()).collect();
    assert_eq!(texts[0], "Open run");
    assert!(texts.iter().all(|text| text.is_ascii()), "{texts:?}");
    let cancel = ElementHandle::find_by_accessible_label(main.ui(), texts.last().unwrap()).next().unwrap();
    assert!(cancel.accessible_description().is_some_and(|reason| !reason.is_empty() && reason.is_ascii()));
}
