//! 和 C# 版的 `CliApp.RunAsync` 比對整次執行：退出碼、stdout、stderr 與動作的順序。
//! 資料由 `rust/tools/golden` 的 `cli_run` 產生（`rust/ARCHITECTURE.md`「和 C# 版比對」）。

use std::cell::{Cell, RefCell};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use iigy_cli::cli_app;
use iigy_cli::cli_environment::{CliEnvironment, RefreshSignal, SignalOpen};
use iigy_core::Result;
use iigy_core::data::{CacheRepository, StatusSnapshotRow, database_initializer};
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_test_support::{ManualClock, TempWorkspace};
use iigy_win::AppProbe;
use serde_json::{Value, json};

#[test]
fn 整次執行的結果和csharp版相同() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/tests/golden/cli_run.jsonl");
    let text = std::fs::read_to_string(&path).expect("golden file");
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    database_initializer::ensure(&database, now().as_ref()).expect("cache.db");

    let mut differences = Vec::new();
    for line in text.lines() {
        let expected: Value = serde_json::from_str(line).expect(line);
        let actual = Execution::new(&expected, &database).run();
        let same = actual.as_object().expect("object").iter().all(|(key, value)| *value == expected[key]);
        if !same {
            differences.push(format!("{actual}\n!=\n{line}"));
        }
    }

    assert!(!text.is_empty());
    assert!(differences.is_empty(), "{} 筆不同\n{}", differences.len(), differences.join("\n"));
}

/// 命令列開始執行的時間，同產生比對資料時的 `Now`。
fn now() -> Arc<ManualClock> {
    let now = DateTimeOffset::new((2026, 10, 29), (2, 0, 5), TimeSpan::ZERO) + TimeSpan::from_millis(250);
    ManualClock::new(now)
}

struct Execution<'a> {
    line: &'a Value,
    database: &'a Path,
    cache: CacheRepository,
    time: Arc<ManualClock>,
    events: Rc<RefCell<Vec<&'static str>>>,
    delays: Cell<usize>,
    raw: Shared,
}

impl<'a> Execution<'a> {
    fn new(line: &'a Value, database: &'a Path) -> Self {
        let time = now();
        let cache = CacheRepository::new(database, time.clone());
        rusqlite::Connection::open(database)
            .and_then(|connection| connection.execute("DELETE FROM status_snapshot;", []))
            .expect("empty table");
        if let Some(row) = row(&line["row"]) {
            cache.save_status_snapshot(&row).expect("row");
        }
        Self { line, database, cache, time, events: Rc::default(), delays: Cell::new(0), raw: Shared::default() }
    }

    fn run(&self) -> Value {
        let args = self.line["args"].as_array().expect("args");
        let args: Vec<String> = args.iter().map(|arg| arg.as_str().expect("arg").to_owned()).collect();
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let exit_code = cli_app::run(&args, &mut stdout, &mut stderr, self);
        json!({
            "exitCode": exit_code,
            "stdout": String::from_utf8(stdout).expect("UTF-8"),
            "stderr": String::from_utf8(stderr).expect("UTF-8"),
            "raw": String::from_utf8(self.raw.0.borrow().clone()).expect("UTF-8"),
            "events": *self.events.borrow(),
            "delays": self.delays.get(),
        })
    }
}

fn row(value: &Value) -> Option<StatusSnapshotRow> {
    let at = |ticks: &Value| DateTimeOffset::from_utc_ticks(ticks.as_i64().expect("ticks"));
    let text = |key: &str| value[key].as_str().expect(key).to_owned();
    let seq = |index: usize| value["seq"][index].as_i64().expect("seq");
    value.is_object().then(|| StatusSnapshotRow {
        written_at: at(&value["times"][0]),
        heartbeat_at: at(&value["times"][1]),
        stopped_at: value["stopped"].is_i64().then(|| at(&value["stopped"])),
        app_version: text("version"),
        status_json: text("json"),
        refresh_started_seq: seq(0),
        refresh_done_seq: seq(1),
        refresh_partial: value["partial"].as_bool().expect("partial"),
    })
}

impl CliEnvironment for Execution<'_> {
    fn time(&self) -> &dyn TimeProvider {
        self.time.as_ref()
    }

    fn database_path(&self) -> Result<PathBuf> {
        Ok(self.database.to_owned())
    }

    fn cli_version(&self) -> &str {
        "0.4.1+abc"
    }

    fn probe_app(&self) -> Result<AppProbe> {
        self.events.borrow_mut().push("probe");
        Ok(match self.line["probe"].as_str() {
            Some("Running") => AppProbe::Running,
            Some("NotRunning") => AppProbe::NotRunning,
            Some("AccessDenied") => AppProbe::AccessDenied,
            other => panic!("{other:?}"),
        })
    }

    fn open_refresh_signal(&self) -> Result<SignalOpen> {
        self.events.borrow_mut().push("open");
        Ok(match self.line["signal"].as_str() {
            Some("Opened") => SignalOpen::Opened(Box::new(Signal(self.events.clone()))),
            Some("Missing") => SignalOpen::Missing,
            Some("AccessDenied") => SignalOpen::AccessDenied,
            other => panic!("{other:?}"),
        })
    }

    fn delay(&self, delay: TimeSpan) -> Result<()> {
        self.time.advance(delay);
        if let Some(row) = row(&self.line["polls"][self.delays.get()]) {
            self.cache.save_status_snapshot(&row)?;
        }
        self.delays.set(self.delays.get() + 1);
        Ok(())
    }

    fn read_notices(&self) -> Result<String> {
        Ok("聲明\r\n".to_owned())
    }

    fn open_raw_stdout(&self) -> Result<Box<dyn Write>> {
        Ok(Box::new(self.raw.clone()))
    }
}

struct Signal(Rc<RefCell<Vec<&'static str>>>);

impl RefreshSignal for Signal {
    fn set(&self) -> Result<()> {
        self.0.borrow_mut().push("set");
        Ok(())
    }
}

impl Drop for Signal {
    fn drop(&mut self) {
        self.0.borrow_mut().push("dispose");
    }
}

#[derive(Clone, Default)]
struct Shared(Rc<RefCell<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
