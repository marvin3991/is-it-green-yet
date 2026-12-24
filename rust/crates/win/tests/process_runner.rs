//! 真正啟動行程的 `WindowsProcessRunner`（ProcessRunnerTests.cs）。只跑無害的系統指令（cmd.exe 的 echo／exit、ping 本機），
//! 絕對不執行 gh。

mod support;

use std::collections::BTreeSet;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iigy_core::CoreError;
use iigy_core::auth::{ProcessResult, ProcessRunner};
use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_test_support::TempWorkspace;
use iigy_win::process_runner::{INFINITE, NO_EXIT_CODE};
use iigy_win::{SystemClock, WindowsProcessRunner};
use support::block_on;
use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

/// 一般指令的逾時：遠大於 cmd.exe 實際需要的時間，只防止測試卡住。
const GENEROUS_TIMEOUT: TimeSpan = TimeSpan::from_secs(120);

/// 逾時測試依序試的逾時。期限從啟動之前就起算，防毒軟體檢查沒簽章的測試程式時，光是啟動 cmd.exe 就可能要好幾秒；
/// 來不及啟動就換長一點的再試，一般的機器第一個就夠。
const SHORT_TIMEOUTS: [TimeSpan; 3] = [TimeSpan::from_secs(2), TimeSpan::from_secs(10), TimeSpan::from_secs(40)];

/// 取消測試：行程啟動後過這麼久才取消。
const CANCEL_DELAY: Duration = Duration::from_millis(300);

/// 逾時或取消後最晚要在這之內回傳；[`LONG_PING`] 本身要跑約 5 分鐘。
const PROMPT_RETURN: TimeSpan = TimeSpan::from_secs(30);

/// ping 本機 300 次，每次間隔約 1 秒，遠超過每一種逾時。
const LONG_PING: [&str; 3] = ["-n", "300", "127.0.0.1"];

/// 啟動過的行程。PID 在行程還暫停時就換成控制代碼：之後 PID 就算被別的程式重用，看的還是原本那一個。
#[derive(Clone, Default)]
struct Started(Arc<Mutex<Option<(u32, OwnedHandle)>>>);

impl Started {
    fn runner(&self) -> WindowsProcessRunner {
        self.runner_with(|| {})
    }

    fn runner_with(&self, also: impl Fn() + Send + Sync + 'static) -> WindowsProcessRunner {
        let started = self.0.clone();
        WindowsProcessRunner::with_process_started(move |process_id| {
            *started.lock().unwrap() = Some((process_id, open(process_id).expect("just started")));
            also();
        })
    }

    fn any(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }

    fn id(&self) -> u32 {
        self.0.lock().unwrap().as_ref().expect("started").0
    }

    /// 回傳時行程已經不在了。
    fn has_exited(&self) -> bool {
        has_exited(&self.0.lock().unwrap().as_ref().expect("started").1)
    }
}

fn open(process_id: u32) -> Option<OwnedHandle> {
    // SAFETY: 沒有指標參數。
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, process_id) };
    // SAFETY: 剛剛成功開啟，由這裡擁有，用 CloseHandle 關閉。
    (!process.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(process) })
}

fn has_exited(process: &OwnedHandle) -> bool {
    exits_within(process, 0)
}

fn exits_within(process: &OwnedHandle, milliseconds: u32) -> bool {
    // SAFETY: 控制代碼有效，而且有 SYNCHRONIZE 權限；時間是 0 表示只看目前的狀態。
    unsafe { WaitForSingleObject(process.as_raw_handle(), milliseconds) == WAIT_OBJECT_0 }
}

/// `parent` 啟動的 ping。只認名稱：Windows 替主控台程式開的 conhost.exe 也掛在它下面，而且會跟著它結束，不能算進來。
fn pings_of(parent: u32) -> Vec<u32> {
    // SAFETY: 沒有指標參數。
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    assert_ne!(snapshot, INVALID_HANDLE_VALUE);
    // SAFETY: 剛剛成功取得，由這裡擁有，用 CloseHandle 關閉。
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..PROCESSENTRY32W::default() };
    let mut pings = Vec::new();
    // SAFETY: `entry` 是有效的區域變數，`dwSize` 已經填好。
    let mut found = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } != 0;
    while found {
        let name = String::from_utf16_lossy(&entry.szExeFile);
        let name = name.split('\0').next().unwrap_or_default();
        if entry.th32ParentProcessID == parent && name.eq_ignore_ascii_case("ping.exe") {
            pings.push(entry.th32ProcessID);
        }
        // SAFETY: 同上。
        found = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } != 0;
    }
    pings
}

