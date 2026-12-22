//! App.xaml.cs 的啟動與結束（C# 版沒有測試）；spec §3.3、§6.5、§12、§15。
//! 換成英文的情況在 `tests/shell_language.rs`。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::engine::BannerKind;
use iigy_core::localization::AppLanguage;
use iigy_core::models::RefreshMode;
use iigy_presenter::app_host::{HostEvent, StartupWarningKind};
use iigy_presenter::app_startup::{LaunchOutcome, Launched, has_tray_argument, launch, shut_down};
use iigy_presenter::unhandled_error_reporter::{ErrorBoxKind, ErrorEffect};
use iigy_presenter::window_navigator::DialogPlacement;
use parking_lot::Mutex;

use crate::shell_support::{FAILURE, FakeShell, Setup};

const CULTURE: Option<&str> = Some("zh-TW");

const NORMAL_START: [&str; 10] = [
    "acquire_single_instance",
    "create_platform",
    "create_main_window",
    "create_tray_icon",
    "tray available",
    "create_toast",
    "listen_to_other_instances",
    "subscribe_session_events",
    "subscribe_network_changes",
    "show_main_window",
];

const EXIT: [&str; 5] =
    ["close_windows", "close_toast", "remove_tray_icon", "unsubscribe_system_events", "release_single_instance"];

const EXIT_WITHOUT_HOST: [&str; 5] = [
    "close_windows without host",
    "close_toast",
    "remove_tray_icon",
    "unsubscribe_system_events",
    "release_single_instance",
];

/// 啟動後不進訊息迴圈，直接結束；回傳啟動的結果（`host` 已經收掉）。
fn launch_and_exit(shell: &mut FakeShell, setup: &mut Setup, arguments: &[&str]) -> LaunchOutcome {
    let options = setup.launch(CULTURE, arguments);
    let Launched { host, outcome } = launch(shell, options, &mut setup.errors);
    shut_down(shell, host, &setup.errors);
    outcome
}

#[track_caller]
fn failure_message(outcome: LaunchOutcome) -> String {
    match outcome {
        LaunchOutcome::Failed(error_box) => {
            assert_eq!(error_box.kind, ErrorBoxKind::Dialog(DialogPlacement::CenterOfScreenInTaskbar));
            error_box.message
        }
        other => panic!("{other:?}"),
    }
}

fn backups(folder: &Path, marker: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().contains(marker))
        .collect();
    found.sort();
    found
}

// ── 順序 ──────────────────────────────────────────────────────────

#[test]
fn 啟動與結束的順序() {
    let (mut shell, mut setup) = (FakeShell::default(), Setup::new());

    let options = setup.launch(CULTURE, &[]);
    let launched = launch(&mut shell, options, &mut setup.errors);
    assert!(matches!(launched.outcome, LaunchOutcome::Running));
    assert_eq!(shell.take_calls(), NORMAL_START);

    shut_down(&mut shell, launched.host, &setup.errors);
    assert_eq!(shell.take_calls(), EXIT);
}

#[test]
fn 帶tray參數時不顯示主視窗_其他照舊() {
    let (mut shell, mut setup) = (FakeShell::default(), Setup::new());

    let outcome = launch_and_exit(&mut shell, &mut setup, &["--other", "--TRAY"]);

    assert!(matches!(outcome, LaunchOutcome::Running));
    assert_eq!(shell.calls[..9], NORMAL_START[..9]);
    assert_eq!(shell.calls[9..], EXIT);
}

#[test]
fn tray參數要完全相同() {
    let has =
        |arguments: &[&str]| has_tray_argument(&arguments.iter().map(|text| (*text).to_owned()).collect::<Vec<_>>());
    assert!(has(&["--tray"]) && has(&["x", "--TRAY", "y"]));
    for arguments in [&[][..], &["-tray"], &["--tray "], &["--trayed"], &["tray"], &["/tray"], &["--tr", "ay"]] {
        assert!(!has(arguments), "{arguments:?}");
    }
}

#[test]
fn 系統匣不可用時降級成一般視窗_帶tray參數也要顯示() {
    let mut setup = Setup::new();
    let mut shell = FakeShell { fails: Some("create_tray_icon"), ..FakeShell::default() };

    let outcome = launch_and_exit(&mut shell, &mut setup, &["--tray"]);

    assert!(matches!(outcome, LaunchOutcome::Running));
    let calls: Vec<&str> = shell.calls.iter().map(String::as_str).collect();
    assert!(calls.contains(&"tray unavailable") && calls.contains(&"show_main_window"), "{calls:?}");
    assert!(setup.error_log().contains("建立系統匣圖示失敗，改成一般視窗"));
}

