use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use iigy_core::data::{CacheRepository, clear_all_pools};
use iigy_core::notifications::NotificationKind;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::{CoreError, Result};
use iigy_test_support::{ManualClock, TempWorkspace};
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};

use super::data_odd_rows::empty_database;
use super::data_show::{Load, show_result};
use super::{assert_same, golden_directory, lines};
use crate::data::support::{at, connect};

const NAME: &str = "data_operations";

/// 測試分成幾個同時跑：每一次寫入都要等磁碟。
const PARTS: usize = 4;

const REPO_IDS: [i64; 3] = [1, 10, i64::MAX];
const WORKFLOW_ID: i64 = 7;

#[test]
fn 一連串操作的結果和dotnet版相同_1() {
    replay(0);
}

#[test]
fn 一連串操作的結果和dotnet版相同_2() {
    replay(1);
}

#[test]
fn 一連串操作的結果和dotnet版相同_3() {
    replay(2);
}

#[test]
fn 一連串操作的結果和dotnet版相同_4() {
    replay(3);
}

fn replay(part: usize) {
    let workspace = TempWorkspace::new();
    let template = empty_database(&workspace);
    let mut differences = Vec::new();
    for (number, line) in lines(NAME).iter().enumerate().filter(|(number, _)| number % PARTS == part) {
        let mut scenario = Scenario::new(number, line, workspace.file(&format!("{number}.db")));
        fs::copy(&template, &scenario.database).unwrap();
        scenario.run(0, scenario.operations().len());
        scenario.compare_end();
        differences.append(&mut scenario.differences);
    }
    assert_same(NAME, &differences);
}

/// 兩個版本能接著用對方的檔案，連同還沒寫回主檔的 WAL（等於對方突然結束）。要有 .NET SDK，平常不跑：
/// `cargo test -p iigy-core --test suite 兩個版本接著用對方的資料庫 -- --ignored`
#[test]
#[ignore = "要用 dotnet 執行 C# 版，約一分鐘"]
fn 兩個版本接著用對方的資料庫() {
    let workspace = TempWorkspace::new();
    let template = empty_database(&workspace);
    let expected = lines(NAME);
    let mut differences = Vec::new();

    // 前半段由這裡做，存下當時的檔案。
    for (number, line) in expected.iter().enumerate() {
        let mut scenario = Scenario::new(number, line, workspace.file("first-half.db"));
        copy_database(&template, &scenario.database);
        // 別的測試清空連線池時，這條連線讓 WAL 不會被寫回主檔。
        let keep_wal = connect(&scenario.database);
        keep_wal.query_row("SELECT version FROM schema_version;", [], |_| Ok(())).unwrap();
        scenario.run(0, scenario.half());
        copy_database(&scenario.database, &workspace.file(&format!("rust-{number}.db")));
        assert!(has_wal(&workspace.file(&format!("rust-{number}.db"))));
        drop(keep_wal);
        clear_all_pools();
        differences.append(&mut scenario.differences);
    }

    // C# 版做前半段、存下它的檔案，再用這裡存的檔案做後半段：輸出要和版本庫裡的一模一樣。
    let output = workspace.root().join("output");
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/golden");
    let status = Command::new("dotnet")
        .args(["run", "-c", "Release", "--project"])
        .arg(project)
        .arg("--")
        .args([output.as_os_str(), NAME.as_ref()])
        .env("IIGY_GOLDEN_DB_DIR", workspace.root())
        .status()
        .expect("dotnet");
    assert!(status.success());
    let read = |path: PathBuf| fs::read_to_string(path).unwrap();
    assert_eq!(read(output.join("data_operations.jsonl")), read(golden_directory().join("data_operations.jsonl")));
    assert!((0..expected.len()).all(|number| !workspace.file(&format!("rust-{number}.db")).exists()));

    // 反過來：這裡用 C# 版存的檔案做後半段。
    for (number, line) in expected.iter().enumerate() {
        let mut scenario = Scenario::new(number, line, workspace.file("second-half.db"));
        let csharp = workspace.file(&format!("csharp-{number}.db"));
        assert!(has_wal(&csharp));
        copy_database(&csharp, &scenario.database);
        // 前半段改過的時間要接著用。
        scenario.skip_to_half();
        scenario.run(scenario.half(), scenario.operations().len());
        scenario.compare_end();
        clear_all_pools();
        differences.append(&mut scenario.differences);
    }
    assert_same(NAME, &differences);
}

/// 有還沒寫回主檔的內容。
fn has_wal(database: &Path) -> bool {
    fs::metadata(database.with_extension("db-wal")).is_ok_and(|wal| wal.len() > 0)
}

/// 主檔與 WAL；目的地原本的附屬檔要先刪掉。-shm 不必複製，開啟時會重建。
fn copy_database(from: &Path, to: &Path) {
    let file = |path: &Path, suffix: &str| PathBuf::from(format!("{}{suffix}", path.display()));
    for suffix in ["", "-wal", "-shm"] {
        let _ = fs::remove_file(file(to, suffix));
    }
    fs::copy(from, to).unwrap();
    if file(from, "-wal").exists() {
        fs::copy(file(from, "-wal"), file(to, "-wal")).unwrap();
    }
}

