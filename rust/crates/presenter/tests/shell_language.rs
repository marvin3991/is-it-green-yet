//! 換成英文時的啟動、系統匣、提示與錯誤訊息。會改整個行程共用的目前語言，所以自己一個測試執行檔，也一次只跑一個。
#![allow(non_snake_case)]

#[path = "suite/shell_support.rs"]
mod shell_support;
#[path = "suite/snapshots.rs"]
mod snapshots;

use std::fs;
use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::app_paths::AppPaths;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::models::ConnectionIssue;
use iigy_core::notifications::{ToastContent, ToastTone};
use iigy_core::time::TimeSpan;
use iigy_presenter::app_startup::{LaunchOutcome, apply_language, launch, shut_down};
use iigy_presenter::toast::ToastWindow;
use iigy_presenter::tray::{TrayIconController, TrayMenuEntry};
use iigy_test_support::{ManualClock, TempWorkspace};
use parking_lot::{Mutex, MutexGuard};
use shell_support::{FakeShell, Setup};
use snapshots::{snapshot, summary, updated_at};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// 開始時是繁體中文。
fn chinese() -> MutexGuard<'static, ()> {
    let guard = ONE_AT_A_TIME.lock();
    localization::set_current(AppLanguage::TraditionalChinese);
    guard
}

#[test]
fn 第一次執行依顯示語言_而且寫進設定檔() {
    for (culture, expected, code) in [
        (Some("en-US"), AppLanguage::English, "en"),
        (None, AppLanguage::English, "en"),
        (Some("zh-CN"), AppLanguage::TraditionalChinese, "zh-Hant"),
    ] {
        let _one = chinese();
        let (mut shell, mut setup) = (FakeShell::default(), Setup::new());

        let options = setup.launch(culture, &[]);
        let launched = launch(&mut shell, options, &mut setup.errors);

        assert_eq!(launched.host.as_ref().unwrap().settings().language, expected);
        assert_eq!(localization::current(), expected);
        assert!(setup.settings_json().contains(&format!("\"language\": \"{code}\"")), "{}", setup.settings_json());
        shut_down(&mut shell, launched.host, &setup.errors);
    }
}

#[test]
fn 讀到設定之前的錯誤也用設定的語言() {
    let _one = chinese();
    let mut setup = Setup::new();
    fs::write(setup.workspace.paths().settings_path(), "{ \"language\": \"en\" }").unwrap();
    fs::create_dir(setup.workspace.paths().cache_db_path()).unwrap();
    let options = setup.launch(Some("zh-TW"), &[]);

    let launched = launch(&mut FakeShell::default(), options, &mut setup.errors);

    let LaunchOutcome::Failed(error_box) = launched.outcome else { panic!("started") };
    let english = localization::of(AppLanguage::English).startup_database_failed;
    assert!(error_box.message.starts_with(english.split("{0}").next().unwrap()), "{}", error_box.message);
}

#[test]
fn 資料夾建不起來時沒有設定檔_用顯示語言() {
    let _one = chinese();
    let mut setup = Setup::new();
    let blocked = setup.workspace.root().join("blocked");
    fs::write(&blocked, "file").unwrap();
    let mut options = setup.launch(Some("en-GB"), &[]);
    options.paths = AppPaths::new(blocked);

    let launched = launch(&mut FakeShell::default(), options, &mut setup.errors);

    let LaunchOutcome::Failed(error_box) = launched.outcome else { panic!("started") };
    let english = localization::of(AppLanguage::English).startup_folder_failed;
    assert!(error_box.message.starts_with(english.split("{0}").next().unwrap()), "{}", error_box.message);
}

#[test]
fn 換語言回報有沒有改變() {
    let _one = chinese();

    assert!(!apply_language(AppLanguage::TraditionalChinese));
    assert!(apply_language(AppLanguage::English));
    assert!(!apply_language(AppLanguage::English));
    assert_eq!(localization::current(), AppLanguage::English);
}

#[test]
fn 系統匣的選單與說明文字() {
    let _one = chinese();
    let mut tray = TrayIconController::new(ManualClock::new(updated_at()));
    let offline = snapshot(summary(2, 1, ConnectionIssue::OFFLINE), Some("離線"));
    let _ = tray.apply_snapshot(&offline);

    apply_language(AppLanguage::English);
    let update = tray.refresh_language();

    // 原因行由引擎產生，下一份快照才是新的語言。
    let text = "IsItGreenYet\n2 in progress · 1 failed · Updated 02:07\n離線";
    assert_eq!((update.badge, update.tooltip.as_deref()), (None, Some(text)));
    let english = localization::of(AppLanguage::English);
    let texts: Vec<&str> = TrayIconController::menu(true)
        .iter()
        .filter_map(|entry| match entry {
            TrayMenuEntry::Item { text, .. } => Some(*text),
            TrayMenuEntry::Separator => None,
        })
        .collect();
    let expected = [
        english.tray_open,
        english.tray_refresh,
        english.tray_resume,
        english.common_repo_manager,
        english.common_settings,
        english.common_open_folder,
        english.tray_exit,
    ];
    assert_eq!(texts, expected);
}

#[test]
fn 開著的提示只有標頭跟著換() {
    let _one = chinese();
    let workspace = TempWorkspace::new();
    let clock = ManualClock::new(updated_at());
    let error_log = Arc::new(ErrorLog::new(workspace.root(), Arc::new(SecretRedactor::new()), clock.clone()));
    let mut toast = ToastWindow::new(error_log, clock);
    toast.present(ToastContent {
        title: "有新版本：9.9.9".to_owned(),
        lines: Vec::new(),
        more_text: None,
        tone: ToastTone::Neutral,
        duration: TimeSpan::from_secs(5),
        open_url: None,
    });

    apply_language(AppLanguage::English);

    let view = toast.view().unwrap();
    let english = localization::of(AppLanguage::English);
    assert_eq!((view.app_icon_name, view.close_text), (english.toast_app_icon, english.common_close));
    assert_eq!(view.title, "有新版本：9.9.9");
}

#[test]
fn 錯誤訊息用輪到時的語言() {
    let _one = chinese();
    let mut setup = Setup::new();
    let out_of_memory = CoreError::Os { code: 14, message: "out of memory".to_owned() };

    apply_language(AppLanguage::English);
    let message = setup.errors.unexpected_message(&CoreError::Panic("boom".to_owned()));
    let _ = setup.errors.report(out_of_memory);
    let notice = setup.errors.exit_notice().unwrap();

    let english = localization::of(AppLanguage::English);
    assert!(message.starts_with(english.error_unexpected_with_log.split("{0}").next().unwrap()), "{message}");
    assert!(notice.starts_with(english.error_unrecoverable_with_log.split("{0}").next().unwrap()), "{notice}");
}
