use std::fs;

use iigy_core::localization::AppLanguage;
use iigy_core::settings::SettingsService;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_test_support::{ManualClock, TempWorkspace};

use super::settings_read::{changed_lines, expected};
use super::{assert_same, lines};

#[test]
fn 設定檔的編碼判斷和csharp版相同() {
    let workspace = TempWorkspace::new();
    let path = workspace.paths().settings_path();
    let clock = ManualClock::new(DateTimeOffset::new((2026, 12, 23), (0, 0, 0), TimeSpan::ZERO));
    let differences: Vec<String> = lines("settings_encoding")
        .iter()
        .filter_map(|line| {
            let hex = line["bytes"].as_str().expect("bytes");
            let content: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex digits"))
                .collect();
            fs::write(&path, content).expect("settings.json");
            let mut service = SettingsService::new(&path, clock.clone(), AppLanguage::English);
            let peek = service.peek_language().code();
            let settings = service.load().expect("load");
            // 損毀的檔案會改名保留；C# 版在同一種情況是 JsonException。
            let actual = match service.last_recovery_backup_path() {
                Some(_) => Err("JsonException"),
                None => Ok(changed_lines(&settings)),
            };
            (actual != expected(line) || peek != line["peek"]).then(|| format!("{actual:?}, {peek} != {line}"))
        })
        .collect();

    assert_same("settings_encoding", &differences);
}
