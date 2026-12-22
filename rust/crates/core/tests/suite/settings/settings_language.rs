//! SettingsLanguageTests.cs：settings.json 的 `language`（`zh-Hant`／`en`）。既有使用者（有設定檔、沒有這個欄位）預設繁體中文，
//! 第一次執行（沒有設定檔）依 Windows 顯示語言；不認得的值退回預設。
//!
//! 沒有移植：`不認得的列舉值在Normalized修正`、`顯示語言不能是null`，以及 `儲存的語言值` 裡 `(AppLanguage)99` 的那一筆
//! （這些值在 Rust 寫不出來）。

use std::fs;

use iigy_core::localization::AppLanguage;
use iigy_core::models::{AppSettings, AuthMode};
use iigy_core::settings::SettingsService;
use iigy_test_support::TempWorkspace;

use super::{read_saved_json, service_in, write_settings_in};

const DISPLAY_CULTURES: [&str; 4] = ["zh-TW", "zh-CN", "en-US", "ja-JP"];

fn first_run_language(display_culture: &str) -> AppLanguage {
    AppLanguage::from_display_culture(Some(display_culture))
}

fn load(service: &mut SettingsService) -> AppSettings {
    service.load().expect("load never fails")
}

fn backups(workspace: &TempWorkspace) -> usize {
    fs::read_dir(workspace.root())
        .expect("workspace")
        .filter(|entry| entry.as_ref().expect("entry").path().extension().is_some_and(|extension| extension == "bak"))
        .count()
}

#[test]
fn 第一次執行依Windows顯示語言() {
    for (display, expected) in [
        ("zh-TW", AppLanguage::TraditionalChinese),
        ("zh-CN", AppLanguage::TraditionalChinese),
        ("en-US", AppLanguage::English),
        ("ja-JP", AppLanguage::English),
    ] {
        let workspace = TempWorkspace::new();
        let mut service = service_in(&workspace, first_run_language(display));

        assert_eq!(load(&mut service).language, expected, "{display}");
        assert_eq!(service.peek_language(), expected, "{display}");
        assert!(!workspace.paths().settings_path().exists());
    }
}

#[test]
fn 既有使用者的設定檔沒有語言欄位時是繁體中文() {
    for display in DISPLAY_CULTURES {
        let workspace = TempWorkspace::new();
        let mut service = write_settings_in(&workspace, r#"{ "authMode": "pat" }"#, first_run_language(display));

        let settings = load(&mut service);

        assert_eq!(settings.language, AppLanguage::TraditionalChinese, "{display}");
        assert_eq!(settings.auth_mode, AuthMode::Pat);
        assert_eq!(service.peek_language(), AppLanguage::TraditionalChinese, "{display}");
    }
}

#[test]
fn 讀語言欄位不認得的值退回預設() {
    for (value, expected) in [
        (r#""en""#, AppLanguage::English),
        (r#""zh-Hant""#, AppLanguage::TraditionalChinese),
        (r#""EN""#, AppLanguage::TraditionalChinese),
        (r#""en-US""#, AppLanguage::TraditionalChinese),
        (r#""zh-TW""#, AppLanguage::TraditionalChinese),
        (r#""fr""#, AppLanguage::TraditionalChinese),
        (r#""""#, AppLanguage::TraditionalChinese),
        ("1", AppLanguage::TraditionalChinese),
        ("null", AppLanguage::TraditionalChinese),
        (r#"{ "a": 1 }"#, AppLanguage::TraditionalChinese),
        (r#"["en"]"#, AppLanguage::TraditionalChinese),
    ] {
        let workspace = TempWorkspace::new();
        // 英文的顯示語言：確認退回的是「既有使用者」的預設（繁體中文），不是第一次執行的規則。
        let json = format!(r#"{{ "language": {value}, "logTailLines": 300 }}"#);
        let mut service = write_settings_in(&workspace, &json, AppLanguage::English);

        let settings = load(&mut service);

        assert_eq!(settings.language, expected, "{value}");
        // 一個欄位寫錯不影響其他欄位，也不算損毀。
        assert_eq!(settings.log_tail_lines, 300, "{value}");
        assert_eq!(service.last_recovery_backup_path(), None);
        assert_eq!(service.peek_language(), expected, "{value}");
    }
}

#[test]
fn 儲存的語言值() {
    for (language, json) in [(AppLanguage::English, "en"), (AppLanguage::TraditionalChinese, "zh-Hant")] {
        let workspace = TempWorkspace::new();
        let mut service = service_in(&workspace, AppLanguage::English);

        service.save(&AppSettings { language, ..AppSettings::default() }).expect("save");

        assert_eq!(read_saved_json(&workspace)["language"], json);
        assert_eq!(load(&mut service).language, language);
    }
}

#[test]
fn 第一次執行的預設語言儲存後下次照樣讀到() {
    let workspace = TempWorkspace::new();
    let mut first = service_in(&workspace, AppLanguage::English);
    let settings = load(&mut first);
    first.save(&settings).expect("save");

    // 之後 Windows 換成中文也不影響：設定檔已經存在，以設定檔為準。
    let mut second = service_in(&workspace, AppLanguage::TraditionalChinese);
    assert_eq!(load(&mut second).language, AppLanguage::English);
}

#[test]
fn 偷看語言不改動損毀的設定檔() {
    let workspace = TempWorkspace::new();
    let mut service = write_settings_in(&workspace, "{ not json", AppLanguage::English);

    assert_eq!(service.peek_language(), AppLanguage::TraditionalChinese);
    assert!(workspace.paths().settings_path().exists());
    assert_eq!(backups(&workspace), 0);

    // load 照原本的規則改名保留、回到預設（既有使用者：繁體中文）。
    assert_eq!(load(&mut service).language, AppLanguage::TraditionalChinese);
    assert!(service.last_recovery_backup_path().is_some());
}

/// 語言欄位正確、其他欄位的型別錯了：`load` 讀整份失敗，視為損毀、改名保留、回到預設（繁體中文）。
/// 偷看語言要得到同一個結果，否則最早期的錯誤訊息（建立資料夾、開啟快取資料庫失敗）是英文，之後整個 App 是中文。
#[test]
fn 偷看語言和Load一樣把其他欄位型別錯誤的設定檔當成損毀() {
    for json in [
        r#"{ "language": "en", "alwaysOnTop": "yes" }"#,
        r#"{ "language": "en", "logTailLines": "300" }"#,
        r#"{ "language": "en", "window": 5 }"#,
        r#"{ "language": "en", "filters": { "repos": "octo-org/sample-app" } }"#,
    ] {
        let workspace = TempWorkspace::new();
        let mut service = write_settings_in(&workspace, json, AppLanguage::English);

        assert_eq!(service.peek_language(), AppLanguage::TraditionalChinese, "{json}");
        assert!(workspace.paths().settings_path().exists());
        assert_eq!(backups(&workspace), 0);

        assert_eq!(load(&mut service).language, AppLanguage::TraditionalChinese, "{json}");
        assert!(service.last_recovery_backup_path().is_some());
    }
}
