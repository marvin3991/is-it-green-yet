use iigy_core::data::CacheRepository;
use iigy_core::time::DateTimeOffset;
use iigy_test_support::{ManualClock, TempWorkspace};
use rusqlite::params;

use super::{assert_same, lines};
use crate::data::support::{connect, ensure};

const NAME: &str = "data_times";

/// 兩個版本都只寫 "O" 這一種格式，下面這些只會是檔案被外部改過。
///
/// .NET 的 `DateTimeOffset.Parse` 認得很多種寫法，這裡只認 ISO 8601：C# 版讀得到，這裡當成格式錯誤。
const ONLY_DOTNET_READS: &[&str] = &[
    "2026-10-24T02:00:00.0000000+00:00 ",
    " 2026-10-24T02:00:00.0000000+00:00",
    "2026-10-24T02:00:00.0000000+00:00\n",
    "2026-10-24T02:00:00",
    "2026-10-24T02:00",
    "2026-10-24",
    "2026-10-24T02:00:00.0000000+00",
    "2026-10-24T02:00:00.0000000+0000",
    "2026-10-24 02:00:00",
    "2026/10/24 02:00:00",
    "10/24/2026 02:00",
    "Sat, 24 Oct 2026 02:00:00 GMT",
    "2026-10-24T02:00:00.0000000 +00:00",
    "2026-10-24T02:00:00,0000000+00:00",
    "2026-1-2T03:04:05.0000000+00:00",
    "2026-10-24T02:00:00.0000000+08:60",
    "2026-10-24T02:00:00.0000000+8:00",
];

/// 第八位以後的小數 .NET 會進位，這裡捨去；U+2212 的負號 chrono 認得，.NET 不認得。
const DIFFERENT: &[&str] = &["2026-10-24T02:00:00.99999995+00:00", "2026-10-24T02:00:00.0000000−08:00"];

#[test]
fn 時間的寫法和dotnet版相同() {
    let differences: Vec<String> = lines(NAME)
        .iter()
        .filter_map(|line| Some((line["ticks"].as_i64()?, line["written"].as_str()?.to_owned())))
        .map(|(ticks, expected)| (DateTimeOffset::from_utc_ticks(ticks).to_utc_round_trip(), expected))
        .filter(|(actual, expected)| actual != expected)
        .map(|(actual, expected)| format!("C#   {expected}\nRust {actual}"))
        .collect();
    assert_same(NAME, &differences);
}

#[test]
fn 時間的讀法和dotnet版相同() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&workspace);
    let cases: Vec<(String, Option<String>)> = lines(NAME)
        .iter()
        .filter_map(|line| Some((line["text"].as_str()?.to_owned(), line["read"].as_str().map(str::to_owned))))
        .collect();
    {
        let mut connection = connect(&database);
        let transaction = connection.transaction().unwrap();
        for (number, (text, _)) in cases.iter().enumerate() {
            transaction
                .execute("INSERT INTO pending_reruns VALUES (?1, 1, 1, ?2, 0);", params![number as i64, text])
                .unwrap();
        }
        transaction.commit().unwrap();
    }

    let mut skipped = Vec::new();
    let reruns = CacheRepository::new(&database, ManualClock::new(DateTimeOffset::MIN))
        .get_pending_reruns(|run_id, _| skipped.push(run_id))
        .unwrap();
    assert_eq!(reruns.len() + skipped.len(), cases.len());

    let differences: Vec<String> = cases
        .iter()
        .enumerate()
        .filter_map(|(number, (text, expected))| {
            let actual = reruns
                .iter()
                .find(|rerun| rerun.run_id == number as i64)
                .map(|rerun| rerun.requested_at.to_utc_round_trip());
            let different = ONLY_DOTNET_READS.contains(&text.as_str()) || DIFFERENT.contains(&text.as_str());
            ((actual == *expected) == different).then(|| format!("{text:?}\n   C#   {expected:?}\n   Rust {actual:?}"))
        })
        .collect();
    assert_same(NAME, &differences);
}