struct Scenario<'a> {
    number: usize,
    line: &'a Value,
    database: PathBuf,
    clock: Arc<ManualClock>,
    repository: CacheRepository,
    differences: Vec<String>,
}

impl<'a> Scenario<'a> {
    fn new(number: usize, line: &'a Value, database: PathBuf) -> Self {
        let clock = ManualClock::new(at((2026, 10, 24), (2, 0, 0)));
        let repository = CacheRepository::new(&database, clock.clone());
        Self { number, line, database, clock, repository, differences: Vec::new() }
    }

    fn operations(&self) -> &'a [Value] {
        self.line["operations"].as_array().unwrap()
    }

    fn half(&self) -> usize {
        usize::load(&self.line["half"])
    }

    fn run(&mut self, from: usize, to: usize) {
        for (index, operation) in self.operations().iter().enumerate().take(to).skip(from) {
            let call = operation["do"].as_array().unwrap();
            let actual = self.apply(call[0].as_str().unwrap(), &call[1..]);
            self.compare(&format!("操作 {index} {}", operation["do"]), &operation["got"], &actual);
        }
    }

    fn skip_to_half(&mut self) {
        for operation in &self.operations()[..self.half()] {
            if operation["do"][0] == "time" {
                self.clock.set_utc_now(Load::load(&operation["do"][1]));
            }
        }
    }

    fn compare(&mut self, what: &str, expected: &Value, actual: &Value) {
        if expected != actual {
            self.differences.push(format!("第 {} 組，{what}\n   C#   {expected}\n   Rust {actual}", self.number));
        }
    }

    fn apply(&self, name: &str, arguments: &[Value]) -> Value {
        let repository = &self.repository;
        let done = |result: Result<()>| show_result(&result);
        match (name, arguments) {
            ("time", [now]) => {
                self.clock.set_utc_now(Load::load(now));
                Value::Null
            }
            ("save_account", [account]) => done(repository.save_account(&Load::load(account))),
            ("upsert_repos", [repos, entries, permissions]) => done(repository.upsert_repos(
                &Vec::load(repos),
                &Vec::load(entries),
                Option::load(permissions).as_ref(),
            )),
            ("delete_repo", [repo_id]) => done(repository.delete_repo(Load::load(repo_id))),
            ("save_repo_state", [state]) => done(repository.save_repo_state(&Load::load(state))),
            ("set_override", [repo_id, value]) => done(repository.set_override(Load::load(repo_id), Load::load(value))),
            ("replace_workflows", [repo_id, workflows, cache]) => done(repository.replace_workflows(
                Load::load(repo_id),
                &Vec::load(workflows),
                Option::load(cache).as_ref(),
            )),
            ("save_runs_page", [repo_id, runs, is_latest_page, cache]) => done(repository.save_runs_page(
                Load::load(repo_id),
                &Vec::load(runs),
                Load::load(is_latest_page),
                Option::load(cache).as_ref(),
            )),
            ("mark_run_gone", [run_id]) => done(repository.mark_run_gone(Load::load(run_id))),
            ("add_duration_samples", [repo_id, first, count, duration, completed_at]) => {
                let (first, completed_at) = (i64::load(first), DateTimeOffset::load(completed_at));
                done((0..i64::load(count)).try_for_each(|index| {
                    let completed_at = completed_at
                        .checked_add(TimeSpan::from_ticks(index / 3))
                        .ok_or_else(|| CoreError::Argument("out of range".to_owned()))?;
                    repository.add_duration_sample(
                        first + index / 2,
                        (1 - index % 2) as i32,
                        Load::load(repo_id),
                        WORKFLOW_ID,
                        Load::load(duration),
                        completed_at,
                    )
                }))
            }
            ("replace_pull_requests", [repo_id, pull_requests, cache]) => done(repository.replace_pull_requests(
                Load::load(repo_id),
                &Vec::load(pull_requests),
                Option::load(cache).as_ref(),
            )),
            ("mark_pr_seed_checked", [repo_id, sha, checked_at]) => {
                let (repo_id, sha) = (i64::load(repo_id), String::load(sha));
                show_result(&repository.mark_pr_seed_checked(repo_id, &sha, Load::load(checked_at)).and_then(|()| {
                    Ok(vec![
                        repository.pr_seed_checked(repo_id, &sha)?,
                        repository.pr_seed_checked(repo_id, &format!("{sha}x"))?,
                    ])
                }))
            }
            ("set_watched", [run_id, watched]) => done(repository.set_watched(Load::load(run_id), Load::load(watched))),
            ("put_cache", [entry]) => {
                let entry = Load::load(entry);
                show_result(&repository.put_cache(&entry).and_then(|()| repository.get(&entry.url)))
            }
            ("delete_cache_for_prefix", [prefix]) => done(repository.delete_cache_for_prefix(&String::load(prefix))),
            ("add_notified", [run_id, attempt, conclusion, kind, suppressed, notified_at]) => {
                let (run_id, attempt, conclusion) = (i64::load(run_id), i32::load(attempt), String::load(conclusion));
                let kind: Option<NotificationKind> = Load::load(kind);
                let added =
                    repository.add(run_id, attempt, &conclusion, kind, Load::load(suppressed), Load::load(notified_at));
                show_result(&added.and_then(|()| {
                    Ok(vec![
                        repository.contains(run_id, attempt, &conclusion)?,
                        repository.contains(run_id, attempt, &format!("{conclusion} "))?,
                    ])
                }))
            }
            ("upsert_pending_rerun", [rerun]) => done(repository.upsert_pending_rerun(&Load::load(rerun))),
            ("save_status_snapshot", [row]) => done(repository.save_status_snapshot(&Load::load(row))),
            ("cleanup", [now, protected]) => {
                done(repository.cleanup(Load::load(now), &HashSet::<i64>::load(protected)))
            }
            other => panic!("{other:?}"),
        }
    }

    /// 每一種查詢各做一次，再比對每張表的每一列。
    fn compare_end(&mut self) {
        let reads = self.reads();
        for (name, expected) in self.line["reads"].as_object().unwrap() {
            self.compare(name, expected, &reads[name]);
        }
        let tables = dump(&self.database);
        let expected = self.line["tables"].as_object().unwrap();
        let names: HashSet<&String> = expected.keys().chain(tables.keys()).collect();
        for name in names {
            let missing = Value::Null;
            self.compare(name, expected.get(name).unwrap_or(&missing), tables.get(name).unwrap_or(&missing));
        }
    }

    fn reads(&self) -> Value {
        let repository = &self.repository;
        let ids = |repos: Vec<iigy_core::models::RepoInfo>| repos.iter().map(|repo| repo.id).collect::<Vec<_>>();
        let mut reads = json!({
            "account": show_result(&repository.get_account()),
            "repos": show_result(&repository.get_repos().map(ids)),
            "states": show_result(&repository.get_repo_states()),
            "overrides": show_result(&repository.get_overrides()),
            "watched": show_result(&repository.get_watched()),
            "reruns": show_result(&repository.get_pending_reruns(|_, _| ())),
            "snapshot": show_result(&repository.get_status_snapshot()),
        });
        for repo_id in REPO_IDS {
            let runs = repository.get_runs(repo_id).map(|runs| runs.iter().map(|run| run.id).collect::<Vec<_>>());
            let attempts = repository.get_attempts(repo_id).map(|attempts| {
                let numbers = |attempts: &[iigy_core::models::RunAttemptRecord]| {
                    attempts.iter().map(|attempt| attempt.attempt).collect::<Vec<_>>()
                };
                attempts
                    .iter()
                    .map(|(run_id, list)| (*run_id, numbers(list)))
                    .collect::<std::collections::HashMap<_, _>>()
            });
            let workflows =
                repository.get_workflows(repo_id).map(|list| list.iter().map(|it| it.id).collect::<Vec<_>>());
            let pulls =
                repository.get_pull_requests(repo_id).map(|list| list.iter().map(|it| it.number).collect::<Vec<_>>());
            reads[format!("repo {repo_id}")] = json!([
                show_result(&runs),
                show_result(&attempts),
                show_result(&workflows),
                show_result(&pulls),
                show_result(&repository.get_duration_samples(repo_id, WORKFLOW_ID)),
            ]);
        }
        reads
    }
}

