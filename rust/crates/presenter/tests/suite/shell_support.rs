//! 啟動、結束與 [`AppHost`] 的測試共用的假物件：假的 UI 佇列、假的 gh 與認證管理員、記下呼叫順序的 [`FakeShell`]。
//! `tests/shell_language.rs` 也用這個檔案。
#![allow(dead_code, reason = "兩個測試執行檔各用一部分")]

use std::collections::{BTreeSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use iigy_core::auth::{CredentialStore, ProcessResult, ProcessRunner};
use iigy_core::cancel::Cancel;
use iigy_core::http::{HttpTransport, TransportError};
use iigy_core::logging::SecretRedactor;
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::{BoxFuture, CoreError, Result};
use iigy_presenter::app_host::{AppHost, AppHostPlatform, StartupEntry, UiTask};
use iigy_presenter::app_startup::{Launch, Shell, Signal, SingleInstance};
use iigy_presenter::unhandled_error_reporter::AppErrors;
use iigy_test_support::{FakeHttp, ManualClock, TAIPEI, TempWorkspace};
use parking_lot::{Condvar, Mutex};

pub const APP_VERSION: &str = "1.2.3+0123456789abcdef0123456789abcdef01234567";

pub fn start() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO)
}

// ── UI 執行緒 ─────────────────────────────────────────────────────

/// 假的 UI 佇列：工作由測試的執行緒自己跑。
#[derive(Default)]
pub struct FakeUi {
    tasks: Mutex<VecDeque<UiTask>>,
    arrived: Condvar,
    /// `events_ready` 被呼叫了幾次。
    ready: Mutex<usize>,
}

impl FakeUi {
    fn post(&self, task: UiTask) {
        self.tasks.lock().push_back(task);
        self.arrived.notify_all();
    }

    /// 等到有工作為止，在目前的執行緒執行一個。
    pub fn run_next(&self) {
        /// 只有程式真的寫錯時才會等滿；有上限，測試才不會一直卡著。
        const LIMIT: Duration = Duration::from_secs(120);

        let task = {
            let mut tasks = self.tasks.lock();
            let waited = self.arrived.wait_while_for(&mut tasks, |tasks| tasks.is_empty(), LIMIT);
            assert!(!waited.timed_out(), "沒有等到 UI 執行緒的工作");
            tasks.pop_front().expect("a task")
        };
        task();
    }

    pub fn pending(&self) -> usize {
        self.tasks.lock().len()
    }

    pub fn ready_count(&self) -> usize {
        *self.ready.lock()
    }
}

// ── 平台 ──────────────────────────────────────────────────────────

/// 沒有安裝 gh。
struct NoGh;

impl ProcessRunner for NoGh {
    fn run<'a>(
        &'a self,
        _: &'a str,
        _: &'a [&'a str],
        _: &'a BTreeSet<&'a str>,
        _: TimeSpan,
        _: &'a Cancel,
    ) -> BoxFuture<'a, Result<ProcessResult>> {
        let result = ProcessResult { started: false, exit_code: -1, standard_output: String::new(), timed_out: false };
        Box::pin(std::future::ready(Ok(result)))
    }
}

struct NoCredentials;

impl CredentialStore for NoCredentials {
    fn read(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn write(&self, _: &str, _: &str) -> Result<()> {
        unreachable!("tests do not store credentials")
    }

    fn delete(&self, _: &str) -> Result<()> {
        unreachable!("tests do not store credentials")
    }
}

struct NoStartupEntry;

impl StartupEntry for NoStartupEntry {
    fn is_enabled(&self) -> bool {
        false
    }

    fn needs_rewrite(&self) -> bool {
        false
    }

    fn set_enabled(&self, _: bool) -> Result<()> {
        unreachable!("tests do not change the startup entry")
    }
}

pub fn no_network() -> Arc<FakeHttp> {
    FakeHttp::new(|_| Err(TransportError::new("offline")))
}

pub fn platform(ui: &Arc<FakeUi>, time: Arc<dyn TimeProvider>, transport: Arc<dyn HttpTransport>) -> AppHostPlatform {
    AppHostPlatform {
        transport,
        credentials: Arc::new(NoCredentials),
        credential_target: "iigy-tests:github.com".to_owned(),
        processes: Arc::new(NoGh),
        startup_entry: Arc::new(NoStartupEntry),
        time,
        app_version: APP_VERSION.to_owned(),
        post_to_ui: {
            let ui = ui.clone();
            Arc::new(move |task| ui.post(task))
        },
        events_ready: {
            let ui = ui.clone();
            Arc::new(move || *ui.ready.lock() += 1)
        },
    }
}

// ── Shell ─────────────────────────────────────────────────────────

type Probe = Box<dyn FnMut(&str)>;

/// 記下每個方法的呼叫順序；可以指定哪一個失敗。
pub struct FakeShell {
    pub ui: Arc<FakeUi>,
    pub transport: Arc<dyn HttpTransport>,
    pub calls: Vec<String>,
    /// 這個方法回錯誤。
    pub fails: Option<&'static str>,
    /// 這個方法 panic。
    pub panics: Option<&'static str>,
    pub already_running: bool,
    pub refresh_signal_error: Option<CoreError>,
    /// 每個方法一開始呼叫，用來看當時的狀態。
    pub probe: Option<Probe>,
    pub activation: Option<Signal>,
    pub refresh: Option<Signal>,
    pub message_boxes: Vec<String>,
}

pub const FAILURE: &str = "測試要求失敗";

impl Default for FakeShell {
    fn default() -> Self {
        Self {
            ui: Arc::default(),
            transport: no_network(),
            calls: Vec::new(),
            fails: None,
            panics: None,
            already_running: false,
            refresh_signal_error: None,
            probe: None,
            activation: None,
            refresh: None,
            message_boxes: Vec::new(),
        }
    }
}

impl FakeShell {
    fn call(&mut self, name: &'static str) -> Result<()> {
        self.calls.push(name.to_owned());
        if let Some(probe) = &mut self.probe {
            probe(name);
        }
        assert!(self.panics != Some(name), "{FAILURE}");
        if self.fails == Some(name) { Err(CoreError::InvalidOperation(FAILURE.to_owned())) } else { Ok(()) }
    }

