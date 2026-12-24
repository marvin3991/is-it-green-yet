//! 把一個情境交給 Rust 版的引擎跑完，回傳看得到的每一件事。引擎跑的是真的背景迴圈（[`MonitorEngine::start`]），在單一執行緒的
//! 執行環境裡：一件工作做到要等待才換下一件。C# 版在 rust/tools/engine-diff/ScenarioRunner.cs，兩邊要一起改。

use std::cmp::Ordering as CmpOrdering;
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Weak};

use iigy_core::auth::{TokenProvider, TokenResult, TokenSource};
use iigy_core::cancel::{Cancel, CancellationToken, or_cancelled};
use iigy_core::data::{CacheRepository, clear_all_pools, database_initializer};
use iigy_core::engine::{EngineCommand, EngineDependencies, MonitorEngine, MonitorSnapshot};
use iigy_core::github::WriteAction;
use iigy_core::localization::AppLanguage;
use iigy_core::logging::{ApiLog, ErrorLog, SecretRedactor};
use iigy_core::models::{AppSettings, AuthMode, RefreshMode, RepoOverride};
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::{BoxFuture, CoreError, NEW_LINE, Result};
use iigy_test_support::TempWorkspace;
use parking_lot::Mutex;
use rusqlite::Connection;
use serde_json::Value;
use tokio::task::JoinHandle;

use super::canonical::{self, Canonical, USER_AGENT};
use super::clock::ScenarioClock;
use super::json::{flag, list, number, string, text, whole};
use super::server::{ScenarioServer, token_text};

/// 一個步驟最多醒來幾次；超過代表迴圈停不下來。
const MAX_WAKES: usize = 20_000;

/// 同一刻連續幾步沒有送出請求就當成空轉，讓時間前進 1 毫秒。
const IDLE_STEPS_BEFORE_SPIN: u32 = 20;

/// SQLite 檔頭的長度。
const HEADER_SIZE: usize = 100;

fn start() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO)
}

pub fn run(scenario: &Value) -> Vec<String> {
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    runtime.block_on(async {
        let runner = Runner::new(scenario);
        for sql in list(scenario, "db") {
            runner.execute(string(sql)).expect("the database is intact before the engine starts");
        }

        runner.start_engine().await;
        for (index, op) in list(scenario, "steps").iter().enumerate() {
            runner.view.add(format!("# {} {op}", index + 1));
            runner.step(op).await;
            runner.settle().await;
            runner.observe(true);
        }

        runner.view.add("# end".to_owned());
        runner.stop_engine().await;
        runner.observe(true);
        runner.dump_files();
        runner.dump_database();
        *runner.held.lock() = None;
        *runner.locker.lock() = None;
        std::mem::take(&mut runner.view.state.lock().lines)
    })
}

struct Runner {
    app_version: String,
    clock: Arc<ScenarioClock>,
    view: Arc<View>,
    server: Arc<ScenarioServer>,
    tokens: Arc<TokenQueue>,
    settings: Arc<Mutex<AppSettings>>,
    redactor: Arc<SecretRedactor>,
    api_log: Arc<ApiLog>,
    error_log: Arc<ErrorLog>,
    cache: Arc<CacheRepository>,
    engine: Mutex<Option<Arc<MonitorEngine>>>,
    users: Mutex<CancellationToken>,
    operations: Mutex<Vec<JoinHandle<()>>>,
    operation: AtomicU32,
    /// 進行中的使用者操作有幾個。
    running: Arc<AtomicU32>,
    /// 上一個使用者操作的步驟因為 `busy` 沒有開始。
    skipped: Mutex<bool>,
    read: Mutex<HashMap<PathBuf, u64>>,
    held: Mutex<Option<File>>,
    /// 另一個程式的連線，拿著 cache.db 的寫入鎖。
    locker: Mutex<Option<Connection>>,
    /// 每一種事件的第幾次要讓處理常式 panic。
    throws: Value,
    /// 每一種事件呼叫過幾次處理常式。
    raised: Arc<Mutex<HashMap<&'static str, i64>>>,
    /// 最後才釋放：資料庫與記錄檔都關好，暫存資料夾才刪得掉。
    workspace: TempWorkspace,
}

