//! Services/*Tests.cs：settings.json 的讀寫。
#![allow(non_snake_case)]

mod settings_language;
mod settings_service;

use std::fs;
use std::path::PathBuf;

use iigy_core::localization::AppLanguage;
use iigy_core::settings::SettingsService;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_test_support::{ManualClock, TAIPEI, TempWorkspace};
use serde_json::Value;

/// 2026-10-24 02:00:00 UTC，台北時間 10:00:00。
fn service_in(workspace: &TempWorkspace, first_run_language: AppLanguage) -> SettingsService {
    let now = DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO);
    SettingsService::new(workspace.paths().settings_path(), ManualClock::with_offset(now, TAIPEI), first_run_language)
}

/// 寫好設定檔再建立服務。
fn write_settings_in(workspace: &TempWorkspace, json: &str, first_run_language: AppLanguage) -> SettingsService {
    fs::write(workspace.paths().settings_path(), json).expect("settings.json");
    service_in(workspace, first_run_language)
}

fn read_saved_json(workspace: &TempWorkspace) -> Value {
    let text = fs::read_to_string(workspace.paths().settings_path()).expect("settings.json");
    serde_json::from_str(&text).expect("valid JSON")
}

/// 資料夾裡 settings.json 與它的備份、暫存檔。
fn settings_files(workspace: &TempWorkspace) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(workspace.root())
        .expect("workspace")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("settings.json")))
        .collect();
    files.sort();
    files
}
