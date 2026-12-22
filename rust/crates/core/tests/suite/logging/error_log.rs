use std::fs;
use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::time::TimeSpan;
use iigy_core::tuning;
use iigy_test_support::{FAKE_TOKEN, ManualClock, TAIPEI, TempWorkspace};

use super::{NEW_LINE, error_log, now, read_log};

const MAX_BYTES: usize = tuning::ERROR_LOG_MAX_BYTES as usize;

fn invalid(message: &str) -> CoreError {
    CoreError::InvalidOperation(message.to_owned())
}

fn read(workspace: &TempWorkspace) -> String {
    read_log(workspace.paths().error_log_path())
}

fn filler(length: usize) -> Vec<u8> {
    vec![b'x'; length]
}

#[test]
fn 每筆紀錄含本地時間情境與完整例外() {
    let workspace = TempWorkspace::new();
    let log = error_log(&workspace, ManualClock::with_offset(now(), TAIPEI));

    log.write("背景輪詢", &invalid("壞掉了"));

    assert_eq!(
        format!("[2026-10-24 10:07:33] 背景輪詢{NEW_LINE}InvalidOperationException: 壞掉了{NEW_LINE}{NEW_LINE}"),
        read(&workspace)
    );
}

/// Rust 沒有堆疊，紀錄裡要看得出每一層的種類與訊息；系統錯誤另外寫錯誤碼。
#[test]
fn 紀錄含每一層包著的錯誤() {
    let workspace = TempWorkspace::new();
    let log = error_log(&workspace, ManualClock::new(now()));
    let error = CoreError::Os { code: 5, message: "存取被拒。".to_owned() }.context("裡面").context("外面");

    log.write("背景", &error);

    assert_eq!(
        format!(
            "[2026-10-24 02:07:33] 背景{NEW_LINE}InvalidOperationException: 外面{NEW_LINE} ---> InvalidOperationException: 裡面{NEW_LINE} ---> Win32Exception (5): 存取被拒。{NEW_LINE}{NEW_LINE}"
        ),
        read(&workspace)
    );
}

#[test]
fn WriteMessage寫入訊息本文() {
    let workspace = TempWorkspace::new();
    let log = error_log(&workspace, ManualClock::new(now()));

    log.write_message("Deprecation", "回應帶 Deprecation header");
    log.write_message("空訊息", "");

    assert_eq!(
        format!(
            "[2026-10-24 02:07:33] Deprecation{NEW_LINE}回應帶 Deprecation header{NEW_LINE}{NEW_LINE}[2026-10-24 02:07:33] 空訊息{NEW_LINE}{NEW_LINE}{NEW_LINE}"
        ),
        read(&workspace)
    );
}

#[test]
fn WriteWithoutBanner寫完整例外_不佔橫幅的去重名額() {
    let workspace = TempWorkspace::new();
    let log = error_log(&workspace, ManualClock::new(now()));

    log.write_without_banner("檢查新版本", &invalid("壞掉了"));

    assert!(read(&workspace).contains("InvalidOperationException: 壞掉了"));
    assert!(log.write("背景輪詢", &invalid("壞掉了")));
}

#[test]
fn error_log超過512KiB改名為old() {
    let workspace = TempWorkspace::new();
    let path = workspace.paths().error_log_path();
    let old = workspace.file("error.log.old");
    fs::write(&path, filler(MAX_BYTES + 1)).unwrap();
    fs::write(&old, "更舊的內容").unwrap();

    error_log(&workspace, ManualClock::new(now())).write_message("輪替後", "第一筆");

    assert_eq!(MAX_BYTES + 1, fs::metadata(old).unwrap().len() as usize);
    assert!(read(&workspace).starts_with("[2026-10-24 02:07:33] 輪替後"));
    let files = fs::read_dir(workspace.root()).unwrap().filter(|file| file.as_ref().unwrap().path().is_file());
    assert_eq!(2, files.count());
}

#[test]
fn 剛好512KiB不輪替() {
    let workspace = TempWorkspace::new();
    let path = workspace.paths().error_log_path();
    fs::write(&path, filler(MAX_BYTES)).unwrap();

    error_log(&workspace, ManualClock::new(now())).write_message("x", "y");

    assert!(!workspace.file("error.log.old").exists());
    assert!(fs::metadata(path).unwrap().len() as usize > MAX_BYTES);
}

#[test]
fn 同一例外十分鐘內只回報一次() {
    let workspace = TempWorkspace::new();
    let clock = ManualClock::new(now());
    let log = error_log(&workspace, clock.clone());

    assert!(log.write("背景", &invalid("壞了")));
    clock.advance(TimeSpan::from_secs(599));
    assert!(!log.write("背景", &invalid("壞了")));
    clock.advance(TimeSpan::from_secs(1));
    // 滿 ERROR_BANNER_DEDUP_WINDOW 後再出現，重新算第一次。
    assert!(log.write("背景", &invalid("壞了")));
    clock.advance(TimeSpan::from_mins(5));
    assert!(!log.write("背景", &invalid("壞了")));
}