/// 寫下來的結果，與上一次寫出去的樣子（只寫不同的地方）。
struct View {
    clock: Arc<ScenarioClock>,
    server: std::sync::OnceLock<Weak<ScenarioServer>>,
    state: Mutex<ViewState>,
}

struct ViewState {
    lines: Vec<String>,
    canonical: Canonical,
    shown: HashMap<String, String>,
    last: Option<Arc<MonitorSnapshot>>,
    shown_at: TimeSpan,
    shown_due: String,
    shown_status: String,
    idle_steps: u32,
    idle_since: (u64, TimeSpan),
}

impl Runner {
    fn new(scenario: &Value) -> Arc<Self> {
        let clock = ScenarioClock::new(start());
        let workspace = TempWorkspace::new();
        let paths = workspace.paths();
        let redactor = Arc::new(SecretRedactor::new());
        let api_log = Arc::new(ApiLog::new(paths.logs_directory(), redactor.clone(), clock.clone()));
        let error_log = Arc::new(ErrorLog::new(paths.root_directory(), redactor.clone(), clock.clone()));
        let database_path = paths.cache_db_path();
        database_initializer::ensure(&database_path, clock.as_ref()).expect("cache.db");
        let cache = Arc::new(CacheRepository::new(database_path, clock.clone()));
        let mut settings = AppSettings { check_for_updates: false, ..AppSettings::default() };
        patch(&mut settings, &scenario["settings"]);
        let mut read = HashMap::new();
        for (path, name) in [(paths.logs_directory().join("api.log"), "api"), (paths.error_log_path(), "error")] {
            let size = number(&scenario["logs"], name, 0);
            if size > 0 {
                fill_log(&path, size as usize);
                read.insert(path, size as u64);
            }
        }
        let view = Arc::new(View {
            clock: clock.clone(),
            server: std::sync::OnceLock::new(),
            state: Mutex::new(ViewState {
                lines: Vec::new(),
                canonical: Canonical::new(start()),
                shown: HashMap::new(),
                last: None,
                shown_at: TimeSpan::ZERO,
                shown_due: String::new(),
                shown_status: String::new(),
                idle_steps: 0,
                idle_since: (0, TimeSpan::ZERO),
            }),
        });
        Arc::new_cyclic(|me: &Weak<Self>| {
            let trace = view.clone();
            let performer = me.clone();
            let server = ScenarioServer::new(
                scenario,
                clock.clone(),
                Box::new(move |line| trace.add(line)),
                Box::new(move |op| performer.upgrade().expect("the runner is alive").perform(op)),
            );
            view.server.set(Arc::downgrade(&server)).expect("set once");
            Self {
                app_version: text(scenario, "app").unwrap_or("0.4.0").to_owned(),
                tokens: Arc::new(TokenQueue::new(clock.clone(), list(scenario, "tokens"))),
                settings: Arc::new(Mutex::new(settings)),
                engine: Mutex::default(),
                users: Mutex::default(),
                operations: Mutex::default(),
                operation: AtomicU32::new(0),
                running: Arc::default(),
                skipped: Mutex::default(),
                read: Mutex::new(read),
                held: Mutex::default(),
                locker: Mutex::default(),
                throws: scenario["throws"].clone(),
                raised: Arc::default(),
                clock,
                view,
                server,
                redactor,
                api_log,
                error_log,
                cache,
                workspace,
            }
        })
    }

    fn engine(&self) -> Arc<MonitorEngine> {
        self.engine.lock().clone().expect("the engine is running")
    }

    // ── 步驟 ──────────────────────────────────────────────────────

    async fn step(&self, op: &Value) {
        match string(&op[0]) {
            "run" => self.run_for(milliseconds(&op[1]), milliseconds(&op[2])).await,
            "jump" => {
                self.server.jumped();
                self.clock.advance(milliseconds(&op[1]));
            }
            "restart" => {
                self.stop_engine().await;
                self.clock.advance(milliseconds(&op[1]));
                self.start_engine().await;
            }
            "batch" => op.as_array().expect("a batch")[1..].iter().for_each(|inner| self.perform(inner)),
            _ => self.perform(op),
        }
    }

