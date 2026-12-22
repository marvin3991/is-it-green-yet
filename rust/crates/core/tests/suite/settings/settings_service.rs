//! SettingsServiceTests.cs。
//!
//! 沒有移植：`建構子拒絕空白路徑` 的 null、`儲存null設定時丟出例外`、`列舉值超出定義範圍時回預設`、
//! `正規化時程式設定的null清單與null物件不會丟例外`（這些值在 Rust 寫不出來）。

use std::fs::{self, File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Command;

use iigy_core::CoreError;
use iigy_core::engine::UpdateCheckRecord;
use iigy_core::error::attempt;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::models::{AppSettings, AuthMode, DisplayState, FilterPreferences, RefreshMode, WindowPlacement};
use iigy_core::settings::SettingsService;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_test_support::{ManualClock, TempWorkspace};
use serde_json::{Value, json};

use super::{read_saved_json, service_in, settings_files, write_settings_in};

/// 和預設值都不同，讀回預設值就看得出來。
const HEALTHY_SETTINGS_JSON: &str = r#"{ "authMode": "pat", "language": "en", "logTailLines": 777 }"#;

const BROKEN_JSON: &str = "{ 這不是合法 JSON";

/// Win32 的共用模式（`FileShare`）。
const SHARE_NONE: u32 = 0;
const SHARE_READ: u32 = 1;
const SHARE_READ_WRITE: u32 = 3;
const SHARE_DELETE: u32 = 4;

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn service(workspace: &TempWorkspace) -> SettingsService {
    service_in(workspace, AppLanguage::TraditionalChinese)
}

fn write_settings(workspace: &TempWorkspace, json: &str) -> SettingsService {
    write_settings_in(workspace, json, AppLanguage::TraditionalChinese)
}

fn load(service: &mut SettingsService) -> AppSettings {
    service.load().expect("load never fails")
}

/// spec §14.2 的預設值。
fn assert_spec_defaults(settings: &AppSettings) {
    assert_defaults(settings, true);
}

/// `check_for_updates`：讀不到設定檔而且原檔留著時是 `false`，其他情況是預設的 `true`。
fn assert_defaults(settings: &AppSettings, check_for_updates: bool) {
    let expected = AppSettings {
        auth_mode: AuthMode::GhCli,
        ignore_gh_token_env: false,
        include_forks: false,
        include_collaborator_repos: false,
        refresh_mode: RefreshMode::Auto,
        previous_refresh_mode: RefreshMode::Auto,
        notify_tracked_failure: true,
        notify_my_run_success: true,
        notify_watched_run_done: true,
        failure_toast_seconds: 12,
        success_toast_seconds: 5,
        log_tail_lines: 200,
        always_on_top: false,
        run_at_startup: false,
        minimize_to_tray: true,
        allow_write_actions: false,
        check_for_updates,
        last_update_check_utc: None,
        last_notified_version: None,
        language: AppLanguage::TraditionalChinese,
        window: WindowPlacement { left: None, top: None, width: 1000.0, height: 640.0, maximized: false },
        filters: FilterPreferences {
            repos: Vec::new(),
            workflows: Vec::new(),
            events: Vec::new(),
            statuses: Vec::new(),
            branches: Vec::new(),
            actors: Vec::new(),
            attention_only: false,
        },
    };
    assert_eq!(settings, &expected);
}

/// 模擬其他程式開著設定檔。
fn open_as_other_program(path: &Path, write: bool, share: u32) -> File {
    OpenOptions::new().read(true).write(write).share_mode(share).open(path).expect("settings.json")
}

/// 設定檔被其他程式開著（不共用）時讀一次，離開時已經放開。
fn load_while_locked(workspace: &TempWorkspace) -> (SettingsService, AppSettings) {
    let mut service = write_settings(workspace, HEALTHY_SETTINGS_JSON);
    let settings = {
        let _holder = open_as_other_program(&workspace.paths().settings_path(), false, SHARE_NONE);
        load(&mut service)
    };
    assert!(service.load_failed_file_kept());
    (service, settings)
}

/// 用 icacls 拒絕所有人的某個權限；離開時從設定檔與它的備份拿掉，暫存資料夾才清得掉。
struct Deny<'a>(&'a TempWorkspace);

/// Everyone 的 SID，不受顯示語言影響。
const EVERYONE: &str = "*S-1-1-0";

impl<'a> Deny<'a> {
    fn on_settings_file(workspace: &'a TempWorkspace, rights: &str) -> Self {
        icacls(&workspace.paths().settings_path(), &["/deny", &format!("{EVERYONE}:({rights})")]);
        Self(workspace)
    }
}

impl Drop for Deny<'_> {
    fn drop(&mut self) {
        for path in settings_files(self.0) {
            icacls(&path, &["/remove:d", EVERYONE]);
        }
    }
}

