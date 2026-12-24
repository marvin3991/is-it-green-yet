//! 主畫面的 ViewModel 和 C# 版逐步比對。資料由 `rust/tools/golden/MainWindowGolden.cs` 產生（開頭有指令）。
//!
//! 腳本會換介面語言，那是整個行程共用的值，所以自己一個測試執行檔，而且一次只跑一個測試。
#![allow(non_snake_case)]

mod collection_sync;
mod filter;
mod language_switch;
mod run_row;
mod samples;
mod view_model;

use std::path::Path;

use iigy_core::localization::{self, AppLanguage};
use serde_json::{Map, Value};
use std::sync::{Mutex, MutexGuard, PoisonError};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// 一個比對檔的每一行。
fn lines(name: &str) -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let lines: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).expect(line)).collect();
    assert!(!lines.is_empty(), "{name} is empty");
    lines
}

/// 握著的期間目前語言歸這個測試管。
fn language_guard() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 每個腳本從繁體中文開始。
fn start_in_chinese() {
    localization::set_current(AppLanguage::TraditionalChinese);
}

/// C# 每一步只寫改變的屬性：疊回完整的內容，再和 Rust 這一步的全部屬性比。
#[derive(Default)]
struct Expected(Map<String, Value>);

impl Expected {
    /// 比較 `actual` 的每一個屬性；不同的寫進 `differences`。
    fn compare(&mut self, changed: &Value, actual: &Value, place: &str, differences: &mut Vec<String>) {
        let changed = changed.as_object().expect("changed");
        let actual = actual.as_object().expect("actual");
        // 這一步沒有的屬性（不在畫面上的列）忘掉；再出現時 C# 會整筆重寫。
        self.0.retain(|key, _| actual.contains_key(key));
        self.0.extend(changed.clone());
        for (key, value) in actual {
            let expected = self.0.get(key).unwrap_or(&Value::Null);
            if expected != value {
                differences.push(format!("{place} {key}\n  C#   {expected}\n  Rust {value}"));
            }
        }
        for key in self.0.keys().filter(|key| !actual.contains_key(*key)) {
            differences.push(format!("{place} {key}: Rust 沒有"));
        }
    }
}

/// 所有不同的地方一次列出來，方便看出是哪一類的差異。
fn assert_same(name: &str, differences: &[String]) {
    const SHOWN: usize = 12;
    let shown = &differences[..differences.len().min(SHOWN)];
    assert!(differences.is_empty(), "{name}: {} 處不同\n{}", differences.len(), shown.join("\n"));
}