    /// 不必等待的步驟；規則的 `do` 也用這些（在請求進行中執行）。
    fn perform(&self, op: &Value) {
        match string(&op[0]) {
            "wall" => self.clock.shift_wall(milliseconds(&op[1])),
            "mono" => {
                self.server.jumped();
                self.clock.advance_monotonic(milliseconds(&op[1]));
            }
            "zone" => self.clock.set_zone(TimeSpan::from_mins(whole(&op[1]))),
            "tick" => self.engine().tick(),
            "cmd" => self.engine().post(command(op)),
            "settings" => {
                patch(&mut self.settings.lock(), &op[1]);
                let settings = self.settings.lock().clone();
                self.engine().post(EngineCommand::SettingsChanged(Box::new(settings)));
            }
            "copy" | "check" | "write" if self.busy(op) => self.view.add("busy".to_owned()),
            "copy" => {
                let (repo_id, run_id) = (whole(&op[1]), whole(&op[2]));
                self.operate(async move |engine, cancel| {
                    engine.copy_failed_log(repo_id, run_id, &cancel).await.map(|result| canonical::copied(&result))
                });
            }
            "check" => self.operate(async |engine, cancel| {
                engine.check_connection(&cancel).await.map(|result| canonical::checked(&result))
            }),
            "write" => {
                let action = write_action(string(&op[1]));
                let (repo_id, run_id, attempt) = (whole(&op[2]), whole(&op[3]), whole(&op[4]) as i32);
                self.operate(async move |engine, cancel| {
                    let result = engine.send_write(action, repo_id, run_id, attempt, &cancel).await;
                    result.map(|result| canonical::written(&result))
                });
            }
            "cancelUsers" => std::mem::take(&mut *self.users.lock()).cancel(),
            "world" => {
                self.server.apply_due_events();
                self.server.apply(&op.as_array().expect("an operation")[1..]);
            }
            "rule" => self.server.add_rule(op[1].clone()),
            "unrule" => self.server.remove_rules(op[1].as_str()),
            "net" => self.server.set_network_down(op[1] == false),
            "tokens" => self.tokens.replace(op[1].as_array().expect("tokens")),
            "corrupt" => self.corrupt(string(&op[1])),
            "garbage" => {
                // 檔頭壞掉：開啟時就回 SQLITE_NOTADB。
                clear_all_pools();
                self.overwrite(0, HEADER_SIZE);
            }
            "hold" => {
                let mut held = self.held.lock();
                if held.is_none() {
                    *held = Some(open_without_delete_sharing(&self.database_path()));
                }
            }
            "release" => *self.held.lock() = None,
            "lock" => {
                // 另一個程式開始寫入、一直沒有結束：引擎的每次寫入都真的等到 SQLite 放棄（30 秒），所以產生器不用這個步驟。
                let connection = Connection::open(self.database_path()).expect("cache.db");
                connection.execute_batch("BEGIN IMMEDIATE;").expect("nobody else is writing");
                *self.locker.lock() = Some(connection);
            }
            "unlock" => *self.locker.lock() = None,
            "sql" => {
                if let Err(code) = self.execute(string(&op[1])) {
                    self.view.add(format!("sql failed {code}"));
                }
            }
            other => panic!("不認得的步驟：{other}"),
        }
    }

    /// 推進這麼久，中間每個到期的計時器都各停一次；`tick` 不是 0 時每隔這麼久像 App 一樣呼叫 `tick`。
    async fn run_for(&self, length: TimeSpan, tick: TimeSpan) {
        let end = self.clock.elapsed() + length;
        let mut next_tick = if tick > TimeSpan::ZERO { self.clock.elapsed() + tick } else { TimeSpan::MAX };
        for _ in 0..MAX_WAKES {
            let now = self.clock.elapsed();
            let mut next = next_tick.min(end);
            if let Some(due) = self.clock.due().first() {
                next = next.min(*due);
            }

            self.clock.advance((next - now).max(TimeSpan::ZERO));
            self.settle().await;
            if next == next_tick {
                // 等到期的工作都做完才呼叫：同一刻的先後才固定。
                self.engine().tick();
                next_tick += tick;
                self.settle().await;
            }

            self.observe(false);
            if next >= end {
                return;
            }
        }
        self.view.add(format!("still running after {MAX_WAKES} wakes"));
    }

