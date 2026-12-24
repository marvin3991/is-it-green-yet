use std::path::PathBuf;

use iigy_core::data::{CacheRepository, clear_all_pools};
use iigy_core::time::DateTimeOffset;
use iigy_test_support::{ManualClock, TempWorkspace};
use serde_json::{Value, json};

use super::data_show::{Show, show_result};
use super::{assert_same, lines};
use crate::data::support::{connect, ensure};

const NAME: &str = "data_odd_rows";

/// 兩個版本不同、但是兩邊都不會寫出來的內容；檔案被外部改過才會遇到。
/// - JSON 的 `-0`：.NET 讀成 0，serde_json 當成浮點數而拒絕。
/// - category：`Enum.TryParse` 還認得數字、前後的空白與逗號分隔的清單，這裡只認寫出去的三個名稱。
const DIFFERENT: &[(&str, &str)] = &[
    ("pr_numbers", "'[-0]'"),
    ("item_ids", "'[-0]'"),
    ("category", "0"),
    ("category", "1"),
    ("category", "'2'"),
    ("category", "' Own'"),
    ("category", "'Own, Organization'"),
];

#[test]
fn 不是這個程式寫的內容讀起來和dotnet版相同() {
    let workspace = TempWorkspace::new();
    let template = empty_database(&workspace);
    let clock = ManualClock::new(DateTimeOffset::MIN);

    let mut differences = Vec::new();
    for table in ["runs", "repos", "duration_samples", "http_cache", "pending_reruns", "status_snapshot"] {
        let database = workspace.file(&format!("{table}.db"));
        std::fs::copy(&template, &database).unwrap();
        let connection = connect(&database);
        // 把表換成沒有 NOT NULL 的同一張，才放得進 NULL。不等磁碟：每個案例都要寫入一次。
        connection
            .execute_batch(&format!(
                "PRAGMA synchronous = OFF;
                 PRAGMA writable_schema = ON;
                 UPDATE sqlite_master SET sql = replace(sql, ' NOT NULL', '') WHERE type = 'table' AND name = '{table}';
                 PRAGMA writable_schema = RESET;"
            ))
            .unwrap();
        let repository = CacheRepository::new(&database, clock.clone());

        for line in lines(NAME).iter().filter(|line| line["table"] == table) {
            let [column, value] = ["column", "value"].map(|name| line[name].as_str().unwrap());
            // 放一列正常的資料，再把一個欄位改掉。
            connection
                .execute_batch(&format!(
                    "BEGIN; DELETE FROM {table}; {} UPDATE {table} SET {column} = {value}; COMMIT;",
                    normal_row(table)
                ))
                .unwrap();

            let actual = read(&repository, table, column);

            let same = actual == line["read"];
            if same == DIFFERENT.contains(&(column, value)) {
                differences.push(format!("{table}.{column} = {value}\n   C#   {}\n   Rust {actual}", line["read"]));
            }
        }
    }
    assert_same(NAME, &differences);
}

/// 建好表的空白資料庫；每個案例複製一份，比每次重新建快很多。
pub(super) fn empty_database(workspace: &TempWorkspace) -> PathBuf {
    ensure(workspace);
    clear_all_pools();
    workspace.paths().cache_db_path()
}

fn normal_row(table: &str) -> &'static str {
    match table {
        "runs" => {
            "INSERT INTO runs (run_id, repo_id, workflow_id, path, run_number, run_attempt, display_title, event, head_sha, head_repo_id, pr_numbers, created_at, updated_at, html_url, fetched_at)
             VALUES (5, 1, 2, 'p', 3, 4, 't', 'push', 's', 1, '[]', '2026-10-24T02:00:00.0000000+00:00', '2026-10-24T02:00:00.0000000+00:00', 'u', 'f');"
        }
        "repos" => {
            "INSERT INTO repos (repo_id, full_name, name, owner_id, owner_login, owner_type, category, is_fork, is_archived, is_disabled, is_private, default_branch, html_url)
             VALUES (1, 'o/r', 'r', 9, 'o', 'User', 'Own', 0, 0, 0, 0, 'main', 'u');"
        }
        "duration_samples" => "INSERT INTO duration_samples VALUES (5, 1, 1, 2, 10, 'c');",
        "http_cache" => "INSERT INTO http_cache VALUES ('/user', 'e', 'n', '[1]', 'u');",
        "pending_reruns" => {
            "INSERT INTO pending_reruns VALUES (5, 1, 2, '2026-10-24T02:00:00.0000000+00:00', 1), (6, 1, 2, '2026-10-24T02:00:00.0000000+00:00', 1);"
        }
        "status_snapshot" => {
            "INSERT INTO status_snapshot VALUES (1, '2026-10-24T02:00:00.0000000+00:00', '2026-10-24T02:00:00.0000000+00:00', NULL, 'v', 'j', 1, 2, 0);"
        }
        other => panic!("{other}"),
    }
}

fn read(repository: &CacheRepository, table: &str, column: &str) -> Value {
    match table {
        "runs" => show_result(&repository.get_runs(1)),
        "repos" if ["workflows_total", "missing_rounds"].contains(&column) => {
            show_result(&repository.get_repo_states())
        }
        "repos" => show_result(&repository.get_repos()),
        "duration_samples" => show_result(&repository.get_duration_samples(1, 2)),
        "http_cache" => show_result(&repository.get("/user")),
        "status_snapshot" => show_result(&repository.get_status_snapshot()),
        "pending_reruns" => {
            let mut skipped: Vec<i64> = Vec::new();
            let reruns = repository.get_pending_reruns(|run_id, _| skipped.push(run_id));
            json!([show_result(&reruns), skipped.show()])
        }
        other => panic!("{other}"),
    }
}
