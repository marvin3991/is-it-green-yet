//! 錯誤說明、資料夾與顯示語言。

use std::path::Path;

use iigy_core::CoreError;
use iigy_win::{display_language, folders, os_error};

/// 系統沒有說明的錯誤碼和 .NET 的 `Win32Exception` 比對；有說明的跟著 Windows 的顯示語言，不能寫成固定的資料。
#[test]
fn 沒有說明的錯誤碼和dotnet一樣() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/tests/golden/unknown_os_errors.jsonl");
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let line: serde_json::Value = serde_json::from_str(line).unwrap();
        let code = line["code"].as_i64().unwrap() as i32;
        assert_eq!(os_error::message(code.cast_unsigned()), line["message"].as_str().unwrap(), "{code}");
    }
}

#[test]
fn 有說明的錯誤碼去掉結尾的換行() {
    const ERROR_NO_SUCH_LOGON_SESSION: u32 = 1312;
    for code in [2, 5, ERROR_NO_SUCH_LOGON_SESSION] {
        let error = os_error::from_code(code);
        let CoreError::Os { code: stored, message } = &error else { panic!("{error:?}") };
        assert_eq!(stored.cast_unsigned(), code);
        assert!(!message.is_empty() && !message.starts_with("Unknown error"), "{message:?}");
        assert_eq!(message.trim_end(), message);
        // 標準函式庫用同一個系統函式，後面多了錯誤碼。
        let std = std::io::Error::from_raw_os_error(*stored).to_string();
        assert_eq!(std, format!("{message} (os error {code})"));
    }
}

#[test]
fn 資料夾在local_app_data底下() {
    // 只看路徑，不讀裡面的東西。
    let local = folders::local_app_data().unwrap();
    assert!(local.is_absolute() && local.is_dir(), "{}", local.display());
    let paths = folders::default_app_paths().unwrap();
    assert_eq!(paths.root_directory(), local.join("IsItGreenYet"));
    let preview = folders::app_paths_in("IsItGreenYet-Preview").unwrap();
    assert_eq!(preview.root_directory(), local.join("IsItGreenYet-Preview"));
}

#[test]
fn 問得到顯示語言() {
    let name = display_language::display_culture().expect("a display language");
    // BCP 47 的樣子，例如 zh-TW。
    assert!(name.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric())), "{name}");
}
