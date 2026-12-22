//! 會切換介面語言的測試：語言是整個行程共用的，所以和 `suite` 分開，也不同時執行。
#![allow(non_snake_case)]

mod golden_repos_screen;
mod golden_settings_screen;
mod language;
#[path = "../suite/settings_world.rs"]
#[allow(dead_code)]
mod settings_world;

use std::collections::BTreeMap;
use std::path::Path;

use iigy_core::localization::{self, AppLanguage};
use parking_lot::{Mutex, MutexGuard};
use serde_json::Value;

type Properties = BTreeMap<String, Value>;

/// 一次只有一個測試，結束時換回預設的語言。
struct Language(#[allow(dead_code)] MutexGuard<'static, ()>);

impl Language {
    fn exclusive() -> Self {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        Self(ONE_AT_A_TIME.lock())
    }

    fn switch(&self, name: &Value) {
        localization::set_current(match text(name) {
            "English" => AppLanguage::English,
            "TraditionalChinese" => AppLanguage::TraditionalChinese,
            other => panic!("{other}"),
        });
    }
}

impl Drop for Language {
    fn drop(&mut self) {
        localization::set_current(AppLanguage::default());
    }
}

/// 一個比對檔的每一行。資料由 `rust/tools/golden` 產生（`rust/ARCHITECTURE.md`「和 C# 版比對」）。
fn lines(name: &str) -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let lines: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).expect(line)).collect();
    assert!(!lines.is_empty(), "{name} is empty");
    lines
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}"))
}

fn flag(value: &Value) -> bool {
    value.as_bool().unwrap_or_else(|| panic!("not a boolean: {value}"))
}

fn list(value: &Value) -> &[Value] {
    value.as_array().unwrap_or_else(|| panic!("not a list: {value}"))
}

/// 比對檔的每一步只寫有變的屬性，加進目前為止的樣子。
fn merge(properties: &mut Properties, changes: &Value) {
    let changes = changes.as_object().expect("properties");
    properties.extend(changes.iter().map(|(name, value)| (name.clone(), value.clone())));
}

/// 兩邊不同的屬性，寫成「名稱：C# 的值 → Rust 的值」。
fn differences(expected: &Properties, actual: &Properties) -> Vec<String> {
    let names: std::collections::BTreeSet<&String> = expected.keys().chain(actual.keys()).collect();
    names
        .into_iter()
        .filter(|name| expected.get(*name) != actual.get(*name))
        .map(|name| format!("{name}：{:?} → {:?}", expected.get(name), actual.get(name)))
        .collect()
}
