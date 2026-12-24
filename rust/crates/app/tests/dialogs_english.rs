//! 開著的 repo 管理頁、對話框與提示換語言，以及英文的樣子。
//!
//! 語言是整個行程共用的，所以自己一個執行檔、只有一個測試。

#[path = "support/mod.rs"]
mod support;

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use iigy_app::app_window::Placement;
use iigy_app::ui;
use iigy_app::windows::{ErrorWindow, Notices};
use iigy_core::github::WriteAction;
use iigy_core::localization::{self, AppLanguage};
use iigy_presenter::dialogs::{ErrorDialogView, NoticesDialogView};
use slint::platform::Key;
use slint::{ComponentHandle, Global, Model};
use support::dialogs::{self, RepoStage, ToastStage};
use support::headless::{self, exists, find, press};

const ZH: AppLanguage = AppLanguage::TraditionalChinese;
const EN: AppLanguage = AppLanguage::English;

/// 清單、按鈕與文字，全部不可以留著中文（repo 名稱與快照裡引擎寫的說明除外）。
fn labels(window: &impl ComponentHandle) -> Vec<String> {
    let elements = ElementQuery::from_root(window).match_descendants().find_all();
    elements.iter().filter_map(ElementHandle::accessible_label).map(String::from).collect()
}

fn is_chinese(text: &str) -> bool {
    text.chars().any(|letter| ('\u{4E00}'..='\u{9FFF}').contains(&letter))
}

#[test]
fn 換成英文() {
    // ── repo 管理頁 ──
    let mut stage = RepoStage::new(ZH, || Some(dialogs::repos()), 720.0, 900.0);
    let mute_column = |stage: &RepoStage, label: &str| find(&stage.ui, label).size().width;
    let chinese = mute_column(&stage, "靜音 octo-org/sample-app");
    press(&stage.ui, Key::Tab);
    press(&stage.ui, Key::Tab);
    press(&stage.ui, 'o');
    stage.pump();

    stage.change_language(EN);
    // 引擎也換了語言，下一份快照的說明是英文的。
    stage.apply(dialogs::repos());
    assert_eq!(stage.ui.get_window_title(), "Repo manager");
    assert_eq!(chinese_labels(&stage.ui), [""; 0]);
    assert!(exists(&stage.ui, "9 repos · 4 monitored · 5 skipped"));
    assert_eq!(find(&stage.ui, "Search").accessible_value().as_deref(), Some("o"), "搜尋的字留著");
    assert_eq!(headless::focused(&stage.ui), "Search");
    // 欄寬重新量過。
    assert_ne!(mute_column(&stage, "Mute octo-org/sample-app"), chinese);
    let labels = ui::RepoManagerData::get(&stage.ui).get_column_labels();
    assert_eq!(labels.mute.iter().collect::<Vec<_>>(), ["Mute", "Unmute"]);

    // 每一列的四欄都對齊，不會超出右邊；寬版與窄版都一樣。
    for (width, height) in [(720.0, 900.0), (480.0, 1000.0)] {
        stage.show(width, height);
        let buttons = ElementQuery::from_root(&stage.ui)
            .match_descendants()
            .match_accessible_role(AccessibleRole::Button)
            .find_all();
        let edges: Vec<f32> = buttons
            .iter()
            .filter(|button| {
                let label = button.accessible_label().unwrap_or_default();
                label.starts_with("Force include ") || label.starts_with("Stop forcing ")
            })
            .map(|button| button.absolute_position().x + button.size().width)
            .collect();
        assert!(edges.len() >= 9 && edges.iter().all(|edge| *edge == edges[0] && *edge < width), "{edges:?}");
    }

    // 英文字比 WPF 窄，四欄也窄一點：613 以上是寬版（C# 版 627）。
    if headless::has_font("Consolas") {
        let is_compact = |stage: &RepoStage| ui::RepoManagerData::get(&stage.ui).get_compact();
        stage.show(613.0, 560.0);
        assert!(!is_compact(&stage));
        stage.show(612.0, 560.0);
        assert!(is_compact(&stage));
    }

    // ── 錯誤與授權：按鈕與報讀名稱換掉，訊息是當時的內容 ──
    localization::set_current(ZH);
    let host = dialogs::RecordingHost::new(ZH);
    let view = ErrorDialogView::new("IsItGreenYet", "當時的訊息");
    let mut error = ErrorWindow::new(host.events(), Placement::CenterOfScreen, view).unwrap();
    let mut notices = Notices::new(host.events(), Placement::CenterOfScreen, NoticesDialogView::new()).unwrap();
    headless::show(error.window.ui(), 480.0, 200.0);
    headless::show(notices.window.ui(), 720.0, 560.0);
    assert!(exists(error.window.ui(), "確定") && exists(notices.window.ui(), "關閉"));
    localization::set_current(EN);
    error.refresh_language();
    notices.refresh_language();
    headless::settle();
    assert!(exists(error.window.ui(), "OK") && !exists(error.window.ui(), "確定"));
    assert_eq!(error.window.ui().get_message(), "當時的訊息");
    assert!(exists(notices.window.ui(), "Close") && !exists(notices.window.ui(), "關閉"));
    assert!(!is_chinese(&notices.window.ui().get_window_title()));

    // ── 確認 ──
    let confirm = dialogs::confirm(EN, WriteAction::Cancel, &dialogs::target());
    assert!(labels_of_buttons(&confirm.ui).iter().all(|label| !is_chinese(label)));
    assert!(!is_chinese(&confirm.ui.get_message()), "{}", confirm.ui.get_message());

    // ── 提示：標頭與 ✕ 跟著目前的語言 ──
    let toast = ToastStage::new(EN, || dialogs::toast("many-en"));
    assert_eq!(chinese_labels(toast.ui()), [""; 0]);
    assert!(exists(toast.ui(), "Close") && exists(toast.ui(), "2 more"));
}

fn labels_of_buttons(window: &impl ComponentHandle) -> Vec<String> {
    let buttons = ElementQuery::from_root(window).match_descendants().match_accessible_role(AccessibleRole::Button);
    buttons.find_all().iter().filter_map(ElementHandle::accessible_label).map(String::from).collect()
}

fn chinese_labels(window: &impl ComponentHandle) -> Vec<String> {
    labels(window).into_iter().filter(|label| is_chinese(label)).collect()
}