    /// 讓出執行緒，直到沒有人在做事；到期的計時器一個一個觸發。
    async fn settle(&self) {
        const ROUNDS: usize = 30;
        loop {
            let before = self.clock.reads();
            for _ in 0..ROUNDS {
                tokio::task::yield_now().await;
            }
            if before == self.clock.reads() && !self.clock.fire_next() {
                break;
            }
        }

        let finished: Vec<JoinHandle<()>> =
            self.operations.lock().extract_if(.., |operation| operation.is_finished()).collect();
        for operation in finished {
            operation.await.expect("a user operation does not panic");
        }
    }

    // ── 引擎 ──────────────────────────────────────────────────────

    async fn start_engine(&self) {
        let engine = MonitorEngine::new(EngineDependencies {
            time: self.clock.clone(),
            transport: self.server.clone(),
            paths: self.workspace.paths().clone(),
            cache: self.cache.clone(),
            settings: self.settings.lock().clone(),
            token_provider: self.tokens.clone(),
            api_log: self.api_log.clone(),
            error_log: self.error_log.clone(),
            redactor: self.redactor.clone(),
            user_agent: USER_AGENT.to_owned(),
            started_at_utc: self.clock.utc_now(),
            app_version: self.app_version.clone(),
        });

        // 先登記會失敗的，再登記記錄結果的：前一個失敗時，後一個照樣要收到。
        let fail = self.planned_failure("snapshot");
        engine.on_snapshot(move |_| fail());
        let fail = self.planned_failure("toast");
        engine.on_toast(move |_| fail());
        let fail = self.planned_failure("record");
        engine.on_update_check_recorded(move |_| fail());
        let view = self.view.clone();
        engine.on_snapshot(move |snapshot| view.on_snapshot(snapshot));
        let view = self.view.clone();
        engine.on_toast(move |toast| canonical::toast(toast).into_iter().for_each(|line| view.add(line)));
        let view = self.view.clone();
        let settings = self.settings.clone();
        engine.on_update_check_recorded(move |record| {
            let line = view.state.lock().canonical.record(record);
            view.add(line);
            record.apply_to(&mut settings.lock());
        });
        *self.engine.lock() = Some(engine.clone());
        self.view.state.lock().shown.clear();
        let view = self.view.clone();
        self.operations.lock().push(tokio::spawn(async move {
            if let Err(error) = engine.start(&Cancel::none()).await {
                view.add(format!("start !{}", kind(&error)));
            }
        }));
        self.settle().await;
        self.observe(true);
    }

