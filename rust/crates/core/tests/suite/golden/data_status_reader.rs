use iigy_core::data::clear_all_pools;
use iigy_core::data::status_snapshot_reader::{read, timeout_seconds};
use iigy_core::time::TimeSpan;
use iigy_test_support::TempWorkspace;

use super::data_odd_rows::empty_database;
use super::data_show::show_result;
use super::{assert_same, lines};
use crate::data::support::execute;

const NAME: &str = "data_status_reader";

#[test]
fn 各種狀態的資料庫讀起來和dotnet版相同() {
    let workspace = TempWorkspace::new();
    let template = empty_database(&workspace);

    let mut differences = Vec::new();
    for (number, line) in lines(NAME).iter().enumerate() {
        let Some(sql) = line["sql"].as_str() else {
            continue;
        };
        let database = workspace.file(&format!("{number}.db"));
        if line["empty"].as_bool().unwrap() {
            std::fs::write(&database, []).unwrap();
        } else {
            std::fs::copy(&template, &database).unwrap();
        }
        execute(&database, sql);

        let actual = show_result(&read(&database, TimeSpan::from_secs(1)));
        clear_all_pools();
        if actual != line["read"] {
            differences.push(format!("{sql}\n   C#   {}\n   Rust {actual}", line["read"]));
        }
    }
    assert_same(NAME, &differences);
}

#[test]
fn 逾時換成整數秒和dotnet版相同() {
    let differences: Vec<String> = lines(NAME)
        .iter()
        .filter_map(|line| Some((line["ticks"].as_i64()?, line["seconds"].as_i64()?)))
        .map(|(ticks, expected)| (ticks, expected, i64::from(timeout_seconds(TimeSpan::from_ticks(ticks)))))
        .filter(|(_, expected, actual)| expected != actual)
        .map(|(ticks, expected, actual)| format!("{ticks}: C# {expected}, Rust {actual}"))
        .collect();
    assert_same(NAME, &differences);
}