/// 每張有資料的表的每一列，連同儲存的型別，寫法同 C# 那一邊的 `DataJson.Dump`。
fn dump(database: &Path) -> Map<String, Value> {
    let connection = connect(database);
    let mut names = connection.prepare("SELECT name FROM sqlite_master WHERE type = 'table';").unwrap();
    let names: Vec<String> = names.query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    let mut tables = Map::new();
    for name in names {
        let columns = connection.prepare(&format!("SELECT * FROM {name};")).unwrap().column_count();
        let order: Vec<String> = (1..=columns.min(3)).map(|column| column.to_string()).collect();
        let sql = format!("SELECT * FROM {name} ORDER BY {};", order.join(", "));
        let mut statement = connection.prepare(&sql).unwrap();
        let rows: Vec<Value> = statement
            .query_map([], |row| {
                (0..columns).map(|column| row.get(column).map(stored)).collect::<rusqlite::Result<_>>()
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        if !rows.is_empty() {
            tables.insert(name, Value::Array(rows));
        }
    }
    tables
}

fn stored(value: Sql) -> Value {
    match value {
        Sql::Null => Value::Null,
        Sql::Integer(number) => json!(number),
        Sql::Real(number) => json!({ "real": format!("{:016X}", number.to_bits()) }),
        Sql::Text(text) => json!(text),
        Sql::Blob(bytes) => json!({ "blob": bytes.iter().map(|byte| format!("{byte:02X}")).collect::<String>() }),
    }
}