    pub fn take_calls(&mut self) -> Vec<String> {
        std::mem::take(&mut self.calls)
    }
}

impl Shell for FakeShell {
    fn acquire_single_instance(&mut self) -> Result<SingleInstance> {
        self.call("acquire_single_instance")?;
        Ok(if self.already_running {
            SingleInstance::AlreadyRunning
        } else {
            SingleInstance::First { refresh_signal_error: self.refresh_signal_error.take() }
        })
    }

    fn signal_existing_instance(&mut self) {
        self.call("signal_existing_instance").expect("infallible");
    }

    fn create_platform(&mut self, time: Arc<dyn TimeProvider>) -> Result<AppHostPlatform> {
        self.call("create_platform")?;
        Ok(platform(&self.ui, time, self.transport.clone()))
    }

    fn create_main_window(&mut self, _: &mut AppHost) -> Result<()> {
        self.call("create_main_window")
    }

    fn create_tray_icon(&mut self, _: &mut AppHost) -> Result<()> {
        self.call("create_tray_icon")
    }

    fn set_tray_available(&mut self, available: bool) {
        self.call(if available { "tray available" } else { "tray unavailable" }).expect("infallible");
    }

    fn create_toast(&mut self, _: &mut AppHost) -> Result<()> {
        self.call("create_toast")
    }

    fn listen_to_other_instances(&mut self, activation: Signal, refresh: Signal) -> Result<()> {
        self.call("listen_to_other_instances")?;
        self.activation = Some(activation);
        self.refresh = Some(refresh);
        Ok(())
    }

    fn subscribe_system_events(&mut self, _: &mut AppHost) -> Result<()> {
        self.call("subscribe_system_events")
    }

    fn show_main_window(&mut self) -> Result<()> {
        self.call("show_main_window")
    }

    fn close_windows(&mut self, host: Option<&mut AppHost>) {
        let name = if host.is_some() { "close_windows" } else { "close_windows without host" };
        self.call(name).expect("infallible");
    }

    fn close_toast(&mut self) {
        self.call("close_toast").expect("infallible");
    }

    fn remove_tray_icon(&mut self) {
        self.call("remove_tray_icon").expect("infallible");
    }

    fn unsubscribe_system_events(&mut self) -> Result<()> {
        self.call("unsubscribe_system_events")
    }

    fn release_single_instance(&mut self) {
        self.call("release_single_instance").expect("infallible");
    }

    fn show_system_message_box(&mut self, message: &str) {
        self.call("show_system_message_box").expect("infallible");
        self.message_boxes.push(message.to_owned());
    }
}

// ── 啟動 ──────────────────────────────────────────────────────────

/// 一次啟動要的東西。
pub struct Setup {
    pub workspace: TempWorkspace,
    pub errors: AppErrors,
}

impl Setup {
    pub fn new() -> Self {
        let workspace = TempWorkspace::new();
        let redactor = Arc::new(SecretRedactor::new());
        Self { errors: AppErrors::new(workspace.paths().error_log_path(), redactor), workspace }
    }

    pub fn launch(&self, display_culture: Option<&str>, arguments: &[&str]) -> Launch {
        Launch {
            paths: self.workspace.paths().clone(),
            time: ManualClock::with_offset(start(), TAIPEI),
            started_at_utc: start(),
            display_culture: display_culture.map(str::to_owned),
            arguments: arguments.iter().map(|argument| (*argument).to_owned()).collect(),
        }
    }

    pub fn error_log(&self) -> String {
        read(&self.workspace.paths().error_log_path())
    }

    pub fn settings_json(&self) -> String {
        read(&self.workspace.paths().settings_path())
    }
}

pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

// ── 和 C# 版比對 ──────────────────────────────────────────────────

/// `rust/tools/golden-shell` 產生的一個比對檔，每一行一筆。
pub fn golden_lines(name: &str) -> Vec<serde_json::Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let lines: Vec<serde_json::Value> = text.lines().map(|line| serde_json::from_str(line).expect(line)).collect();
    assert!(!lines.is_empty(), "{name} is empty");
    lines
}

/// 所有不同的地方一次列出來，方便看出是哪一類的差異。
#[track_caller]
pub fn assert_no_differences(differences: &[String]) {
    const SHOWN: usize = 15;
    assert!(
        differences.is_empty(),
        "{} 筆不同\n{}",
        differences.len(),
        differences[..differences.len().min(SHOWN)].join("\n")
    );
}

/// error.log 新增的紀錄：標題；被擋下的連結（不是例外）另外接上內容。
#[derive(Default)]
pub struct LogReader {
    seen: usize,
}

impl LogReader {
    pub fn new_entries(&mut self, text: &str) -> Vec<String> {
        let entries: Vec<String> = text
            .trim_start_matches('\u{feff}')
            .split("\r\n\r\n")
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                let (head, body) = entry.split_once("\r\n").expect("two lines");
                let context = head.split_once("] ").expect("time").1;
                if context == "開啟連結" { format!("{context}|{body}") } else { context.to_owned() }
            })
            .collect();
        let added = entries[self.seen..].to_vec();
        self.seen = entries.len();
        added
    }
}
