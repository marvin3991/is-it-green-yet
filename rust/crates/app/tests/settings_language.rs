//! 設定頁換語言。語言是整個行程共用的，所以自己一個測試執行檔，而且只有一個測試。

#[path = "support/mod.rs"]
mod support;

use i_slint_backend_testing::AccessibleRole;
use iigy_app::events::Event;
use iigy_app::ui::{self, SettingsItem};
use iigy_core::localization::{self, AppLanguage};
use iigy_presenter::settings_view_model::SettingsControl;
use iigy_presenter::tray::TrayAction;
use iigy_presenter::window_navigator::DialogWindow;
use slint::Global;
use support::settings_app::{SettingsStage, refused};

/// 視窗上每一段固定的文字。
fn texts(stage: &SettingsStage) -> String {
    format!("{:?}", ui::SettingsData::get(&stage.ui()).get_texts())
}

fn has_chinese(text: &str) -> bool {
    text.chars().any(|character| ('\u{4E00}'..='\u{9FFF}').contains(&character))
}

#[test]
fn 存好之後整個app換語言_開著時換也跟著換() {
    // 從系統匣開著 repo 管理，再開設定頁換成英文。
    let stage = SettingsStage::new(|_| {});
    stage.send(Event::TrayMenuClosed(Some(TrayAction::OpenDialog(DialogWindow::RepoManager))));
    stage.open();
    assert!(texts(&stage).contains("監看範圍"));
    stage.click(AccessibleRole::RadioButton, "English");
    assert_eq!(localization::current(), AppLanguage::TraditionalChinese, "按「儲存」才換");
    stage.click(AccessibleRole::Button, "儲存");

    assert!(!stage.is_open());
    assert_eq!(localization::current(), AppLanguage::English);
    assert_eq!(stage.saved().language, AppLanguage::English);
    stage.change(|app| {
        let main = app.ui.main.as_ref().unwrap().logic.view(app.host.settings());
        assert_eq!(main.title_bar.settings_label, "Settings");
        assert_eq!(app.ui.repo_manager.as_ref().unwrap().logic.view().title, "Repo manager");
    });

    // 再打開就是英文，除了「繁體中文」與語言卡片的標題。
    stage.open();
    let english = texts(&stage).replace("繁體中文", "").replace("Language / 語言", "");
    assert!(!has_chinese(&english), "{english}");
    assert!(stage.find(AccessibleRole::RadioButton, "English").accessible_checked() == Some(true));

    // 開著的時候換（例如另一個視窗存了語言）：固定的文字馬上換，已經顯示的錯誤維持當時的語言，打到一半的字還在。
    stage.focus(SettingsItem::LogTailLines);
    stage.type_text("1");
    let typed = ui::SettingsData::get(&stage.ui()).get_log_tail_lines();
    stage.send(Event::LinkOpened(iigy_app::events::Opener::Settings, refused()));
    let error = stage.messages().0;
    localization::set_current(AppLanguage::TraditionalChinese);
    stage.send(Event::HostEvents);
    assert!(texts(&stage).contains("監看範圍"));
    for control in SettingsControl::TAB_ORDER {
        assert!(texts(&stage).contains(&control.label()), "{control:?}");
    }
    assert_eq!(stage.messages().0, error);
    assert_eq!(ui::SettingsData::get(&stage.ui()).get_log_tail_lines(), typed);
    assert_eq!(stage.focused(), SettingsItem::LogTailLines);
}