#[test]
fn 去重視窗是第一次回報後固定十分鐘不因重複出現而延長() {
    let workspace = TempWorkspace::new();
    let clock = ManualClock::new(now());
    let log = error_log(&workspace, clock.clone());

    assert!(log.write("背景", &invalid("壞了")));
    for _ in 1..10 {
        clock.advance(TimeSpan::from_mins(1));
        assert!(!log.write("背景", &invalid("壞了")));
    }

    clock.advance(TimeSpan::from_mins(1));
    assert!(log.write("背景", &invalid("壞了")));
}

#[test]
fn 型別或訊息不同算不同例外() {
    let workspace = TempWorkspace::new();
    let log = error_log(&workspace, ManualClock::new(now()));

    assert!(log.write("背景", &invalid("壞了")));
    assert!(log.write("背景", &invalid("另一個錯")));
    assert!(log.write("背景", &CoreError::Io(std::io::Error::other("壞了"))));
    // 情境不同但型別與訊息相同，仍算同一種例外。
    assert!(!log.write("UI 執行緒", &invalid("壞了")));
}

#[test]
fn 重複的例外仍然寫進log() {
    let workspace = TempWorkspace::new();
    let log = error_log(&workspace, ManualClock::new(now()));

    log.write("背景", &invalid("壞了"));
    log.write("背景", &invalid("壞了"));

    assert_eq!(2, read(&workspace).matches("] 背景").count());
}

#[test]
fn 去重用單調時鐘不受牆鐘調整影響() {
    let workspace = TempWorkspace::new();
    let clock = ManualClock::new(now());
    let log = error_log(&workspace, clock.clone());

    assert!(log.write("背景", &invalid("壞了")));
    // 牆鐘往前跳一天，單調時鐘沒走：仍在視窗內。
    clock.set_utc_now(now() + TimeSpan::from_days(1));
    assert!(!log.write("背景", &invalid("壞了")));
    // 牆鐘往回調一小時，單調時鐘走了十分鐘：視窗已過。
    clock.set_utc_now(now() - TimeSpan::from_hours(1));
    clock.advance_monotonic(TimeSpan::from_mins(10));
    assert!(log.write("背景", &invalid("壞了")));
}

#[test]
fn 例外與情境都經過遮罩() {
    let workspace = TempWorkspace::new();
    let redactor = Arc::new(SecretRedactor::new());
    redactor.set_active_token(Some(FAKE_TOKEN));
    let log = ErrorLog::new(workspace.root(), redactor, ManualClock::new(now()));

    log.write(&format!("情境 {FAKE_TOKEN}"), &invalid(&format!("Authorization: Bearer {FAKE_TOKEN}")));
    log.write_message("訊息", &format!("token={FAKE_TOKEN}"));

    let content = read(&workspace);
    assert!(!content.contains(FAKE_TOKEN));
    assert!(content.contains("] 情境 ***"));
    assert!(content.contains("Authorization: ***"));
    assert!(content.contains("token=***"));
}

#[test]
fn 寫入失敗時吞掉例外且照常回報去重結果() {
    let workspace = TempWorkspace::new();
    // error.log 被一個同名資料夾佔住，寫入與輪替都會失敗。
    fs::create_dir(workspace.paths().error_log_path()).unwrap();
    let log = error_log(&workspace, ManualClock::new(now()));

    assert!(log.write("背景", &invalid("壞了")));
    assert!(!log.write("背景", &invalid("壞了")));
    log.write_message("x", "y");
}

/// C# 版的 catch 也攔得住時間來源丟的例外（引擎的測試會在那裡注入失敗）；Rust 的對應是 panic。
#[test]
fn 取時間時panic也不影響回報與之後的寫入() {
    let workspace = TempWorkspace::new();
    let clock = ManualClock::new(now());
    let log = error_log(&workspace, clock.clone());

    clock.before_utc_now(|| panic!("注入的失敗"));
    assert!(log.write("背景", &invalid("壞了")));
    log.write_message("x", "y");
    clock.clear_before_utc_now();
    log.write_message("之後", "z");

    assert_eq!(format!("[2026-10-24 02:07:33] 之後{NEW_LINE}z{NEW_LINE}{NEW_LINE}"), read(&workspace));
}

#[test]
fn 沒有資料夾時不寫也不丟例外() {
    for directory in ["", "  "] {
        let log = ErrorLog::new(directory, Arc::new(SecretRedactor::new()), ManualClock::new(now()));

        log.write("背景", &invalid("壞了"));
        log.write_message("x", "y");
    }
}

#[test]
fn 資料夾不存在時自動建立() {
    let workspace = TempWorkspace::new();
    let directory = workspace.root().join("nested");
    let log = ErrorLog::new(&directory, Arc::new(SecretRedactor::new()), ManualClock::new(now()));

    log.write_message("x", "y");

    assert!(directory.join("error.log").is_file());
}

#[test]
fn 多執行緒同時寫入不遺漏() {
    const THREADS: usize = 10;
    const PER_THREAD: usize = 10;
    let workspace = TempWorkspace::new();
    let log = error_log(&workspace, ManualClock::new(now()));

    let reported: usize = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..THREADS)
            .map(|_| scope.spawn(|| (0..PER_THREAD).filter(|_| log.write("背景", &invalid("壞了"))).count()))
            .collect();
        workers.into_iter().map(|worker| worker.join().unwrap()).sum()
    });

    assert_eq!(THREADS * PER_THREAD, read(&workspace).matches("] 背景").count());
    assert_eq!(1, reported);
}
