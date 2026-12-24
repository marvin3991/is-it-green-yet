//! 真的啟動外部程式（ProcessRunner.cs）：不開視窗、只讀 stdout；stderr 丟棄（可能含 gh 的到期警告，不解析也不記錄）。
//!
//! 逾時或取消時結束整個行程樹，並等啟動的那一個真的結束才回傳，不留下孤兒行程。
//! stdout 只放進回傳值；這裡的錯誤都不帶 stdout（gh 的 stdout 就是 token，spec §13.4）。
//!
//! 啟動、讀管線、等結束都會擋住執行緒，所以放在自己的執行緒上做；引擎的執行緒只等結果、取消或到期。

use std::collections::BTreeSet;
use std::env;
use std::ffi::OsStr;
use std::future::pending;
use std::io::Read;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use iigy_core::auth::{ProcessResult, ProcessRunner};
use iigy_core::cancel::{Cancel, Raced, race};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::{BoxFuture, CoreError, Result};
use tokio::sync::oneshot;
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
};

use crate::clock::SystemClock;
use crate::os_error;

/// 沒有退出碼可回報（沒啟動，或逾時被結束）時的 `ProcessResult::exit_code`。
pub const NO_EXIT_CODE: i32 = -1;

/// 不設逾時（.NET 的 `Timeout.InfiniteTimeSpan`）。
pub const INFINITE: TimeSpan = TimeSpan::from_millis(-1);

/// 設計選擇：結束行程樹後最多等這麼久確認它真的結束；TerminateJobObject 通常立即生效。
const EXIT_WAIT_AFTER_KILL: TimeSpan = TimeSpan::from_secs(5);

/// 被我們結束的行程的結束碼；沒有人會讀。
const KILLED_EXIT_CODE: u32 = 1;

/// UTF-8 的 BOM；.NET 讀 stdout 時會去掉。
const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

type StartedHook = Arc<dyn Fn(u32) + Send + Sync>;

#[derive(Clone, Default)]
pub struct WindowsProcessRunner {
    process_started: Option<StartedHook>,
}

impl WindowsProcessRunner {
    pub fn new() -> Self {
        Self::default()
    }

    /// 測試用：子行程開始執行之前收到它的 PID，用來確認逾時或取消後行程真的被結束。
    #[doc(hidden)]
    pub fn with_process_started(hook: impl Fn(u32) + Send + Sync + 'static) -> Self {
        Self { process_started: Some(Arc::new(hook)) }
    }

    async fn run_core(
        &self,
        file_name: &str,
        arguments: &[&str],
        remove_environment_variables: &BTreeSet<&str>,
        timeout: TimeSpan,
        cancel: &Cancel,
    ) -> Result<ProcessResult> {
        if file_name.trim().is_empty() {
            return Err(CoreError::Argument("要執行的程式不能是空的。".to_owned()));
        }
        if timeout <= TimeSpan::ZERO && timeout != INFINITE {
            return Err(CoreError::Argument("逾時必須大於 0。".to_owned()));
        }
        cancel.check()?;

        // 期限從啟動前就開始算。
        let clock = SystemClock;
        let deadline = if timeout == INFINITE { Box::pin(pending()) } else { clock.delay(timeout) };
        let tree = Arc::new(ProcessTree::new()?);
        let command = create_command(file_name, arguments, remove_environment_variables);
        let (done, mut finished) = oneshot::channel();
        let work = {
            let tree = tree.clone();
            let process_started = self.process_started.clone();
            move || {
                // 接收端不在了（呼叫端被丟掉）就沒有人要結果；行程樹在 `tree` 丟掉時結束。
                let _ = done.send(run_to_end(command, &tree, process_started.as_deref()));
            }
        };
        thread::Builder::new().name("ProcessRunner".to_owned()).spawn(work)?;

        let timed_out = match race(&mut finished, cancel, deadline).await {
            Raced::Done(Ok(result)) => return result,
            Raced::Done(Err(_)) => {
                return Err(CoreError::InvalidOperation("執行外部程式的執行緒沒有回報結果。".to_owned()));
            }
            Raced::Cancelled => false,
            Raced::TimedOut => true,
        };

        // 逾時或取消：結束整個行程樹，不留孤兒行程；等不到就不等了，不讓呼叫端跟著卡住。
        tree.kill();
        race(finished, &Cancel::none(), clock.delay(EXIT_WAIT_AFTER_KILL)).await;
        if timed_out {
            Ok(ProcessResult {
                started: true,
                exit_code: NO_EXIT_CODE,
                standard_output: String::new(),
                timed_out: true,
            })
        } else {
            Err(CoreError::Cancelled)
        }
    }
}