fn icacls(path: &Path, args: &[&str]) {
    let output = Command::new("icacls").arg(path).args(args).output().expect("icacls");
    assert!(output.status.success(), "icacls {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

fn property_names(value: &Value) -> Vec<&str> {
    let mut names: Vec<&str> = value.as_object().expect("object").keys().map(String::as_str).collect();
    names.sort_unstable();
    names
}

// ── 沿用 SAM 的案例（改成本專案欄位）────────────────────────────────

#[test]
fn 設定檔不存在時回傳預設值且不建立檔案() {
    let workspace = TempWorkspace::new();
    let mut service = service(&workspace);

    let settings = load(&mut service);

    assert_spec_defaults(&settings);
    assert!(!workspace.paths().settings_path().exists());
    assert_eq!(service.last_recovery_backup_path(), None);
}

#[test]
fn 儲存後可以原樣讀回() {
    let workspace = TempWorkspace::new();
    let mut service = service(&workspace);
    let settings = AppSettings {
        auth_mode: AuthMode::Pat,
        ignore_gh_token_env: true,
        include_forks: true,
        include_collaborator_repos: true,
        refresh_mode: RefreshMode::Paused,
        previous_refresh_mode: RefreshMode::Minutes5,
        notify_tracked_failure: false,
        notify_my_run_success: false,
        notify_watched_run_done: false,
        failure_toast_seconds: 30,
        success_toast_seconds: 8,
        log_tail_lines: 1000,
        always_on_top: true,
        run_at_startup: true,
        minimize_to_tray: false,
        allow_write_actions: true,
        check_for_updates: false,
        last_update_check_utc: Some(DateTimeOffset::new((2026, 11, 4), (12, 34, 56), TimeSpan::ZERO)),
        last_notified_version: Some("0.3.0".to_owned()),
        language: AppLanguage::English,
        // 主螢幕左邊的副螢幕座標是負的，要原樣保留。
        window: WindowPlacement { left: Some(-1280.5), top: Some(40.0), width: 1440.0, height: 900.0, maximized: true },
        filters: FilterPreferences {
            repos: strings(&["octo-org/sample-app"]),
            workflows: strings(&["CI", "Lint"]),
            events: strings(&["push", "pull_request"]),
            statuses: strings(&[DisplayState::Failure.name(), DisplayState::InProgress.name()]),
            branches: strings(&["main", "feature/a#1"]),
            actors: strings(&["alice"]),
            attention_only: true,
        },
    };

    service.save(&settings).expect("save");
    let loaded = load(&mut service);

    assert_eq!(loaded, settings);
    assert_eq!(loaded.filters.statuses, ["Failure", "InProgress"]);
    assert_eq!(service.last_recovery_backup_path(), None);
}

#[test]
fn 儲存後不會留下暫存檔() {
    let workspace = TempWorkspace::new();

    service(&workspace).save(&AppSettings::default()).expect("save");

    assert_eq!(settings_files(&workspace), [workspace.paths().settings_path()]);
}

#[test]
fn 設定檔內容損毀時改名保留並回落到預設值() {
    let workspace = TempWorkspace::new();
    let mut service = write_settings(&workspace, BROKEN_JSON);

    let settings = load(&mut service);

    assert_spec_defaults(&settings);
    let backup = service.last_recovery_backup_path().expect("backup");
    assert_eq!(fs::read_to_string(backup).expect("backup"), BROKEN_JSON);
    assert!(!workspace.paths().settings_path().exists());
}

// ── 讀不到設定檔（其他程式開著、權限不足）──────────────────────────

#[test]
fn 其他程式開著而且不允許刪除時回預設值_原檔不動() {
    for (write, share) in [(false, SHARE_NONE), (true, SHARE_NONE), (true, SHARE_READ), (true, SHARE_READ_WRITE)] {
        let workspace = TempWorkspace::new();
        let path = workspace.paths().settings_path();
        let mut service = write_settings(&workspace, HEALTHY_SETTINGS_JSON);

        let settings = {
            let _holder = open_as_other_program(&path, write, share);
            load(&mut service)
        };

        // 讀不到使用者的選擇：這次執行不檢查新版本，否則可能違反「關閉後完全不送」。
        assert_defaults(&settings, false);
        assert_eq!(service.last_recovery_backup_path(), None);
        assert!(service.load_failed_file_kept(), "write: {write}, share: {share}");
        assert!(matches!(service.last_load_error(), Some(CoreError::Io(_))));
        assert_eq!(fs::read_to_string(&path).expect("settings.json"), HEALTHY_SETTINGS_JSON);
        assert_eq!(settings_files(&workspace), [path]);
    }
}

#[test]
fn 讀不到又改名失敗之後即使檔案放開了也拒絕儲存_原檔不動() {
    let workspace = TempWorkspace::new();
    let (service, settings) = load_while_locked(&workspace);

    assert!(matches!(service.save(&settings), Err(CoreError::Io(_))));

    let path = workspace.paths().settings_path();
    assert_eq!(fs::read_to_string(&path).expect("settings.json"), HEALTHY_SETTINGS_JSON);
    assert_eq!(settings_files(&workspace), [path]);
}

#[test]
fn 讀不到又改名失敗之後檔案還開著時也拒絕儲存_不留暫存檔() {
    let workspace = TempWorkspace::new();
    let path = workspace.paths().settings_path();
    let mut service = write_settings(&workspace, HEALTHY_SETTINGS_JSON);

    {
        let _holder = open_as_other_program(&path, false, SHARE_NONE);
        let settings = load(&mut service);

        assert!(matches!(service.save(&settings), Err(CoreError::Io(_))));
    }

    assert_eq!(settings_files(&workspace), [path]);
}

#[test]
fn 拒絕儲存的訊息依設定的語言說明重新啟動即可() {
    for language in [AppLanguage::TraditionalChinese, AppLanguage::English] {
        let workspace = TempWorkspace::new();
        let (service, _) = load_while_locked(&workspace);

        let error = service.save(&AppSettings { language, ..AppSettings::default() }).expect_err("refused");

        assert_eq!(error.to_string(), localization::of(language).settings_save_refused_file_kept);
    }
}

#[test]
fn 放開之後新的執行讀回原本的設定_可以照常儲存() {
    let workspace = TempWorkspace::new();
    load_while_locked(&workspace);

    let mut restarted = service(&workspace);
    let mut settings = load(&mut restarted);

    assert_eq!(settings.auth_mode, AuthMode::Pat);
    assert_eq!(settings.language, AppLanguage::English);
    assert_eq!(settings.log_tail_lines, 777);
    assert!(!restarted.load_failed_file_kept());
    assert!(restarted.last_load_error().is_none());

    settings.log_tail_lines = 300;
    restarted.save(&settings).expect("save");

    assert_eq!(load(&mut service(&workspace)).log_tail_lines, 300);
}

#[test]
fn 同一個物件放開之後再讀成功就不再拒絕儲存() {
    let workspace = TempWorkspace::new();
    let (mut service, _) = load_while_locked(&workspace);

    let mut settings = load(&mut service);

    assert_eq!(settings.log_tail_lines, 777);
    assert!(!service.load_failed_file_kept());
    assert!(service.last_load_error().is_none());

    settings.log_tail_lines = 300;
    service.save(&settings).expect("save");

    assert_eq!(load(&mut self::service(&workspace)).log_tail_lines, 300);
}

#[test]
fn 內容損毀時改名保留_不算留著原檔_可以照常儲存() {
    let workspace = TempWorkspace::new();
    let mut service = write_settings(&workspace, BROKEN_JSON);

    let settings = load(&mut service);

    assert!(service.last_recovery_backup_path().is_some());
    assert!(!service.load_failed_file_kept());
    assert!(service.last_load_error().is_none());

    service.save(&settings).expect("save");

    assert!(workspace.paths().settings_path().exists());
}

/// 不共用時讀不到（I/O 錯誤）；只共用讀取時讀得到、內容損毀（JSON 錯誤），但一樣改不了名。
#[test]
fn 內容損毀又被開著時這次拒絕儲存_下次啟動才改名保留() {
    for (share, expected_error) in [(SHARE_NONE, "IOException"), (SHARE_READ, "JsonException")] {
        let workspace = TempWorkspace::new();
        let path = workspace.paths().settings_path();
        let mut service = write_settings(&workspace, BROKEN_JSON);

        let settings = {
            let _holder = open_as_other_program(&path, false, share);
            load(&mut service)
        };

        assert!(service.load_failed_file_kept());
        assert_eq!(service.last_load_error().map(CoreError::type_name), Some(expected_error));
        assert!(!settings.check_for_updates);
        assert!(matches!(service.save(&settings), Err(CoreError::Io(_))));
        assert_eq!(fs::read_to_string(&path).expect("settings.json"), BROKEN_JSON);

        let mut restarted = self::service(&workspace);
        assert_spec_defaults(&load(&mut restarted));

        assert!(!restarted.load_failed_file_kept());
        let backup = restarted.last_recovery_backup_path().expect("backup");
        assert_eq!(fs::read_to_string(backup).expect("backup"), BROKEN_JSON);
    }
}

/// 既有行為：持有者允許刪除時改名成功，健康的檔案也被當成損毀，但有備份與橫幅，不是靜默遺失（docs/behavior.zh-TW.md 例外處理）。
#[test]
fn 其他程式開著但允許刪除時改名保留_可以儲存() {
    for (write, share) in
        [(false, SHARE_DELETE), (true, SHARE_READ | SHARE_DELETE), (true, SHARE_READ_WRITE | SHARE_DELETE)]
    {
        let workspace = TempWorkspace::new();
        let path = workspace.paths().settings_path();
        let mut service = write_settings(&workspace, HEALTHY_SETTINGS_JSON);

        {
            let _holder = open_as_other_program(&path, write, share);
            let settings = load(&mut service);

            assert_spec_defaults(&settings);
            assert!(!service.load_failed_file_kept());
            assert!(service.last_recovery_backup_path().is_some());
            assert!(!path.exists());

            service.save(&settings).expect("save");
        }

        assert!(path.exists());
        let backup = service.last_recovery_backup_path().expect("backup");
        assert_eq!(fs::read_to_string(backup).expect("backup"), HEALTHY_SETTINGS_JSON);
    }
}

#[test]
fn 其他程式開著但允許讀取時照常讀到設定() {
    for share in [SHARE_READ, SHARE_READ_WRITE, SHARE_READ_WRITE | SHARE_DELETE] {
        let workspace = TempWorkspace::new();
        let mut service = write_settings(&workspace, HEALTHY_SETTINGS_JSON);

        {
            let _holder = open_as_other_program(&workspace.paths().settings_path(), false, share);
            assert_eq!(load(&mut service).log_tail_lines, 777);
        }

        assert!(!service.load_failed_file_kept());
        assert_eq!(service.last_recovery_backup_path(), None);
    }
}

/// 持續性的讀取失敗不能永遠拒絕儲存：改名之後這次就能存，下次啟動讀得到（重新啟動救不了這種情況）。
#[test]
fn 權限拒絕讀取時照舊改名保留_可以儲存() {
    const READ_DATA: &str = "RD";
    let workspace = TempWorkspace::new();
    let mut service = write_settings(&workspace, HEALTHY_SETTINGS_JSON);
    let _deny = Deny::on_settings_file(&workspace, READ_DATA);

    let mut settings = load(&mut service);

    assert_spec_defaults(&settings);
    assert!(!service.load_failed_file_kept());
    assert!(service.last_recovery_backup_path().is_some());

    settings.log_tail_lines = 300;
    service.save(&settings).expect("save");

    assert_eq!(load(&mut self::service(&workspace)).log_tail_lines, 300);
}

/// 權限連改名都拒絕：重新啟動也一樣，拒絕儲存的話設定會永遠存不進去，所以放行；原檔會被覆蓋，只留 error.log 的原因。
/// 改名另外用不共用刪除的控制代碼擋住：行程開著備份與還原權限時（例如從 Git Bash 以系統管理員權限跑），
/// 權限擋不住改名，覆蓋則兩種情況都做得到。
#[test]
fn 權限拒絕完全控制時不拒絕儲存_不會永遠存不進去() {
    const FULL_CONTROL: &str = "F";
    let workspace = TempWorkspace::new();
    let mut service = write_settings(&workspace, HEALTHY_SETTINGS_JSON);
    let holder = open_as_other_program(&workspace.paths().settings_path(), false, SHARE_READ_WRITE);
    let _deny = Deny::on_settings_file(&workspace, FULL_CONTROL);

    let mut settings = load(&mut service);
    drop(holder);

    assert_spec_defaults(&settings);
    assert_eq!(service.last_recovery_backup_path(), None);
    let Some(CoreError::Io(error)) = service.last_load_error() else { panic!("{:?}", service.last_load_error()) };
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(!service.load_failed_file_kept());

    settings.log_tail_lines = 300;
    service.save(&settings).expect("save");

    assert_eq!(load(&mut self::service(&workspace)).log_tail_lines, 300);
}

#[test]
fn 正常讀取與設定檔不存在時都不算留著原檔() {
    let workspace = TempWorkspace::new();
    let mut service = service(&workspace);

    load(&mut service);

    assert!(!service.load_failed_file_kept());

    service.save(&AppSettings::default()).expect("save");
    load(&mut service);

    assert!(!service.load_failed_file_kept());
    assert!(service.last_load_error().is_none());
}

#[test]
fn 欄位缺漏時缺的部分使用預設值() {
    let workspace = TempWorkspace::new();
    let mut service = write_settings(&workspace, r#"{ "includeForks": true, "window": { "width": 1200 } }"#);

    let settings = load(&mut service);

    assert!(settings.include_forks);
    assert_eq!(settings.window.width, 1200.0);
    assert_eq!(settings.window.height, 640.0); // 預設值
    assert_eq!(settings.window.left, None);
    assert_eq!(settings.auth_mode, AuthMode::GhCli);
    assert_eq!(settings.refresh_mode, RefreshMode::Auto);
    assert_eq!(settings.failure_toast_seconds, 12);
    assert!(settings.minimize_to_tray);
    assert!(settings.filters.repos.is_empty());
    assert_eq!(service.last_recovery_backup_path(), None);
}

#[test]
fn 舊設定檔沒有allowWriteActions時是false() {
    let workspace = TempWorkspace::new();
    // 第一階段寫的設定檔：沒有這個欄位。
    let mut service = write_settings(&workspace, r#"{ "authMode": "pat", "includeForks": true, "refreshMode": "1m" }"#);

    let settings = load(&mut service);

    assert!(!settings.allow_write_actions);
    assert_eq!(settings.auth_mode, AuthMode::Pat);
    assert!(settings.include_forks);
    assert_eq!(settings.refresh_mode, RefreshMode::Minute1);
    assert_eq!(service.last_recovery_backup_path(), None);
}

#[test]
fn 舊設定檔沒有檢查新版本欄位時用預設值() {
    let workspace = TempWorkspace::new();
    // 這個功能之前寫的設定檔：三個欄位都沒有。
    let mut service = write_settings(&workspace, r#"{ "authMode": "pat", "allowWriteActions": true }"#);

    let settings = load(&mut service);

    assert!(settings.check_for_updates);
    assert_eq!(settings.last_update_check_utc, None);
    assert_eq!(settings.last_notified_version, None);
    assert_eq!(settings.auth_mode, AuthMode::Pat);
    assert!(settings.allow_write_actions);
    assert_eq!(service.last_recovery_backup_path(), None);
    assert!(!service.load_failed_file_kept());
}

#[test]
fn UpdateCheckRecord寫入後能往返() {
    let workspace = TempWorkspace::new();
    let mut service = service(&workspace);
    let checked_at = DateTimeOffset::new((2026, 11, 4), (12, 34, 56), TimeSpan::ZERO);
    let mut settings = AppSettings { log_tail_lines: 300, ..AppSettings::default() };

    UpdateCheckRecord { last_check_utc: Some(checked_at), last_notified_version: Some("0.3.0".to_owned()) }
        .apply_to(&mut settings);
    service.save(&settings).expect("save");
    let mut loaded = load(&mut service);

    assert_eq!(loaded.last_update_check_utc, Some(checked_at));
    assert_eq!(loaded.last_notified_version.as_deref(), Some("0.3.0"));
    // 只動這兩個欄位。
    assert!(loaded.check_for_updates);
    assert_eq!(loaded.log_tail_lines, 300);

    UpdateCheckRecord { last_check_utc: None, last_notified_version: None }.apply_to(&mut loaded);
    service.save(&loaded).expect("save");
    let cleared = load(&mut service);

    assert_eq!(cleared.last_update_check_utc, None);
    assert_eq!(cleared.last_notified_version, None);
    assert_eq!(service.last_recovery_backup_path(), None);
}

#[test]
fn 不合理的log行數會被修正回預設() {
    for stored in [19, 5001, 0, -1, i32::MAX] {
        let workspace = TempWorkspace::new();

        let settings = load(&mut write_settings(&workspace, &format!(r#"{{ "logTailLines": {stored} }}"#)));

        assert_eq!(settings.log_tail_lines, 200, "{stored}");
    }
}

#[test]
fn 篩選清單會去掉空白與重複() {
    let workspace = TempWorkspace::new();
    let mut service = write_settings(
        &workspace,
        r#"{
          "filters": {
            "repos": ["octo-org/sample-app", "", "   ", "octo-org/sample-app", "octo-org/other-app"],
            "branches": ["main", null, "Main", "main", "feature/x"]
          }
        }"#,
    );

    let filters = load(&mut service).filters;

    assert_eq!(filters.repos, ["octo-org/sample-app", "octo-org/other-app"]);
    // 分支名稱分大小寫，Main 與 main 是兩個分支。
    assert_eq!(filters.branches, ["main", "Main", "feature/x"]);
    assert_eq!(service.last_recovery_backup_path(), None);
}

#[test]
fn 認證方式不認得時回落到預設() {
    for stored in [r#""oauth""#, r#""Pat""#, r#""""#, "1", "null", r#"{ "mode": "pat" }"#] {
        let workspace = TempWorkspace::new();
        let mut service = write_settings(&workspace, &format!(r#"{{ "authMode": {stored}, "includeForks": true }}"#));

        let settings = load(&mut service);

        assert_eq!(settings.auth_mode, AuthMode::GhCli, "{stored}");
        // 只有這個欄位回落，整份設定不算損毀。
        assert!(settings.include_forks);
        assert_eq!(service.last_recovery_backup_path(), None);
    }
}

#[test]
fn 篩選清單為null時回落到空清單() {
    let workspace = TempWorkspace::new();
    let json = r#"{ "filters": { "repos": null, "actors": null, "attentionOnly": true } }"#;

    let filters = load(&mut write_settings(&workspace, json)).filters;

    assert!(filters.repos.is_empty());
    assert!(filters.actors.is_empty());
    assert!(filters.attention_only);
}

// ── 計畫指定的新增案例 ──────────────────────────────────────────────

const REFRESH_MODES: [(RefreshMode, &str); 5] = [
    (RefreshMode::Auto, "auto"),
    (RefreshMode::Seconds30, "30s"),
    (RefreshMode::Minute1, "1m"),
    (RefreshMode::Minutes5, "5m"),
    (RefreshMode::Paused, "paused"),
];

#[test]
fn refreshMode字串往返() {
    for (mode, json) in REFRESH_MODES {
        let workspace = TempWorkspace::new();
        let mut service = service(&workspace);

        service.save(&AppSettings { refresh_mode: mode, ..AppSettings::default() }).expect("save");

        assert_eq!(read_saved_json(&workspace)["refreshMode"], json);
        assert_eq!(load(&mut service).refresh_mode, mode);
        // 手寫的字串也讀得懂。
        let handwritten = load(&mut write_settings(&workspace, &format!(r#"{{ "refreshMode": "{json}" }}"#)));
        assert_eq!(handwritten.refresh_mode, mode);
    }
}

#[test]
fn 暫停時previousRefreshMode不可是paused() {
    let settings = AppSettings {
        refresh_mode: RefreshMode::Paused,
        previous_refresh_mode: RefreshMode::Paused,
        ..AppSettings::default()
    }
    .normalized();

    assert_eq!(settings.refresh_mode, RefreshMode::Paused);
    assert_eq!(settings.previous_refresh_mode, RefreshMode::Auto);
}

#[test]
fn 提示秒數超出範圍回預設() {
    for (failure, success, expected_failure, expected_success) in [
        (2, 5, 12, 5),   // 失敗提示低於 3
        (121, 5, 12, 5), // 失敗提示高於 120
        (12, 1, 12, 5),  // 成功提示低於 2
        (30, 61, 30, 5), // 成功提示高於 60，失敗提示在範圍內保留
        (0, 0, 12, 5),
        (-1, -1, 12, 5),
        (i32::MAX, i32::MIN, 12, 5),
    ] {
        let workspace = TempWorkspace::new();
        let json = format!(r#"{{ "failureToastSeconds": {failure}, "successToastSeconds": {success} }}"#);

        let settings = load(&mut write_settings(&workspace, &json));

        assert_eq!(settings.failure_toast_seconds, expected_failure, "{json}");
        assert_eq!(settings.success_toast_seconds, expected_success, "{json}");
    }
}

#[test]
fn 視窗尺寸小於下限回預設() {
    for (width, height, expected_width, expected_height) in [
        (599.0, 640.0, 1000.0, 640.0),
        (1000.0, 399.0, 1000.0, 640.0),
        (599.9, 399.9, 1000.0, 640.0),
        (1200.0, 300.0, 1200.0, 640.0), // 寬高各自判斷，合格的那一邊保留
        (0.0, 0.0, 1000.0, 640.0),
        (-800.0, -600.0, 1000.0, 640.0),
    ] {
        let workspace = TempWorkspace::new();
        let json = format!(r#"{{ "window": {{ "width": {width}, "height": {height} }} }}"#);

        let window = load(&mut write_settings(&workspace, &json)).window;

        assert_eq!((window.width, window.height), (expected_width, expected_height), "{json}");
    }
}

// ── 邊界與例外 ──────────────────────────────────────────────────────

#[test]
fn 提示秒數剛好在範圍邊界時保留() {
    for (failure, success) in [(3, 2), (120, 60)] {
        let settings =
            AppSettings { failure_toast_seconds: failure, success_toast_seconds: success, ..AppSettings::default() }
                .normalized();

        assert_eq!((settings.failure_toast_seconds, settings.success_toast_seconds), (failure, success));
    }
}

#[test]
fn log行數剛好在範圍邊界時保留() {
    for lines in [20, 5000] {
        let settings = AppSettings { log_tail_lines: lines, ..AppSettings::default() }.normalized();

        assert_eq!(settings.log_tail_lines, lines);
    }
}

fn normalized_window(window: WindowPlacement) -> WindowPlacement {
    AppSettings { window, ..AppSettings::default() }.normalized().window
}

#[test]
fn 視窗尺寸剛好等於下限時保留() {
    let window = normalized_window(WindowPlacement { width: 600.0, height: 400.0, ..WindowPlacement::default() });

    assert_eq!((window.width, window.height), (600.0, 400.0));
}

#[test]
fn 視窗數值不是有限數時回預設() {
    let window = normalized_window(WindowPlacement {
        left: Some(f64::NAN),
        top: Some(f64::INFINITY),
        width: f64::NAN,
        height: f64::INFINITY,
        maximized: false,
    });

    assert_eq!(window, WindowPlacement { left: None, top: None, width: 1000.0, height: 640.0, maximized: false });
}

#[test]
fn window與filters為null時回落到預設() {
    let workspace = TempWorkspace::new();
    let mut service = write_settings(&workspace, r#"{ "window": null, "filters": null }"#);

    let settings = load(&mut service);

    assert_spec_defaults(&settings);
    assert_eq!(service.last_recovery_backup_path(), None);
}

#[test]
fn previousRefreshMode字串往返() {
    for (mode, json) in REFRESH_MODES.into_iter().filter(|(mode, _)| *mode != RefreshMode::Paused) {
        let workspace = TempWorkspace::new();
        let mut service = service(&workspace);
        let settings =
            AppSettings { refresh_mode: RefreshMode::Paused, previous_refresh_mode: mode, ..AppSettings::default() };

        service.save(&settings).expect("save");

        assert_eq!(read_saved_json(&workspace)["previousRefreshMode"], json);
        assert_eq!(load(&mut service).previous_refresh_mode, mode);
    }
}

#[test]
fn 檔案裡的previousRefreshMode是paused時讀成自動() {
    let workspace = TempWorkspace::new();
    let mut service = write_settings(&workspace, r#"{ "refreshMode": "paused", "previousRefreshMode": "paused" }"#);

    let settings = load(&mut service);

    assert_eq!(settings.refresh_mode, RefreshMode::Paused);
    assert_eq!(settings.previous_refresh_mode, RefreshMode::Auto);
    assert_eq!(service.last_recovery_backup_path(), None);
}

#[test]
fn refreshMode不認得的值回落到自動() {
    for stored in [
        r#""10s""#,
        r#""Auto""#,
        r#""PAUSED""#,
        r#"" auto ""#,
        r#""""#,
        "2",
        "true",
        "null",
        r#"{ "value": "paused" }"#,
        r#"["paused"]"#,
    ] {
        let workspace = TempWorkspace::new();
        let json = format!(r#"{{ "refreshMode": {stored}, "previousRefreshMode": {stored}, "logTailLines": 300 }}"#);
        let mut service = write_settings(&workspace, &json);

        let settings = load(&mut service);

        assert_eq!(settings.refresh_mode, RefreshMode::Auto, "{stored}");
        assert_eq!(settings.previous_refresh_mode, RefreshMode::Auto, "{stored}");
        // 物件或陣列要整個跳過，後面的欄位照常讀到。
        assert_eq!(settings.log_tail_lines, 300, "{stored}");
        assert_eq!(service.last_recovery_backup_path(), None);
    }
}

#[test]
fn authMode字串往返() {
    for (mode, json) in [(AuthMode::GhCli, "ghCli"), (AuthMode::Pat, "pat")] {
        let workspace = TempWorkspace::new();
        let mut service = service(&workspace);

        service.save(&AppSettings { auth_mode: mode, ..AppSettings::default() }).expect("save");

        assert_eq!(read_saved_json(&workspace)["authMode"], json);
        assert_eq!(load(&mut service).auth_mode, mode);
    }
}

#[test]
fn 儲存的JSON使用camelCase與spec的欄位名稱() {
    let workspace = TempWorkspace::new();
    service(&workspace).save(&AppSettings::default()).expect("save");

    let root = read_saved_json(&workspace);

    assert_eq!(
        property_names(&root),
        [
            "allowWriteActions",
            "alwaysOnTop",
            "authMode",
            "checkForUpdates",
            "failureToastSeconds",
            "filters",
            "ignoreGhTokenEnv",
            "includeCollaboratorRepos",
            "includeForks",
            "language",
            "lastNotifiedVersion",
            "lastUpdateCheckUtc",
            "logTailLines",
            "minimizeToTray",
            "notifyMyRunSuccess",
            "notifyTrackedFailure",
            "notifyWatchedRunDone",
            "previousRefreshMode",
            "refreshMode",
            "runAtStartup",
            "successToastSeconds",
            "window",
        ]
    );
    assert_eq!(property_names(&root["window"]), ["height", "left", "maximized", "top", "width"]);
    assert_eq!(
        property_names(&root["filters"]),
        ["actors", "attentionOnly", "branches", "events", "repos", "statuses", "workflows"]
    );

    assert_eq!(root["authMode"], "ghCli");
    assert_eq!(root["refreshMode"], "auto");
    assert_eq!(root["previousRefreshMode"], "auto");
    assert_eq!(root["failureToastSeconds"], 12);
    // 沒有記錄過位置時寫成 null，而不是省略欄位。
    assert!(root["window"]["left"].is_null());
    assert!(root["filters"]["repos"].is_array());
}

#[test]
fn 儲存的檔案是UTF8無BOM且中文不跳脫() {
    let workspace = TempWorkspace::new();
    let mut service = service(&workspace);
    let filters = FilterPreferences { branches: strings(&["功能/登入"]), ..FilterPreferences::default() };

    service.save(&AppSettings { filters, ..AppSettings::default() }).expect("save");

    let bytes = fs::read(workspace.paths().settings_path()).expect("settings.json");
    assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
    assert!(String::from_utf8(bytes).expect("UTF-8").contains("功能/登入"));
    assert_eq!(load(&mut service).filters.branches, ["功能/登入"]);
}

#[test]
fn 有BOM的設定檔也能讀() {
    let workspace = TempWorkspace::new();
    let mut service = write_settings(&workspace, "\u{FEFF}{ \"includeForks\": true }");

    let settings = load(&mut service);

    assert!(settings.include_forks);
    assert_eq!(service.last_recovery_backup_path(), None);
}

#[test]
fn 手動編輯留下的註解結尾逗號與不認得的欄位都可以讀() {
    let workspace = TempWorkspace::new();
    let mut service = write_settings(
        &workspace,
        r#"{
          // 手動加的註解
          "futureOption": { "nested": [1, 2, 3] },
          "IncludeForks": true,
          "logTailLines": 500,
        }"#,
    );

    let settings = load(&mut service);

    assert!(settings.include_forks);
    assert_eq!(settings.log_tail_lines, 500);
    assert_eq!(service.last_recovery_backup_path(), None);
}

#[test]
fn 格式或型別錯誤時改名保留並回落到預設值() {
    for content in [
        "",
        "   ",
        "[1, 2, 3]",
        r#"{ "includeForks": "yes" }"#,
        r#"{ "includeForks": null }"#,
        r#"{ "logTailLines": 99999999999 }"#,
        r#"{ "logTailLines": 3.5 }"#,
        r#"{ "window": 5 }"#,
        r#"{ "filters": { "repos": "octo-org/sample-app" } }"#,
        r#"{ "lastUpdateCheckUtc": "not-a-date" }"#,
    ] {
        let workspace = TempWorkspace::new();
        let mut service = write_settings(&workspace, content);

        let settings = load(&mut service);

        assert_spec_defaults(&settings);
        assert!(service.last_recovery_backup_path().is_some_and(Path::exists), "{content}");
    }
}

#[test]
fn JSON內容為null時回落到預設值且不視為損毀() {
    let workspace = TempWorkspace::new();
    let mut service = write_settings(&workspace, "null");

    let settings = load(&mut service);

    assert_spec_defaults(&settings);
    assert_eq!(service.last_recovery_backup_path(), None);
}

#[test]
fn 損毀檔的備份檔名用本地時間戳() {
    let workspace = TempWorkspace::new();
    // 時鐘是 2026-10-24 02:00:00 UTC = 台北 10:00:00。
    let mut service = write_settings(&workspace, "{");

    load(&mut service);

    let expected = workspace.file("settings.json.broken-20261024100000.bak");
    assert_eq!(service.last_recovery_backup_path(), Some(expected.as_path()));
    assert!(expected.exists());
}

#[test]
fn 讀取正常後清掉上一次的備份路徑() {
    let workspace = TempWorkspace::new();
    let mut service = write_settings(&workspace, "{");
    load(&mut service);
    assert!(service.last_recovery_backup_path().is_some());

    service.save(&AppSettings { include_forks: true, ..AppSettings::default() }).expect("save");
    let settings = load(&mut service);

    assert!(settings.include_forks);
    assert_eq!(service.last_recovery_backup_path(), None);
}

#[test]
fn 儲存時會先正規化() {
    let workspace = TempWorkspace::new();
    let settings = AppSettings {
        log_tail_lines: 1,
        previous_refresh_mode: RefreshMode::Paused,
        window: WindowPlacement { width: 10.0, height: 10.0, ..WindowPlacement::default() },
        ..AppSettings::default()
    };

    service(&workspace).save(&settings).expect("save");

    let root = read_saved_json(&workspace);
    assert_eq!(root["logTailLines"], 200);
    assert_eq!(root["previousRefreshMode"], "auto");
    assert_eq!(root["window"]["width"], 1000);
    assert_eq!(root["window"]["height"], 640);
}

#[test]
fn 儲存時會覆寫既有設定檔() {
    let workspace = TempWorkspace::new();
    let mut service = service(&workspace);

    service.save(&AppSettings { log_tail_lines: 300, ..AppSettings::default() }).expect("save");
    service.save(&AppSettings { log_tail_lines: 400, ..AppSettings::default() }).expect("save");

    assert_eq!(load(&mut service).log_tail_lines, 400);
    assert_eq!(settings_files(&workspace), [workspace.paths().settings_path()]);
}

#[test]
fn 儲存時資料夾不存在會自動建立() {
    let workspace = TempWorkspace::new();
    let path = workspace.root().join("nested").join("deeper").join("settings.json");
    let clock = ManualClock::new(DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO));
    let mut service = SettingsService::new(&path, clock, AppLanguage::TraditionalChinese);

    service.save(&AppSettings { include_forks: true, ..AppSettings::default() }).expect("save");

    assert!(path.exists());
    assert!(load(&mut service).include_forks);
}

#[test]
fn 建構子拒絕空白路徑() {
    for path in ["", "   "] {
        let clock = ManualClock::new(DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO));

        let result = attempt(|| Ok(SettingsService::new(path, clock, AppLanguage::TraditionalChinese)));

        assert!(matches!(result.map(drop), Err(CoreError::Panic(_))), "{path:?}");
    }
}

// ── Rust 版另外補的 ─────────────────────────────────────────────────

/// 沒有寫時差的時間（手動編輯）當成本地時間；日光節約時間結束與開始的那一小時用標準時間，同 .NET。
#[test]
fn 沒有時差的檢查時間當成本地時間() {
    const STANDARD: TimeSpan = TimeSpan::from_hours(-8);
    const DAYLIGHT: TimeSpan = TimeSpan::from_hours(-7);
    // 美西 2026 年：3/8 02:00 往前跳到 03:00（UTC 10:00），11/1 02:00 往回到 01:00（UTC 09:00）。
    let starts = DateTimeOffset::new((2026, 3, 8), (10, 0, 0), TimeSpan::ZERO);
    let ends = DateTimeOffset::new((2026, 11, 1), (9, 0, 0), TimeSpan::ZERO);
    for (written, expected) in [
        ("2026-07-01T12:00:00", json!("2026-07-01T12:00:00-07:00")),
        ("2026-12-01T12:00", json!("2026-12-01T12:00:00-08:00")),
        ("2026-12-01", json!("2026-12-01T00:00:00-08:00")),
        // 01:30 出現兩次、02:30 不存在。
        ("2026-11-01T01:30:00", json!("2026-11-01T01:30:00-08:00")),
        ("2026-03-08T02:30:00", json!("2026-03-08T02:30:00-08:00")),
        ("2026-11-01T00:59:59", json!("2026-11-01T00:59:59-07:00")),
        ("2026-11-01T02:00:00", json!("2026-11-01T02:00:00-08:00")),
        ("2026-03-08T01:59:59", json!("2026-03-08T01:59:59-08:00")),
        ("2026-03-08T03:00:00", json!("2026-03-08T03:00:00-07:00")),
    ] {
        let workspace = TempWorkspace::new();
        let path = workspace.paths().settings_path();
        fs::write(&path, format!(r#"{{ "lastUpdateCheckUtc": "{written}" }}"#)).expect("settings.json");
        let clock = ManualClock::new(starts);
        clock.set_local_zone(move |at| if starts <= at && at < ends { DAYLIGHT } else { STANDARD });
        let mut service = SettingsService::new(path, clock, AppLanguage::TraditionalChinese);

        let settings = load(&mut service);
        service.save(&settings).expect("save");

        assert_eq!(read_saved_json(&workspace)["lastUpdateCheckUtc"], expected, "{written}");
    }
}

/// 唯讀的設定檔存不進去，不會偷偷換掉（同 C# 版的 `File.Move`）。
#[test]
fn 設定檔是唯讀時儲存失敗而且不動原檔() {
    let workspace = TempWorkspace::new();
    let path = workspace.paths().settings_path();
    let mut service = write_settings(&workspace, HEALTHY_SETTINGS_JSON);
    let settings = load(&mut service);
    let set_readonly = |readonly| {
        let mut permissions = fs::metadata(&path).expect("settings.json").permissions();
        permissions.set_readonly(readonly);
        fs::set_permissions(&path, permissions).expect("settings.json");
    };

    set_readonly(true);
    let result = service.save(&settings);
    set_readonly(false);

    assert!(matches!(result, Err(CoreError::Io(_))));
    assert_eq!(fs::read_to_string(&path).expect("settings.json"), HEALTHY_SETTINGS_JSON);
}
