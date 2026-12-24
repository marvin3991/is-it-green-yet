//! 拿同一份情境跑 C# 版與 Rust 版的監看引擎，逐行比對看得到的每一件事。
//!
//! C# 版的結果由 `rust/tools/engine-diff` 產生，情境的寫法、怎麼跑幾千個種子見 rust/ARCHITECTURE.md「引擎的情境比對」。

mod canonical;
mod clock;
mod json;
mod runner;
mod server;

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use parking_lot::Mutex;
use serde_json::Value;

/// 指定另外要比對的檔案（分號隔開）；沒有設定時只跑 repo 裡的那一份。
const FILES_VARIABLE: &str = "IIGY_ENGINE_DIFF";

/// repo 裡的情境：`tests/golden/engine_scenarios*.jsonl`。
const GOLDEN_PREFIX: &str = "engine_scenarios";

/// 同時跑幾個情境；每一個都有自己的執行緒、資料庫與時鐘。
const THREADS: usize = 8;

/// 第一個不同的地方前後各印幾行。
const LINES_BEFORE: usize = 25;
const LINES_AFTER: usize = 12;

/// 最多印幾個情境的差異。
const MAX_REPORTS: usize = 12;

#[test]
fn 同一份情境兩個版本做的事完全相同() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let mut files: Vec<PathBuf> =
        std::fs::read_dir(folder).expect("golden folder").map(|entry| entry.expect("entry").path()).collect();
    files.retain(|file| file.file_name().is_some_and(|name| name.to_string_lossy().starts_with(GOLDEN_PREFIX)));
    files.sort();
    assert!(!files.is_empty());
    compare(&files);
}

/// 開發時用：大量的種子另外產生，不放進 repo。
#[test]
fn 指定的情境檔兩個版本做的事完全相同() {
    let files = std::env::var(FILES_VARIABLE).unwrap_or_default();
    let files: Vec<PathBuf> = files.split(';').filter(|file| !file.is_empty()).map(PathBuf::from).collect();
    compare(&files);
}

fn compare(files: &[PathBuf]) {
    let count = AtomicUsize::new(0);
    let reports = Mutex::new(Vec::new());
    for file in files {
        let lines = Mutex::new(BufReader::new(File::open(file).expect("scenario file")).lines());
        thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| {
                    loop {
                        let Some(line) = lines.lock().next() else { break };
                        let line: Value = serde_json::from_str(&line.expect("line")).expect("a scenario per line");
                        count.fetch_add(1, Ordering::Relaxed);
                        if let Some(report) = difference(&line) {
                            println!("differs: {}", line["scenario"]["name"].as_str().expect("name"));
                            reports.lock().push(report);
                        }
                    }
                });
            }
        });
    }

    let reports = reports.into_inner();
    println!("{} scenarios, {} differ", count.into_inner(), reports.len());
    assert!(
        reports.is_empty(),
        "{} scenarios differ\n\n{}",
        reports.len(),
        reports[..reports.len().min(MAX_REPORTS)].join("\n\n")
    );
}

/// 第一個不同的地方與它的前後文；完全相同時是 `None`。
fn difference(line: &Value) -> Option<String> {
    let name = line["scenario"]["name"].as_str().expect("name");
    let expected: Vec<&str> = json::list(line, "trace").iter().map(json::string).collect();
    let actual = std::panic::catch_unwind(|| runner::run(&line["scenario"]))
        .unwrap_or_else(|_| vec!["the runner panicked, see the output above".to_owned()]);
    let at = (0..expected.len().max(actual.len()))
        .find(|at| expected.get(*at).copied() != actual.get(*at).map(String::as_str))?;
    let mut report = vec![format!("═══ {name}: line {at}")];
    report.extend(expected[at.saturating_sub(LINES_BEFORE)..at].iter().map(|line| format!("  {line}")));
    report.extend(expected.iter().skip(at).take(LINES_AFTER).map(|line| format!("C {line}")));
    report.extend(actual.iter().skip(at).take(LINES_AFTER).map(|line| format!("R {line}")));
    Some(report.join("\n"))
}