impl ProcessRunner for WindowsProcessRunner {
    fn run<'a>(
        &'a self,
        file_name: &'a str,
        arguments: &'a [&'a str],
        remove_environment_variables: &'a BTreeSet<&'a str>,
        timeout: TimeSpan,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ProcessResult>> {
        Box::pin(self.run_core(file_name, arguments, remove_environment_variables, timeout, cancel))
    }
}

/// 在 `PATH` 裡找執行檔；沒有副檔名時是 `.exe`。找不到是 `None`。
///
/// 交給標準函式庫或 `CreateProcess` 的話會先找 exe 所在的資料夾：放在「下載」裡執行時，旁邊的 `gh.exe` 會被當成 gh
/// （C# 版的已知限制第 37 項）。相對路徑的項目會跟著目前資料夾變，不看。
fn find_program(file_name: &str, path: &OsStr) -> Option<PathBuf> {
    let has_extension = file_name.contains('.');
    let file_name = if has_extension { file_name.to_owned() } else { format!("{file_name}.exe") };
    env::split_paths(path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(&file_name))
        // 不跟著連結走：Microsoft Store 的執行別名（WindowsApps）可以啟動，但不能當成一般的檔案打開。
        .find(|program| program.symlink_metadata().is_ok_and(|found| !found.is_dir()))
}

fn create_command(
    file_name: &str,
    arguments: &[&str],
    remove_environment_variables: &BTreeSet<&str>,
) -> Option<Command> {
    let mut command = Command::new(find_program(file_name, &env::var_os("PATH")?)?);
    command
        .args(arguments)
        // stdin 接上後立即關閉：子行程若要讀輸入會直接讀到結尾，不會卡到逾時。
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // 先暫停，放進 job 之後才開始執行：它才來不及在外面產生子行程。
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    // Windows 的環境變數名稱不分大小寫，標準函式庫的 `env_remove` 也是。
    for name in remove_environment_variables.iter().filter(|name| !name.is_empty()) {
        command.env_remove(name);
    }
    Some(command)
}

/// 在自己的執行緒上執行到結束。
fn run_to_end(
    command: Option<Command>,
    tree: &ProcessTree,
    process_started: Option<&(dyn Fn(u32) + Send + Sync)>,
) -> Result<ProcessResult> {
    let Some(Ok(mut child)) = command.map(|mut command| command.spawn()) else {
        // 找不到執行檔（spec §13.1：找不到 gh →「沒有安裝 gh」），或沒有權限執行。
        return Ok(ProcessResult {
            started: false,
            exit_code: NO_EXIT_CODE,
            standard_output: String::new(),
            timed_out: false,
        });
    };
    if let Err(error) = tree.adopt(&child) {
        // 還在暫停、不在 job 裡，要自己結束它。
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    if let Some(process_started) = process_started {
        process_started(child.id());
    }
    drop(child.stdin.take());
    resume(child.id())?;

    let mut output = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        stdout.read_to_end(&mut output)?;
    }
    let status = child.wait()?;
    tree.release();
    Ok(ProcessResult {
        started: true,
        exit_code: status.code().unwrap_or(NO_EXIT_CODE),
        standard_output: String::from_utf8_lossy(output.strip_prefix(UTF8_BOM).unwrap_or(&output)).into_owned(),
        timed_out: false,
    })
}

/// 讓 CREATE_SUSPENDED 建立的行程開始執行。標準函式庫沒有給主執行緒的控制代碼，從系統的執行緒清單找。
/// 這時行程裡只有一條執行緒。
fn resume(process_id: u32) -> Result<()> {
    // SAFETY: 沒有指標參數；第二個參數在 TH32CS_SNAPTHREAD 時不看。
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(os_error::last());
    }
    // SAFETY: 剛剛成功取得，由這裡擁有，用 CloseHandle 關閉。
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..THREADENTRY32::default() };
    // SAFETY: `entry` 是有效的區域變數，`dwSize` 已經填好。
    let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) } != 0;
    while found {
        if entry.th32OwnerProcessID == process_id {
            // SAFETY: 沒有指標參數。
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if thread.is_null() {
                return Err(os_error::last());
            }
            // SAFETY: 剛剛成功開啟，由這裡擁有，用 CloseHandle 關閉。
            let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
            // SAFETY: 控制代碼有效，而且有 THREAD_SUSPEND_RESUME 權限。
            let previous = unsafe { ResumeThread(thread.as_raw_handle()) };
            return if previous == u32::MAX { Err(os_error::last()) } else { Ok(()) };
        }
        // SAFETY: 同 Thread32First。
        found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) } != 0;
    }
    // 行程已經被結束（取消和啟動同時發生）：沒有東西要繼續，後面會讀到管線結尾。
    Ok(())
}