    /// App 的處理常式出錯：情境的 `throws` 列出每一種事件的第幾次。
    fn planned_failure(&self, name: &'static str) -> impl Fn() + Send + Sync + 'static {
        let planned: Vec<i64> = list(&self.throws, name).iter().map(whole).collect();
        let raised = self.raised.clone();
        move || {
            let count = {
                let mut raised = raised.lock();
                let count = raised.entry(name).or_default();
                *count += 1;
                *count
            };
            assert!(!planned.contains(&count), "模擬處理常式出錯");
        }
    }

    async fn stop_engine(&self) {
        let Some(engine) = self.engine.lock().clone() else { return };
        engine.dispose().await;
        *self.engine.lock() = None;
        self.settle().await;

        // 輪詢與使用者操作的請求同時被取消時，誰先寫記錄沒有固定的先後，排好再比。
        let mut requests = self.request_log();
        requests.sort();
        self.view.push(requests);
    }

    /// 前一個使用者操作還沒結束時不開始新的，除非步驟的最後寫了 `together`，而且前一個操作步驟真的開始了。
    /// 兩個操作排隊時，前一個結束的那一刻是下一個操作先跑、還是引擎的迴圈先跑，在 C# 版要看執行緒池，沒有固定的規則可以比。
    fn busy(&self, op: &Value) -> bool {
        let together = op.as_array().and_then(|op| op.last()).is_some_and(|last| last == "together");
        let mut skipped = self.skipped.lock();
        *skipped = self.running.load(Ordering::Relaxed) > 0 && (*skipped || !together);
        *skipped
    }

    /// 使用者操作和引擎同時進行；完成的那一刻寫下結果。
    fn operate<F>(&self, start: impl FnOnce(Arc<MonitorEngine>, Cancel) -> F + Send + 'static)
    where
        F: Future<Output = Result<String>> + Send + 'static,
    {
        let number = self.operation.fetch_add(1, Ordering::Relaxed) + 1;
        let running = start(self.engine(), Cancel::from(self.users.lock().clone()));
        let view = self.view.clone();
        let active = self.running.clone();
        active.fetch_add(1, Ordering::Relaxed);
        self.operations.lock().push(tokio::spawn(async move {
            let result = running.await.unwrap_or_else(|error| format!("!{}", kind(&error)));
            active.fetch_sub(1, Ordering::Relaxed);
            view.add(format!("done {number} {result}"));
        }));
    }

    // ── 看結果 ────────────────────────────────────────────────────

    fn observe(&self, everything: bool) {
        let due: Vec<String> = self.clock.due().iter().map(|at| canonical::seconds(at.ticks())).collect();
        let due = due.join(" ");
        if due != self.view.state.lock().shown_due {
            self.view.state.lock().shown_due.clone_from(&due);
            self.view.add(format!("due {due}"));
        }

        self.view.push(self.request_log());
        self.view
            .push(canonical::error_entries(&self.new_text(&self.workspace.paths().error_log_path(), "error.log.old")));
        if !everything {
            return;
        }

        let last = {
            let mut state = self.view.state.lock();
            state.idle_steps = 0;
            state.last.clone()
        };
        if let Some(last) = &last {
            self.view.push(canonical::eta(last));
        }

        self.view.add(format!(
            "published {} tokens {}",
            last.map_or(0, |last| last.sequence),
            self.tokens.calls.load(Ordering::Relaxed)
        ));
        self.show_status();
    }

    fn request_log(&self) -> Vec<String> {
        let text = self.new_text(&self.workspace.paths().logs_directory().join("api.log"), "api.1.log");
        let lines = text.split(NEW_LINE).filter(|line| !line.is_empty());
        lines.map(|line| format!("api {}", line.replace('\t', " "))).collect()
    }

    /// 上次讀到哪裡之後多出來的內容。檔案太大而換掉時，先把舊檔剩下的讀完。
    fn new_text(&self, path: &Path, rotated: &str) -> String {
        let Ok(length) = std::fs::metadata(path).map(|file| file.len()) else { return String::new() };
        let read = self.read.lock().insert(path.to_owned(), length).unwrap_or_default();
        match length.cmp(&read) {
            CmpOrdering::Equal => String::new(),
            CmpOrdering::Greater => read_from(path, read),
            CmpOrdering::Less => read_from(&path.with_file_name(rotated), read) + &read_from(path, 0),
        }
    }

    fn show_status(&self) {
        let sql = "SELECT written_at || ' ' || heartbeat_at || ' ' || ifnull(stopped_at, '~') || ' ' || app_version || ' ' \
                   || refresh_started_seq || '/' || refresh_done_seq || '/' || refresh_partial || ' ' || status_json \
                   FROM status_snapshot;";
        let status = match self.query(sql) {
            Ok(rows) => rows.into_iter().next().unwrap_or_else(|| "none".to_owned()),
            Err(code) => format!("unreadable {code}"),
        };
        if status != self.view.state.lock().shown_status {
            self.view.state.lock().shown_status.clone_from(&status);
            self.view.add(format!("status {}", canonical::line(Some(&status))));
        }
    }

    fn dump_files(&self) {
        let root = self.workspace.root();
        let mut files = Vec::new();
        list_files(root, root, &mut files);
        // 連線都關閉時 SQLite 會刪掉附屬檔，和資料的內容無關。
        files.retain(|name| !name.ends_with("-wal") && !name.ends_with("-shm"));
        // C# 版的 error.log 帶堆疊，比較早換檔。
        files.retain(|name| name != "error.log.old");
        // 引擎不寫 .tmp。電腦上別的程式偶爾會在資料庫關閉時留下 CACHE.DB-SHM.tmp。
        files.retain(|name| !name.ends_with(".tmp"));
        files.sort();
        self.view.push(vec![format!("files {}", files.join(" "))]);
    }

    /// 每一張資料表的每一列，值用 SQLite 自己的 quote() 寫成文字。
    fn dump_database(&self) {
        let tables = match self.query("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name;") {
            Ok(tables) => tables,
            Err(code) => return self.view.push(vec![format!("db unreadable {code}")]),
        };
        for table in tables {
            let rows = self.query(&format!("SELECT name FROM pragma_table_info('{table}') ORDER BY cid;")).and_then(
                |columns| {
                    let shown: Vec<String> = columns.iter().map(|column| format!("quote({column})")).collect();
                    let (shown, order) = (shown.join(" || ' ' || "), columns.join(", "));
                    self.query(&format!("SELECT {shown} AS shown FROM {table} ORDER BY {order};"))
                },
            );
            self.view.push(match rows {
                Ok(rows) => rows.into_iter().map(|row| format!("db {table} {row}")).collect(),
                Err(code) => vec![format!("db {table} unreadable {code}")],
            });
        }
    }

    // ── 資料庫 ────────────────────────────────────────────────────

    fn database_path(&self) -> PathBuf {
        self.workspace.paths().cache_db_path()
    }

    /// 失敗時是 SQLite 的主要錯誤碼。
    fn query(&self, sql: &str) -> std::result::Result<Vec<String>, i32> {
        let rows = || -> rusqlite::Result<Vec<String>> {
            let connection = Connection::open(self.database_path())?;
            let mut statement = connection.prepare(sql)?;
            statement.query_map([], |row| row.get(0))?.collect()
        };
        rows().map_err(sqlite_code)
    }

    fn execute(&self, sql: &str) -> std::result::Result<(), i32> {
        let connection = Connection::open(self.database_path()).map_err(sqlite_code)?;
        connection.execute_batch(sql).map_err(sqlite_code)
    }

    /// 把某個資料表的根頁蓋成垃圾：其他資料表都還能讀，讀寫它時才回 SQLITE_CORRUPT（同 `EngineHarness::corrupt_table`）。
    fn corrupt(&self, table: &str) {
        let place = || -> std::result::Result<(u64, usize), i32> {
            // 先把 WAL 寫回主檔：之後蓋掉的頁面才是 SQLite 真正會讀的那一份。
            let checkpoint = Connection::open(self.database_path())
                .and_then(|connection| connection.query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |_| Ok(())));
            checkpoint.map_err(sqlite_code)?;
            let page =
                self.query(&format!("SELECT CAST(rootpage AS TEXT) FROM sqlite_master WHERE name = '{table}';"))?;
            let size = self.query("SELECT CAST(page_size AS TEXT) FROM pragma_page_size;")?;
            Ok((page[0].parse().expect("a page"), size[0].parse().expect("a size")))
        };
        // 已經壞到讀不出結構，不必再弄壞。
        let Ok((page, size)) = place() else { return };
        clear_all_pools();
        self.overwrite((page - 1) * size as u64, size);
    }

    fn overwrite(&self, position: u64, count: usize) {
        let mut file = OpenOptions::new().write(true).open(self.database_path()).expect("cache.db");
        file.seek(SeekFrom::Start(position)).expect("seek");
        file.write_all(&vec![0xFF; count]).expect("garbage");
    }
}

impl View {
    /// 時間和上一行不同時先寫一行現在是第幾秒。
    fn add(&self, line: String) {
        let now = self.clock.elapsed();
        let mut state = self.state.lock();
        if now != state.shown_at {
            state.shown_at = now;
            state.lines.push(format!("@ {}", canonical::seconds(now.ticks())));
        }
        state.lines.push(line);
    }