#[test]
fn 啟動的每一步看得到前面的結果() {
    let mut setup = Setup::new();
    let settings_path = setup.workspace.paths().settings_path();
    let database_path = setup.workspace.paths().cache_db_path();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let mut shell = FakeShell {
        probe: Some(Box::new(move |name| {
            log.lock().push((name.to_owned(), database_path.is_file(), settings_path.is_file()));
        })),
        ..FakeShell::default()
    };

    launch_and_exit(&mut shell, &mut setup, &[]);

    let seen = seen.lock();
    // 單一實例在碰任何檔案之前；平台與視窗在資料庫與設定都好了之後。
    assert_eq!(seen[0], ("acquire_single_instance".to_owned(), false, false));
    assert_eq!(seen[1], ("create_platform".to_owned(), true, true));
}

// ── 單一實例 ──────────────────────────────────────────────────────

#[test]
fn 已經有一份在跑_只通知它就結束() {
    let mut setup = Setup::new();
    let root = setup.workspace.root().join("not-created-yet");
    let mut shell = FakeShell { already_running: true, ..FakeShell::default() };
    let mut options = setup.launch(CULTURE, &[]);
    options.paths = iigy_core::app_paths::AppPaths::new(root.clone());

    let launched = launch(&mut shell, options, &mut setup.errors);

    assert!(matches!(launched.outcome, LaunchOutcome::AlreadyRunning) && launched.host.is_none());
    assert_eq!(shell.take_calls(), ["acquire_single_instance", "signal_existing_instance"]);
    assert!(!root.exists(), "第二份不可以碰資料夾");

    shut_down(&mut shell, launched.host, &setup.errors);
    assert_eq!(shell.take_calls(), EXIT_WITHOUT_HOST);
}

#[test]
fn 單一實例建立失敗_顯示原因後結束() {
    // C# 版這時會跳錯誤框，但沒有結束程式，留下沒有視窗的行程。
    for (fails, panics) in [(Some("acquire_single_instance"), None), (None, Some("acquire_single_instance"))] {
        let mut setup = Setup::new();
        let mut shell = FakeShell { fails, panics, ..FakeShell::default() };

        let message = failure_message(launch_and_exit(&mut shell, &mut setup, &[]));

        assert!(message.contains(FAILURE), "{message}");
        assert_eq!(shell.calls[1..], EXIT_WITHOUT_HOST);
    }
}

#[test]
fn 刷新事件建立失敗只寫記錄() {
    let mut setup = Setup::new();
    let error = CoreError::Os { code: 6, message: "控制代碼無效".to_owned() };
    let mut shell = FakeShell { refresh_signal_error: Some(error), ..FakeShell::default() };

    let outcome = launch_and_exit(&mut shell, &mut setup, &[]);

    assert!(matches!(outcome, LaunchOutcome::Running));
    let log = setup.error_log();
    assert!(log.contains("建立命令列刷新事件失敗，這次執行不支援 --refresh") && log.contains("控制代碼無效"), "{log}");
}

#[test]
fn 監聽到的訊號交回UI執行緒() {
    let (mut shell, mut setup) = (FakeShell::default(), Setup::new());
    let options = setup.launch(CULTURE, &[]);
    let mut launched = launch(&mut shell, options, &mut setup.errors);
    let host = launched.host.as_mut().unwrap();

    let activation = shell.activation.take().unwrap();
    std::thread::spawn(activation).join().unwrap();

    // 引擎也可能同時送事件過來，等到看見為止。
    loop {
        shell.ui.run_next();
        if host.take_events().contains(&HostEvent::ActivationRequested) {
            break;
        }
    }
    // 命令列的刷新直接交給引擎；從別的執行緒呼叫不會出錯。
    std::thread::spawn(shell.refresh.take().unwrap()).join().unwrap();
    shut_down(&mut shell, launched.host, &setup.errors);
}

// ── 資料夾、資料庫與設定檔 ────────────────────────────────────────