/// 子行程與它產生的所有行程（job object）。沒有呼叫 [`Self::release`] 就丟掉時，還在跑的會被系統結束，
/// 所以不管這裡怎麼離開、甚至程式當掉，都不會留下孤兒行程。
struct ProcessTree {
    job: OwnedHandle,
    killed: AtomicBool,
}

impl ProcessTree {
    fn new() -> Result<Self> {
        // SAFETY: 兩個指標都可以是 null：預設的安全性、沒有名稱。
        let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if job.is_null() {
            return Err(os_error::last());
        }
        // SAFETY: 剛剛成功取得，由這裡擁有，用 CloseHandle 關閉。
        let tree = Self { job: unsafe { OwnedHandle::from_raw_handle(job) }, killed: AtomicBool::new(false) };
        tree.set_limit(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        Ok(tree)
    }

    fn set_limit(&self, flags: JOB_OBJECT_LIMIT) -> Result<()> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: `limits` 是這個資訊類別要的結構，長度就是它的大小。
        let set = unsafe {
            SetInformationJobObject(
                self.job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if set == 0 { Err(os_error::last()) } else { Ok(()) }
    }

    /// 收進 job；之後它產生的行程也都在裡面。
    fn adopt(&self, child: &Child) -> Result<()> {
        // SAFETY: 兩個控制代碼都有效。
        if unsafe { AssignProcessToJobObject(self.job.as_raw_handle(), child.as_raw_handle()) } == 0 {
            return Err(os_error::last());
        }
        // `kill` 可能在行程建立到一半時就呼叫過，那時 job 還是空的。先放進去再看旗標、`kill` 先設旗標再結束，一定有一邊會做到。
        if self.killed.load(Ordering::SeqCst) {
            self.terminate();
        }
        Ok(())
    }

    fn kill(&self) {
        self.killed.store(true, Ordering::SeqCst);
        self.terminate();
    }

    fn terminate(&self) {
        // SAFETY: 控制代碼有效。job 是空的或行程都已經結束時沒有作用；失敗時 `kill` 的呼叫端照樣只等一段時間。
        unsafe { TerminateJobObject(self.job.as_raw_handle(), KILLED_EXIT_CODE) };
    }

    /// 正常結束：它留在背景的行程不歸我們管（C# 版也只在沒有正常結束時才結束行程樹）。
    fn release(&self) {
        // 失敗時背景行程會被一起結束，不影響已經拿到的結果。
        let _ = self.set_limit(0);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use iigy_test_support::TempWorkspace;

    use super::*;

    fn find(file_name: &str, directories: &[&Path]) -> Option<PathBuf> {
        find_program(file_name, &env::join_paths(directories).unwrap())
    }

    #[test]
    fn 照path的順序找執行檔() {
        let workspace = TempWorkspace::new();
        let [empty, first, second] = ["空的", "第一個", "第二個"].map(|name| workspace.file(name));
        for directory in [&empty, &first, &second] {
            fs::create_dir(directory).unwrap();
        }
        fs::write(first.join("gh.exe"), "").unwrap();
        fs::write(second.join("gh.exe"), "").unwrap();
        fs::write(second.join("gh.cmd"), "").unwrap();
        // 同名的資料夾不是執行檔。
        fs::create_dir(empty.join("gh.exe")).unwrap();

        assert_eq!(find("gh", &[&empty, &first, &second]), Some(first.join("gh.exe")));
        assert_eq!(find("gh.exe", &[&second, &first]), Some(second.join("gh.exe")));
        assert_eq!(find("gh.cmd", &[&first, &second]), Some(second.join("gh.cmd")));
        assert_eq!(find("gh", &[&empty]), None);
        assert_eq!(find("gh", &[]), None);
    }

    #[test]
    fn 不看path裡的相對路徑與空的項目() {
        // 測試的目前資料夾是這個 crate 的資料夾。
        assert!(Path::new("src/lib.rs").is_file());

        assert_eq!(find("lib.rs", &[Path::new("src"), Path::new(""), Path::new(r".\src")]), None);
    }
}
