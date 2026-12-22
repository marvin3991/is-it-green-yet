use iigy_core::data::database_initializer;
use iigy_core::time::DateTimeOffset;
use iigy_test_support::{ManualClock, TempWorkspace};
use rusqlite::types::Value as Sql;
use serde_json::{Value, json};

use super::{assert_same, lines};
use crate::data::support::connect;

const NAME: &str = "data_schema";

#[test]
fn 建出來的資料庫和dotnet版相同() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    database_initializer::ensure(&database, &*ManualClock::new(DateTimeOffset::MIN)).unwrap();
    let connection = connect(&database);

    let expected = lines(NAME);
    let mut actual: Vec<Value> = expected
        .iter()
        .filter_map(|line| line["pragma"].as_str())
        .map(|pragma| {
            let value: Sql = connection.query_row(&format!("PRAGMA {pragma};"), [], |row| row.get(0)).unwrap();
            let value = match value {
                Sql::Text(text) => text,
                Sql::Integer(number) => number.to_string(),
                other => panic!("{pragma}: {other:?}"),
            };
            json!({ "pragma": pragma, "value": value })
        })
        .collect();
    let mut objects =
        connection.prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY rowid;").unwrap();
    let rows = objects.query_map([], |row| {
        let text = |index| row.get::<_, Option<String>>(index);
        Ok(json!({ "type": text(0)?, "name": text(1)?, "table": text(2)?, "sql": text(3)? }))
    });
    actual.extend(rows.unwrap().map(Result::unwrap));

    let differences: Vec<String> = expected
        .iter()
        .zip(&actual)
        .filter(|(expected, actual)| expected != actual)
        .map(|(expected, actual)| format!("C#   {expected}\nRust {actual}"))
        .collect();
    assert_same(NAME, &differences);
    assert_eq!(expected.len(), actual.len());
}