    fn push(&self, lines: Vec<String>) {
        self.state.lock().lines.extend(lines);
    }

    fn on_snapshot(&self, snapshot: &Arc<MonitorSnapshot>) {
        let now = self.clock.utc_now();
        let (changed, gone) = {
            let mut state = self.state.lock();
            state.last = Some(snapshot.clone());
            let items = state.canonical.snapshot(snapshot, now);
            let changed: Vec<String> = items
                .iter()
                .filter(|(key, value)| state.shown.get(key) != Some(value))
                .map(|(key, value)| format!("  {key}: {value}"))
                .collect();
            let current: HashMap<String, String> = items.into_iter().collect();
            let mut gone: Vec<String> =
                state.shown.keys().filter(|key| !current.contains_key(*key)).map(|key| format!("  - {key}")).collect();
            gone.sort();
            state.shown = current;
            (changed, gone)
        };
        if !changed.is_empty() || !gone.is_empty() {
            self.add(format!("snapshot {}", snapshot.sequence));
            self.push(changed);
            self.push(gone);
        }
        self.spin();
    }

    /// .NET 的 Task.Delay 捨去不到 1 毫秒的部分：真實的時鐘會空轉到那一刻，假的時鐘不動就停不下來。
    /// 同一刻一直做沒有送出請求的步驟時，讓時間前進 1 毫秒。
    fn spin(&self) {
        let server = self.server.get().and_then(Weak::upgrade).expect("the server is alive");
        let now = (server.requests(), self.clock.elapsed());
        let spinning = {
            let mut state = self.state.lock();
            if now == state.idle_since {
                state.idle_steps += 1;
            } else {
                state.idle_since = now;
                state.idle_steps = 0;
            }
            state.idle_steps >= IDLE_STEPS_BEFORE_SPIN
        };
        if spinning {
            self.add("spinning".to_owned());
            self.clock.advance(TimeSpan::from_millis(1));
        }
    }
}

// ── token ─────────────────────────────────────────────────────────

/// 依序給出情境排好的 token：`t` 是名稱，null 是 gh 沒有登入，`fail` 是取得時出錯，`delay` 是 gh 要跑多久。
/// 用到最後一個之後一直重複它。
struct TokenQueue {
    clock: Arc<ScenarioClock>,
    next: Mutex<VecDeque<Value>>,
    current: Mutex<Value>,
    calls: AtomicU32,
}

impl TokenQueue {
    fn new(clock: Arc<ScenarioClock>, first: &[Value]) -> Self {
        Self {
            clock,
            next: Mutex::new(first.iter().cloned().collect()),
            current: Mutex::default(),
            calls: AtomicU32::new(0),
        }
    }