fn run_with(
    runner: &WindowsProcessRunner,
    file_name: &str,
    arguments: &[&str],
    remove: &[&str],
    timeout: TimeSpan,
    cancel: &Cancel,
) -> iigy_core::Result<ProcessResult> {
    let remove: BTreeSet<&str> = remove.iter().copied().collect();
    block_on(runner.run(file_name, arguments, &remove, timeout, cancel))
}

fn run(file_name: &str, arguments: &[&str]) -> ProcessResult {
    run_with(&WindowsProcessRunner::new(), file_name, arguments, &[], GENEROUS_TIMEOUT, &Cancel::none()).unwrap()
}

fn finished(exit_code: i32, standard_output: &str) -> ProcessResult {
    ProcessResult { started: true, exit_code, standard_output: standard_output.to_owned(), timed_out: false }
}

#[test]
fn 用utf8解讀stdout() {
    // type 對沒有 BOM 的檔案是原樣複製位元組，不受主控台字碼頁影響（cmd 的 echo 會用啟動時的字碼頁）。
    let workspace = TempWorkspace::new();
    let file = workspace.file("utf8.txt");
    let path = file.to_str().unwrap();

    std::fs::write(&file, "測試\r\n").unwrap();
    assert_eq!(run("cmd.exe", &["/c", "type", path]), finished(0, "測試\r\n"));

    // 開頭的 BOM 去掉、不合法的位元組換成 U+FFFD，都同 .NET。
    std::fs::write(&file, b"\xEF\xBB\xBFa\xFF\xE6\xB8b").unwrap();
    assert_eq!(run("cmd.exe", &["/c", "type", path]), finished(0, "a\u{FFFD}\u{FFFD}b"));
}

#[test]
fn 回傳退出碼() {
    assert_eq!(run("cmd.exe", &["/c", "exit", "3"]), finished(3, ""));
}

#[test]
fn 找不到執行檔算沒啟動() {
    let started = Started::default();

    let result =
        run_with(&started.runner(), "isitgreenyet-no-such-program-7f3a", &[], &[], GENEROUS_TIMEOUT, &Cancel::none());

    let expected =
        ProcessResult { started: false, exit_code: NO_EXIT_CODE, standard_output: String::new(), timed_out: false };
    assert_eq!(result.unwrap(), expected);
    assert!(!started.any());
}

#[test]
fn 不執行exe旁邊的同名程式() {
    // 標準函式庫和 CreateProcess 都先找 exe 所在的資料夾：在「下載」裡執行時，旁邊的 gh.exe 會被當成 gh。
    // `cargo test` 把測試程式的資料夾放進 PATH，所以在複製出來的那一份裡檢查。
    const COPY: &str = "IIGY_TEST_PLANTED_PROGRAM";
    const PLANTED: &str = "isitgreenyet-planted";
    if std::env::var_os(COPY).is_some() {
        let beside = std::env::current_exe().unwrap().with_file_name(format!("{PLANTED}.exe"));
        assert!(std::process::Command::new(beside).output().unwrap().status.success(), "它本身執行得起來");

        assert!(!run(PLANTED, &[]).started);
        assert!(!run(&format!("{PLANTED}.exe"), &[]).started);
        return;
    }

    let workspace = TempWorkspace::new();
    let copy = workspace.file("copy.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
    let whoami = std::path::Path::new(&std::env::var_os("SystemRoot").unwrap()).join(r"System32\whoami.exe");
    std::fs::copy(whoami, workspace.file(&format!("{PLANTED}.exe"))).unwrap();

    let output =
        std::process::Command::new(copy).args(["--exact", "不執行exe旁邊的同名程式"]).env(COPY, "1").output().unwrap();

    let output_text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && output_text.contains("1 passed"), "{output_text}");
}

