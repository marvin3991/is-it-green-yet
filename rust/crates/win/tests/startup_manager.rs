//! 開機自動啟動。登錄檔用這個測試專用的機碼，不碰真正的 Run。

mod support;

use std::path::Path;

use iigy_core::CoreError;
use iigy_core::localization::AppLanguage;
use iigy_win::startup_manager::{
    RUN_KEY_PATH, VALUE_NAME, build_command, evaluate, parse, points_to_missing_executable,
};
use iigy_win::{StartupManager, StartupState};
use support::unique_suffix;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegDeleteTreeW, RegSetKeyValueW,
};

const VALUE: &str = "IsItGreenYet";

/// 測試專用的機碼，丟掉時整個刪除。
struct TestKey(String);

impl TestKey {
    fn new() -> Self {
        Self(format!(r"Software\IsItGreenYet{}", unique_suffix()))
    }

    fn manager(&self) -> StartupManager {
        StartupManager::new(self.0.as_str(), VALUE)
    }

    fn set_raw(&self, kind: REG_VALUE_TYPE, data: &[u8]) {
        // SAFETY: 名稱以 0 結尾；資料的長度就是傳進去的長度。
        let result = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(&self.0).as_ptr(),
                wide(VALUE).as_ptr(),
                kind,
                data.as_ptr().cast(),
                data.len() as u32,
            )
        };
        assert_eq!(result, ERROR_SUCCESS);
    }

    fn set(&self, kind: REG_VALUE_TYPE, text: &str) {
        let data: Vec<u8> = wide(text).into_iter().flat_map(u16::to_le_bytes).collect();
        self.set_raw(kind, &data);
    }
}

impl Drop for TestKey {
    fn drop(&mut self) {
        // SAFETY: 名稱以 0 結尾。只刪這個測試自己的機碼。
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(&self.0).as_ptr()) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn existing() -> String {
    std::env::current_exe().unwrap().to_str().unwrap().to_owned()
}

/// 和 C# 版逐行比對：值的解讀、切路徑、判斷 exe 還在不在。
#[test]
fn 值的解讀和dotnet版一樣() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/tests/golden/startup_values.jsonl");
    let golden = std::fs::read_to_string(path).unwrap();
    let mut differences = Vec::new();
    for line in golden.lines() {
        let line: serde_json::Value = serde_json::from_str(line).unwrap();
        let stored = line["stored"].as_str();
        let actual = (
            format!("{:?}", parse(stored)),
            format!("{:?}", evaluate(stored)),
            points_to_missing_executable(stored),
            build_command(stored.unwrap_or_default()),
        );
        let text = |name: &str| line[name].as_str().unwrap().to_owned();
        let expected = (text("parse"), text("evaluate"), line["missing"].as_bool().unwrap(), text("command"));
        if actual != expected {
            differences.push(format!("{stored:?}\n  .NET {expected:?}\n  Rust {actual:?}"));
        }
    }
    assert!(differences.is_empty(), "{}:\n{}", differences.len(), differences.join("\n"));
}

#[test]
fn 正式的位置與名稱() {
    assert_eq!(RUN_KEY_PATH, r"Software\Microsoft\Windows\CurrentVersion\Run");
    assert_eq!(VALUE_NAME, "IsItGreenYet");
    assert_eq!(StartupManager::default(), StartupManager::new(RUN_KEY_PATH, VALUE_NAME));
}

#[test]
fn 啟用寫入目前的exe並帶參數() {
    let key = TestKey::new();
    let manager = key.manager();
    assert_eq!(manager.get_state(), StartupState::Disabled);

    manager.set_enabled(true).unwrap();

    assert_eq!(manager.get_state(), StartupState::Enabled);
    assert!(manager.is_enabled() && !manager.needs_rewrite());

    // 可以重複；停用之後再停用也不是錯誤。
    manager.set_enabled(true).unwrap();
    for _ in 0..2 {
        manager.set_enabled(false).unwrap();
        assert_eq!(manager.get_state(), StartupState::Disabled);
        assert!(!manager.is_enabled());
    }
}

#[test]
fn 沒有這個機碼時停用不是錯誤() {
    let key = TestKey::new();
    key.manager().set_enabled(false).unwrap();
    assert!(!key.manager().is_enabled());
}

#[test]
fn 舊格式算已啟用並要求改寫() {
    let key = TestKey::new();
    let manager = key.manager();
    key.set(REG_SZ, &format!("\"{}\"", existing()));
    assert_eq!(manager.get_state(), StartupState::EnabledLegacyFormat);
    assert!(manager.is_enabled() && manager.needs_rewrite());

    manager.set_enabled(true).unwrap();
    assert_eq!(manager.get_state(), StartupState::Enabled);
}

#[test]
fn 指向的exe不在了算沒啟用() {
    let key = TestKey::new();
    key.set(REG_SZ, &format!("\"{}.missing\" --tray", existing()));
    assert_eq!(key.manager().get_state(), StartupState::Disabled);
}

#[test]
fn 展開環境變數而且不是字串的值當成沒有() {
    let key = TestKey::new();
    let manager = key.manager();
    // 展開之後比原本長（C:\Program Files\Common Files）與比原本短（C:\Windows）的都要完整。
    key.set(REG_EXPAND_SZ, r"%CommonProgramFiles%\app.exe --tray");
    assert_eq!(manager.get_state(), StartupState::Enabled);
    key.set(REG_EXPAND_SZ, r#""%SystemRoot%\explorer.exe" --tray"#);
    assert_eq!(manager.get_state(), StartupState::Enabled);
    key.set(REG_EXPAND_SZ, r#""%SystemRoot%\no-such-program.exe" --tray"#);
    assert_eq!(manager.get_state(), StartupState::Disabled);

    key.set_raw(REG_DWORD, &1u32.to_le_bytes());
    assert_eq!(manager.get_state(), StartupState::Disabled);
    key.set(REG_SZ, "");
    assert_eq!(manager.get_state(), StartupState::Disabled);
}

#[test]
fn 沒有以0結尾的值照樣讀得到() {
    let key = TestKey::new();
    let text = format!("\"{}\" --tray", existing());
    let data: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    key.set_raw(REG_SZ, &data);
    assert_eq!(key.manager().get_state(), StartupState::Enabled);
}

#[test]
fn 寫入失敗時回可以直接顯示的訊息() {
    // HKCU 底下不能有這麼長的機碼名稱（上限 255 個字元），用它引發一個和權限無關的失敗。
    let manager = StartupManager::new(format!(r"Software\{}", "x".repeat(300)), VALUE);

    let chinese = manager.set_enabled_in(true, AppLanguage::TraditionalChinese).unwrap_err();
    let english = manager.set_enabled_in(false, AppLanguage::English).unwrap_err();

    let Some(CoreError::Os { message, .. }) = chinese.inner() else { panic!("{chinese:?}") };
    assert_eq!(chinese.to_string(), format!("設定開機自動啟動失敗：{message}"));
    assert_eq!(english.to_string(), format!("Couldn't set Start with Windows: {message}"));
    assert!(!manager.is_enabled());
}