    fn replace(&self, items: &[Value]) {
        *self.next.lock() = items.iter().cloned().collect();
    }

    async fn token(&self, cancel: &Cancel) -> Result<TokenResult> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        cancel.check()?;
        let next = self.next.lock().pop_front();
        if let Some(next) = next {
            *self.current.lock() = next;
        }

        let token = self.current.lock().clone();
        let delay = number(&token, "delay", 0);
        if delay > 0 {
            or_cancelled(self.clock.delay(TimeSpan::from_millis(delay)), cancel).await?;
        }
        if flag(&token, "fail") {
            return Err(CoreError::InvalidOperation("模擬取得 token 失敗".to_owned()));
        }

        Ok(match text(&token, "t") {
            Some(name) => TokenResult {
                token: Some(token_text(name)),
                source: match text(&token, "src") {
                    Some("GhEnvironment") => TokenSource::GhEnvironment,
                    _ => TokenSource::GhStored,
                },
                problem: None,
            },
            None => TokenResult { token: None, source: TokenSource::None, problem: Some("gh 沒有登入".to_owned()) },
        })
    }
}

impl TokenProvider for TokenQueue {
    fn get_token<'a>(&'a self, cancel: &'a Cancel) -> BoxFuture<'a, Result<TokenResult>> {
        Box::pin(self.token(cancel))
    }
}

// ── 小工具 ────────────────────────────────────────────────────────

fn command(op: &Value) -> EngineCommand {
    let on = |index: usize| op[index].as_bool().expect("a flag");
    match string(&op[1]) {
        "RefreshAll" => EngineCommand::RefreshAll,
        "SetLocked" => EngineCommand::SetLocked(on(2)),
        "Suspend" => EngineCommand::Suspend,
        "Resume" => EngineCommand::Resume,
        "NetworkAvailable" => EngineCommand::NetworkAvailable,
        "SetRefreshMode" => EngineCommand::SetRefreshMode(refresh_mode(string(&op[2]))),
        "SetOverride" => EngineCommand::SetOverride {
            repo_id: whole(&op[2]),
            value: RepoOverride { muted: on(3), force_included: on(4) },
        },
        "SetWatched" => EngineCommand::SetWatched { run_id: whole(&op[2]), watched: on(3) },
        "RecheckAuth" => EngineCommand::RecheckAuth,
        "TimeZoneChanged" => EngineCommand::TimeZoneChanged,
        "ToastDismissed" => EngineCommand::ToastDismissed,
        "RepoManagerOpened" => EngineCommand::RepoManagerOpened,
        "CliRefresh" => EngineCommand::CliRefresh,
        other => panic!("不認得的指令：{other}"),
    }
}

