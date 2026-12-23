use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::localization::write_text::ConfirmText;
use iigy_core::models::{AuthMode, ConnectionIssue};
use iigy_presenter::dialogs::{ConfirmDialogView, ErrorDialogView, NoticesDialogView};
use iigy_presenter::repo_manager_view_model::{RepoManagerWindow, column_labels};
use iigy_presenter::settings_view_model::{PatText, SettingsControl, SettingsWindow};
use serde_json::json;

use super::Language;
use super::settings_world::{SettingsWorld, auth_snapshot, repo_snapshot};

/// 檢查連線與錯誤的訊息是當時的結果，維持原本的語言；其他算出來的文字重讀就是新的語言。
#[test]
fn 設定頁開著時換語言() {
    let language = Language::exclusive();
    let mut world = SettingsWorld::new();
    world.latest_snapshot = Some(auth_snapshot(AuthStatus::Unauthorized, TokenSource::None, ConnectionIssue::NONE));
    let mut window = SettingsWindow::new(&world);
    assert!(window.press(SettingsControl::CheckConnection).is_some());
    assert!(window.edit(|draft| draft.auth_mode = AuthMode::Pat).is_none());
    assert!(window.save(&mut world, None, PatText::new("pat one".to_owned())).is_none());
    let before = window.view();
    let labels = SettingsControl::TAB_ORDER.map(SettingsControl::label);

    language.switch(&json!("English"));

    let after = window.view();
    assert_eq!(after.account_text, "Not signed in");
    assert_ne!(after.token_source_text, before.token_source_text);
    assert_ne!(after.pat_hint, before.pat_hint);
    assert_ne!(after.version_label, before.version_label);
    assert_ne!((after.title, after.auth_method_text), (before.title, before.auth_method_text));
    assert_ne!(SettingsControl::TAB_ORDER.map(SettingsControl::label), labels);
    // 「語言／Language」兩種語言都看得懂，選項用自己的語言。
    let own = [SettingsControl::English, SettingsControl::TraditionalChinese].map(SettingsControl::label);
    assert_eq!(own, ["English", "繁體中文"]);
    assert_eq!(after.connection_text, before.connection_text);
    assert_eq!(after.error_text, before.error_text);
    assert_eq!(after.draft, before.draft);
}

#[test]
fn repo管理頁開著時換語言() {
    let language = Language::exclusive();
    let world = SettingsWorld::new();
    let mut window = RepoManagerWindow::new(&world);
    window.on_snapshot(&world, repo_snapshot(Vec::new(), true));
    let columns = column_labels();

    language.switch(&json!("English"));
    window.refresh_language();

    assert_eq!(window.view().count_text, "0 repos · 0 monitored · 0 skipped");
    assert!(column_labels().iter().flatten().all(|label| label.is_ascii()));
    assert_eq!(column_labels().map(|column| column.len()), columns.map(|column| column.len()));
}

#[test]
fn 對話框開著時換語言_確認對話框維持按下當時的文字() {
    let language = Language::exclusive();
    let mut error = ErrorDialogView::new("IsItGreenYet", "無法啟動。");
    let mut notices = NoticesDialogView::new();
    let confirm = ConfirmDialogView::new(&ConfirmText {
        title: "重跑？",
        target: String::new(),
        body: String::new(),
        confirm_label: "重跑",
        cancel_label: "不要",
        danger: false,
    });
    let content = notices.message.clone();

    language.switch(&json!("English"));
    error.refresh_language();
    notices.refresh_language();

    assert_eq!((error.title.as_str(), error.message.as_str()), ("IsItGreenYet", "無法啟動。"));
    assert_eq!((error.ok_label.as_str(), error.message_name.is_ascii()), ("OK", true));
    assert_eq!((notices.close_label.as_str(), notices.title.is_ascii()), ("Close", true));
    assert_eq!(notices.message, content);
    assert_eq!((confirm.confirm_label.as_str(), confirm.cancel_label.as_str()), ("重跑", "不要"));
}