#[test]
fn 資料夾建不起來_訊息指出路徑() {
    let mut setup = Setup::new();
    // 同名的檔案擋住資料夾。
    let blocked = setup.workspace.root().join("blocked");
    fs::write(&blocked, "file").unwrap();
    let mut options = setup.launch(CULTURE, &[]);
    options.paths = iigy_core::app_paths::AppPaths::new(blocked.clone());
    let mut shell = FakeShell::default();

    let launched = launch(&mut shell, options, &mut setup.errors);

    assert!(launched.host.is_none());
    let message = failure_message(launched.outcome);
    assert!(message.contains(&blocked.display().to_string()) && message.contains("無法建立資料夾"), "{message}");
    assert_eq!(shell.calls, ["acquire_single_instance"]);
}

#[test]
fn 資料庫開不起來_不碰設定檔() {
    let mut setup = Setup::new();
    let database_path = setup.workspace.paths().cache_db_path();
    fs::create_dir(&database_path).unwrap();
    let mut shell = FakeShell::default();

    let message = failure_message(launch_and_exit(&mut shell, &mut setup, &[]));

    assert!(message.contains("無法建立或開啟快取資料庫"), "{message}");
    assert!(message.contains(&database_path.display().to_string()), "{message}");
    assert!(setup.error_log().contains("快取資料庫初始化失敗"));
    assert!(!setup.workspace.paths().settings_path().exists());
    assert_eq!(shell.calls[1..], EXIT_WITHOUT_HOST);
}

#[test]
fn 第一次執行寫出預設設定() {
    let (mut shell, mut setup) = (FakeShell::default(), Setup::new());
    let options = setup.launch(CULTURE, &[]);

    let mut launched = launch(&mut shell, options, &mut setup.errors);

    let host = launched.host.as_mut().unwrap();
    assert_eq!(host.settings().language, AppLanguage::TraditionalChinese);
    assert_eq!(host.startup_warning(), None);
    assert!(setup.settings_json().contains("\"language\": \"zh-Hant\""), "{}", setup.settings_json());
    shut_down(&mut shell, launched.host, &setup.errors);
}

#[test]
fn 第一次執行寫不出設定檔_照樣啟動() {
    let (mut shell, mut setup) = (FakeShell::default(), Setup::new());
    let blocked = format!("{}.tmp", setup.workspace.paths().settings_path().display());
    fs::create_dir(blocked).unwrap();

    let outcome = launch_and_exit(&mut shell, &mut setup, &[]);

    assert!(matches!(outcome, LaunchOutcome::Running));
    assert!(setup.error_log().contains("建立設定檔失敗"));
    assert_eq!(setup.settings_json(), "");
}

#[test]
fn 已經有設定檔時讀進來_不重寫() {
    let (mut shell, mut setup) = (FakeShell::default(), Setup::new());
    let json = "{ \"refreshMode\": \"paused\", \"language\": \"zh-Hant\" }";
    fs::write(setup.workspace.paths().settings_path(), json).unwrap();
    let options = setup.launch(CULTURE, &[]);

    let launched = launch(&mut shell, options, &mut setup.errors);

    assert_eq!(launched.host.as_ref().unwrap().settings().refresh_mode, RefreshMode::Paused);
    assert_eq!(setup.settings_json(), json);
    shut_down(&mut shell, launched.host, &setup.errors);
}

/// 啟動，回傳啟動提示的種類。
fn warning_kind(setup: &mut Setup) -> Option<StartupWarningKind> {
    let mut shell = FakeShell::default();
    let options = setup.launch(CULTURE, &[]);
    let launched = launch(&mut shell, options, &mut setup.errors);
    assert!(matches!(launched.outcome, LaunchOutcome::Running));
    let kind = launched.host.as_ref().unwrap().startup_warning().map(|warning| warning.kind().clone());
    shut_down(&mut shell, launched.host, &setup.errors);
    kind
}

#[test]
fn 設定檔損毀_改名保留並提示() {
    let mut setup = Setup::new();
    fs::write(setup.workspace.paths().settings_path(), "{ 壞掉").unwrap();

    assert_eq!(warning_kind(&mut setup), Some(StartupWarningKind::SettingsRecovered));

    assert_eq!(backups(setup.workspace.root(), ".broken-").len(), 1);
    // 已經有設定檔的使用者：不是第一次執行，不寫出預設值。
    assert_eq!(setup.settings_json(), "");
}