fn patch(settings: &mut AppSettings, patch: &Value) {
    let Some(patch) = patch.as_object() else { return };
    for (name, value) in patch {
        let on = || value.as_bool().expect("a flag");
        match name.as_str() {
            "lang" => {
                settings.language = match string(value) {
                    "English" => AppLanguage::English,
                    _ => AppLanguage::TraditionalChinese,
                }
            }
            "auth" => {
                settings.auth_mode = match string(value) {
                    "Pat" => AuthMode::Pat,
                    _ => AuthMode::GhCli,
                }
            }
            "ignoreEnv" => settings.ignore_gh_token_env = on(),
            "forks" => settings.include_forks = on(),
            "collab" => settings.include_collaborator_repos = on(),
            "mode" => settings.refresh_mode = refresh_mode(string(value)),
            "notifyFailure" => settings.notify_tracked_failure = on(),
            "notifyMine" => settings.notify_my_run_success = on(),
            "notifyWatched" => settings.notify_watched_run_done = on(),
            "failureSeconds" => settings.failure_toast_seconds = whole(value) as i32,
            "successSeconds" => settings.success_toast_seconds = whole(value) as i32,
            "tail" => settings.log_tail_lines = whole(value) as i32,
            "writes" => settings.allow_write_actions = on(),
            "updates" => settings.check_for_updates = on(),
            "lastCheck" => {
                settings.last_update_check_utc = value.as_i64().map(|at| start() + TimeSpan::from_secs(at));
            }
            "lastVersion" => settings.last_notified_version = value.as_str().map(str::to_owned),
            other => panic!("不認得的設定：{other}"),
        }
    }
}

fn refresh_mode(name: &str) -> RefreshMode {
    match name {
        "Auto" => RefreshMode::Auto,
        "Seconds30" => RefreshMode::Seconds30,
        "Minute1" => RefreshMode::Minute1,
        "Minutes5" => RefreshMode::Minutes5,
        "Paused" => RefreshMode::Paused,
        other => panic!("不認得的刷新模式：{other}"),
    }
}

fn write_action(name: &str) -> WriteAction {
    match name {
        "RerunFailedJobs" => WriteAction::RerunFailedJobs,
        "RerunAll" => WriteAction::RerunAll,
        "Cancel" => WriteAction::Cancel,
        "ForceCancel" => WriteAction::ForceCancel,
        other => panic!("不認得的寫入動作：{other}"),
    }
}

fn sqlite_code(error: rusqlite::Error) -> i32 {
    let error = CoreError::from(error);
    error.sqlite_code().unwrap_or_else(|| panic!("not an SQLite error: {error}"))
}

fn kind(error: &CoreError) -> &'static str {
    if error.is_cancelled() { "Cancelled" } else { error.type_name() }
}

fn milliseconds(value: &Value) -> TimeSpan {
    TimeSpan::from_millis(whole(value))
}

/// 啟動前記錄檔已經有這麼多位元組，快滿或已經超過上限；結果只看之後寫的。
fn fill_log(path: &Path, size: usize) {
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("log folder");
    std::fs::write(path, "x".repeat(size - NEW_LINE.len()) + NEW_LINE).expect("log");
}

fn read_from(path: &Path, position: u64) -> String {
    let mut file = File::open(path).expect("log");
    file.seek(SeekFrom::Start(position)).expect("seek");
    let mut text = String::new();
    file.read_to_string(&mut text).expect("UTF-8");
    text.trim_start_matches('\u{feff}').to_owned()
}

fn list_files(root: &Path, folder: &Path, files: &mut Vec<String>) {
    for entry in std::fs::read_dir(folder).expect("folder") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            list_files(root, &path, files);
        } else {
            files.push(path.strip_prefix(root).expect("inside").to_string_lossy().replace('\\', "/"));
        }
    }
}

/// 另一個程式開著檔案，不讓別人改名或刪除。
#[cfg(windows)]
fn open_without_delete_sharing(path: &Path) -> File {
    use std::os::windows::fs::OpenOptionsExt;

    /// `FILE_SHARE_READ | FILE_SHARE_WRITE`。
    const SHARE_READ_WRITE: u32 = 0x1 | 0x2;
    OpenOptions::new().read(true).share_mode(SHARE_READ_WRITE).open(path).expect("cache.db")
}

#[cfg(not(windows))]
fn open_without_delete_sharing(path: &Path) -> File {
    File::open(path).expect("cache.db")
}