#[test]
fn 只回傳stdout不含stderr() {
    assert_eq!(run("cmd.exe", &["/c", "echo", "err", "1>&2", "&", "echo", "out"]), finished(0, "out\r\n"));
}

#[test]
fn stderr大量輸出也不會卡住() {
    // 約 130 KB 的 stderr，遠超過管線緩衝區；沒有一邊讀掉的話子行程會卡住到逾時。
    let arguments = [
        "/c",
        "(for",
        "/l",
        "%i",
        "in",
        "(1,1,3000)",
        "do",
        "@echo",
        "0123456789012345678901234567890123456789",
        "1>&2)",
        "&",
        "echo",
        "done",
    ];

    assert_eq!(run("cmd.exe", &arguments), finished(0, "done\r\n"));
}

#[test]
fn 子行程讀stdin會直接讀到結尾() {
    // 沒有參數的 sort 讀 stdin 到結尾才輸出；沒有關掉的話會卡到逾時。
    assert_eq!(run("sort.exe", &[]), finished(0, ""));
}

fn timed_out() -> ProcessResult {
    ProcessResult { started: true, exit_code: NO_EXIT_CODE, standard_output: String::new(), timed_out: true }
}

#[test]
fn 逾時會結束子行程() {
    let clock = SystemClock;
    for timeout in SHORT_TIMEOUTS {
        let started = Started::default();
        let start = clock.timestamp();

        let result = run_with(&started.runner(), "ping", &LONG_PING, &[], timeout, &Cancel::none()).unwrap();

        assert!(clock.elapsed_since(start) < timeout + PROMPT_RETURN);
        assert_eq!(result, timed_out());
        if started.any() {
            assert!(started.has_exited());
            return;
        }
    }
    panic!("ping was never started");
}