#[test]
fn 資料庫損毀_提示備份的檔名() {
    let mut setup = Setup::new();
    fs::write(setup.workspace.paths().cache_db_path(), "這不是資料庫".repeat(100)).unwrap();

    let kind = warning_kind(&mut setup);

    let backup = &backups(setup.workspace.root(), ".corrupt-")[0];
    let backup_name = Some(backup.file_name().unwrap().to_string_lossy().into_owned());
    assert_eq!(kind, Some(StartupWarningKind::DatabaseRebuilt { backup_name }));
}

#[cfg(windows)]
#[test]
fn 設定檔被占用_提示不會寫回而且原檔不動() {
    use std::os::windows::fs::OpenOptionsExt;

    let mut setup = Setup::new();
    let path = setup.workspace.paths().settings_path();
    fs::write(&path, "{ \"language\": \"en\" }").unwrap();
    // 別的程式獨占開著：讀不到，也改不了名。
    let holder = fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();

    assert_eq!(warning_kind(&mut setup), Some(StartupWarningKind::SettingsLoadFailed));

    drop(holder);
    assert_eq!(setup.settings_json(), "{ \"language\": \"en\" }");
    assert!(setup.error_log().contains("讀不到設定檔，這次用預設值、不會寫回，重新啟動即可"), "{}", setup.error_log());
}

#[cfg(windows)]
#[test]
fn 資料庫與設定檔都有問題_只提示資料庫但兩個都記錄() {
    use std::os::windows::fs::OpenOptionsExt;

    let mut setup = Setup::new();
    fs::write(setup.workspace.paths().cache_db_path(), "這不是資料庫".repeat(100)).unwrap();
    let path = setup.workspace.paths().settings_path();
    fs::write(&path, "{}").unwrap();
    let holder = fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();

    assert!(matches!(warning_kind(&mut setup), Some(StartupWarningKind::DatabaseRebuilt { .. })));

    drop(holder);
    assert!(setup.error_log().contains("讀不到設定檔"), "{}", setup.error_log());
}

#[test]
fn 啟動提示換語言時內容換掉_識別碼不變() {
    let mut setup = Setup::new();
    fs::write(setup.workspace.paths().settings_path(), "{ 壞掉").unwrap();
    let mut shell = FakeShell::default();
    let options = setup.launch(CULTURE, &[]);
    let launched = launch(&mut shell, options, &mut setup.errors);
    let warning = launched.host.as_ref().unwrap().startup_warning().unwrap();

    let chinese = warning.banner(AppLanguage::TraditionalChinese);
    let english = warning.banner(AppLanguage::English);

    assert_eq!((chinese.kind, chinese.until), (BannerKind::SettingsRecovered, None));
    assert_eq!(chinese.text, "設定檔損毀，已改名保留並回復成預設值。");
    assert!(english.text != chinese.text && !english.text.is_empty());
    assert!(chinese.notice_id > 0);
    assert_eq!(chinese.notice_id, english.notice_id);
    shut_down(&mut shell, launched.host, &setup.errors);
}

// ── 失敗 ──────────────────────────────────────────────────────────

#[test]
fn 任何一步失敗都中止啟動並收掉已經建立的() {
    // 每一次啟動都要開一條執行緒（這台機器上很慢），所以錯誤與 panic 輪流測。
    for (step, panics, expected_host) in [
        ("create_platform", true, false),
        ("create_main_window", false, true),
        ("create_toast", true, true),
        ("listen_to_other_instances", false, true),
        ("show_main_window", true, true),
    ] {
        let mut setup = Setup::new();
        let mut shell = FakeShell::default();
        *(if panics { &mut shell.panics } else { &mut shell.fails }) = Some(step);

        let options = setup.launch(CULTURE, &[]);
        let launched = launch(&mut shell, options, &mut setup.errors);

        assert_eq!(launched.host.is_some(), expected_host, "{step}");
        assert_eq!(shell.take_calls().last().map(String::as_str), Some(step));
        let message = failure_message(launched.outcome);
        assert!(message.contains("IsItGreenYet 無法啟動") && message.contains(FAILURE), "{message}");
        assert!(setup.error_log().contains("啟動失敗"), "{}", setup.error_log());

        shut_down(&mut shell, launched.host, &setup.errors);
        assert_eq!(shell.take_calls(), if expected_host { EXIT } else { EXIT_WITHOUT_HOST });
    }
}

#[test]
fn 建立系統匣時panic不算系統匣不可用() {
    let mut setup = Setup::new();
    let mut shell = FakeShell { panics: Some("create_tray_icon"), ..FakeShell::default() };

    let message = failure_message(launch_and_exit(&mut shell, &mut setup, &[]));

    assert!(message.contains(FAILURE));
}

#[test]
fn 訂閱系統事件失敗不擋啟動_用橫幅提示() {
    let mut setup = Setup::new();
    let mut shell = FakeShell {
        fails: Some("subscribe_session_events"),
        panics: Some("subscribe_network_changes"),
        ..FakeShell::default()
    };

    let options = setup.launch(CULTURE, &[]);
    let mut launched = launch(&mut shell, options, &mut setup.errors);

    assert!(matches!(launched.outcome, LaunchOutcome::Running));
    assert_eq!(shell.take_calls(), NORMAL_START);
    let events = launched.host.as_mut().unwrap().take_events();
    assert!(matches!(&events[..2], [HostEvent::BackgroundError(_), HostEvent::BackgroundError(_)]), "{events:?}");
    let log = setup.error_log();
    assert!(log.contains("訂閱系統事件失敗") && log.contains("訂閱網路狀態變化失敗"), "{log}");
    shut_down(&mut shell, launched.host, &setup.errors);
}

// ── 結束 ──────────────────────────────────────────────────────────

#[test]
fn 結束時每一步都出錯_後面照樣做() {
    let (mut shell, mut setup) = (FakeShell::default(), Setup::new());
    let options = setup.launch(CULTURE, &[]);
    let launched = launch(&mut shell, options, &mut setup.errors);
    shell.take_calls();
    shell.probe = Some(Box::new(|name| panic!("{name} 壞了")));

    shut_down(&mut shell, launched.host, &setup.errors);

    assert_eq!(shell.take_calls(), EXIT);
    let log = setup.error_log();
    for context in
        ["關閉視窗失敗", "關閉提示視窗失敗", "移除系統匣圖示失敗", "取消訂閱系統事件失敗", "放開單一實例失敗"]
    {
        assert!(log.contains(context), "{context}\n{log}");
    }
}

#[test]
fn 收掉提示與系統匣之前就不再送事件() {
    let (mut shell, mut setup) = (FakeShell::default(), Setup::new());
    let options = setup.launch(CULTURE, &[]);
    let launched = launch(&mut shell, options, &mut setup.errors);
    let activation = shell.activation.take().unwrap();
    let ui = shell.ui.clone();
    let scheduled = Arc::new(Mutex::new(None));
    let result = scheduled.clone();
    shell.probe = Some(Box::new(move |name| {
        if name == "close_toast" {
            let before = ui.pending();
            activation();
            *result.lock() = Some(ui.pending() - before);
        }
    }));

    shut_down(&mut shell, launched.host, &setup.errors);

    assert_eq!(*scheduled.lock(), Some(0));
}

#[test]
fn 放開單一實例時資料庫已經關好() {
    let mut setup = Setup::new();
    let sidecar = PathBuf::from(format!("{}-wal", setup.workspace.paths().cache_db_path().display()));
    let left = Arc::new(Mutex::new(None));
    let result = left.clone();
    let mut shell = FakeShell {
        probe: Some(Box::new(move |name| {
            if name == "release_single_instance" {
                *result.lock() = Some(sidecar.exists());
            }
        })),
        ..FakeShell::default()
    };

    launch_and_exit(&mut shell, &mut setup, &[]);

    assert_eq!(*left.lock(), Some(false));
}

#[test]
fn 無法復原的錯誤在全部收掉之後才通知() {
    let (mut shell, mut setup) = (FakeShell::default(), Setup::new());
    let options = setup.launch(CULTURE, &[]);
    let launched = launch(&mut shell, options, &mut setup.errors);
    shell.take_calls();

    let out_of_memory = CoreError::Os { code: 14, message: "記憶體不足".to_owned() };
    assert_eq!(setup.errors.report(out_of_memory), Some(ErrorEffect::Quit));
    shut_down(&mut shell, launched.host, &setup.errors);

    let calls = shell.take_calls();
    assert_eq!(calls[..5], EXIT);
    assert_eq!(calls[5..], ["show_system_message_box"]);
    let path = setup.workspace.paths().error_log_path().display().to_string();
    assert!(shell.message_boxes[0].contains(&path), "{:?}", shell.message_boxes);
}