#[test]
fn 逾時會結束整個行程樹() {
    // cmd 再啟動 ping：只結束 cmd 的話 ping 會留下來，還握著 stdout 的管線。
    let arguments = ["/c", "ping", LONG_PING[0], LONG_PING[1], LONG_PING[2]];
    for timeout in SHORT_TIMEOUTS {
        let started = Started::default();
        let finished = Arc::new(AtomicBool::new(false));
        // 逾時之前先記下 ping 的控制代碼。
        let watcher = std::thread::spawn({
            let (started, finished) = (started.clone(), finished.clone());
            move || {
                while !finished.load(Ordering::SeqCst) {
                    if started.any() {
                        let found: Vec<OwnedHandle> = pings_of(started.id()).into_iter().filter_map(open).collect();
                        if !found.is_empty() {
                            return found;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Vec::new()
            }
        });

        let result = run_with(&started.runner(), "cmd.exe", &arguments, &[], timeout, &Cancel::none()).unwrap();
        finished.store(true, Ordering::SeqCst);

        assert_eq!(result, timed_out());
        let grandchildren = watcher.join().unwrap();
        if !grandchildren.is_empty() {
            assert!(started.has_exited());
            // 回傳時一定結束的是直接啟動的那一個（同 C# 版）；它的子行程同時被結束，收尾可能晚一點點。
            const TEARDOWN_MS: u32 = 5000;
            assert!(grandchildren.iter().all(|process| exits_within(process, TEARDOWN_MS)));
            return;
        }
    }
    panic!("ping was never started");
}

#[test]
fn 正常結束時不碰它留在背景的行程() {
    // C# 版只在沒有正常結束時才結束行程樹。Start-Process 啟動的 ping 不繼承 stdout 的管線，PowerShell 結束後就算完成。
    let started = Started::default();
    let background = format!("Start-Process ping -WindowStyle Hidden -ArgumentList '{}'", LONG_PING.join(" "));
    let arguments = ["-NoProfile", "-NonInteractive", "-Command", &background];

    let result =
        run_with(&started.runner(), "powershell.exe", &arguments, &[], GENEROUS_TIMEOUT, &Cancel::none()).unwrap();

    // 只看 ping：電腦忙的時候，剛結束的 conhost.exe 還在行程清單裡，也掛在 PowerShell 下面（2026-12-24 同時跑 16 個，
    // 320 次看到 29 次，ping 每次都還在）。以前連它一起檢查，偶爾會失敗。
    assert_eq!((result.exit_code, result.timed_out), (0, false), "PowerShell 啟動不了 ping，或逾時");
    let left: Vec<OwnedHandle> = pings_of(started.id()).into_iter().filter_map(open).collect();
    assert!(!left.is_empty(), "找不到 ping：跟著 PowerShell 一起結束了，或沒有掛在它下面");
    for process in &left {
        assert!(!has_exited(process), "ping 剛剛才結束");
        // SAFETY: 控制代碼有效，而且有 PROCESS_TERMINATE 權限。
        unsafe { TerminateProcess(process.as_raw_handle(), 0) };
    }
}

#[test]
fn 取消會結束子行程並往外丟() {
    let started = Started::default();
    let token = CancellationToken::new();
    let runner = started.runner_with({
        let token = token.clone();
        move || {
            let token = token.clone();
            std::thread::spawn(move || {
                std::thread::sleep(CANCEL_DELAY);
                token.cancel();
            });
        }
    });
    let clock = SystemClock;
    let start = clock.timestamp();

    let result = run_with(&runner, "ping", &LONG_PING, &[], GENEROUS_TIMEOUT, &token.into());

    assert!(matches!(result, Err(CoreError::Cancelled)));
    assert!(clock.elapsed_since(start) < PROMPT_RETURN);
    assert!(started.has_exited());
}

#[test]
fn 還在啟動時就取消也不留下行程() {
    // 取消和建立行程同時發生：不管誰先，回傳時行程都不在了。
    for delay in 0..5 {
        let started = Started::default();
        let token = CancellationToken::new();
        let canceller = std::thread::spawn({
            let token = token.clone();
            move || {
                std::thread::sleep(Duration::from_millis(delay * 3));
                token.cancel();
            }
        });

        let result = run_with(&started.runner(), "ping", &LONG_PING, &[], GENEROUS_TIMEOUT, &token.into());

        assert!(matches!(result, Err(CoreError::Cancelled)));
        assert!(!started.any() || started.has_exited());
        canceller.join().unwrap();
    }
}

#[test]
fn 已取消就不啟動() {
    let started = Started::default();
    let token = CancellationToken::new();
    token.cancel();

    let result = run_with(&started.runner(), "cmd.exe", &["/c", "exit", "0"], &[], GENEROUS_TIMEOUT, &token.into());

    assert!(matches!(result, Err(CoreError::Cancelled)));
    assert!(!started.any());
}

#[test]
fn 移除指定的環境變數且不分大小寫() {
    // 用測試專屬的變數名稱驗證 Q32 的移除機制，不在測試行程裡設定 GH_TOKEN。
    const NAME: &str = "ISITGREENYET_TEST_REMOVED_VARIABLE";
    // SAFETY: 在 Windows 上改環境變數不影響其他執行緒的安全（標準函式庫的文件）。
    unsafe { std::env::set_var(NAME, "present") };
    let echo = format!("%{NAME}%");
    let run = |remove: &[&str]| {
        let runner = WindowsProcessRunner::new();
        run_with(&runner, "cmd.exe", &["/c", "echo", &echo], remove, GENEROUS_TIMEOUT, &Cancel::none()).unwrap()
    };

    assert_eq!(run(&[]), finished(0, "present\r\n"));
    // cmd.exe 遇到沒有定義的變數會原樣印出 %名稱%。
    assert_eq!(run(&[&NAME.to_lowercase()]), finished(0, &format!("%{NAME}%\r\n")));
    // 空的名稱略過。
    assert_eq!(run(&[""]), finished(0, "present\r\n"));
}

#[test]
fn 逾時不合理時不啟動行程() {
    for milliseconds in [0, -5] {
        let started = Started::default();

        let result = run_with(
            &started.runner(),
            "cmd.exe",
            &["/c", "exit", "0"],
            &[],
            TimeSpan::from_millis(milliseconds),
            &Cancel::none(),
        );

        assert!(matches!(result, Err(CoreError::Argument(_))), "{milliseconds}");
        assert!(!started.any());
    }
}

#[test]
fn 可以不設逾時() {
    let runner = WindowsProcessRunner::new();

    let result = run_with(&runner, "cmd.exe", &["/c", "exit", "0"], &[], INFINITE, &Cancel::none());

    assert_eq!(result.unwrap(), finished(0, ""));
}
