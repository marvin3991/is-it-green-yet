//! 情境裡的 JSON 怎麼讀、伺服器的內容怎麼寫成文字。C# 版（rust/tools/engine-diff/ScenarioJson.cs）照同樣的寫法，
//! 兩邊送出的位元組才會相同；`serde_json` 的鍵本來就依序排好。

use serde_json::{Map, Value};

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

pub fn number(node: &Value, name: &str, fallback: i64) -> i64 {
    match &node[name] {
        Value::Null => fallback,
        value => whole(value),
    }
}

pub fn flag(node: &Value, name: &str) -> bool {
    match &node[name] {
        Value::Null => false,
        value => value.as_bool().expect(name),
    }
}

pub fn text<'a>(node: &'a Value, name: &str) -> Option<&'a str> {
    match &node[name] {
        Value::Null => None,
        value => Some(value.as_str().expect(name)),
    }
}

pub fn list<'a>(node: &'a Value, name: &str) -> &'a [Value] {
    node[name].as_array().map_or(&[], Vec::as_slice)
}

pub fn whole(node: &Value) -> i64 {
    node.as_i64().unwrap_or_else(|| panic!("not a whole number: {node}"))
}

pub fn string(node: &Value) -> &str {
    node.as_str().unwrap_or_else(|| panic!("not a string: {node}"))
}

/// 物件裡的物件；沒有時補一個空的。
pub fn child<'a>(node: &'a mut Value, name: &str) -> &'a mut Map<String, Value> {
    let child = &mut node[name];
    if !child.is_object() {
        *child = Value::Object(Map::new());
    }
    child.as_object_mut().expect("an object")
}

pub fn items<'a>(node: &'a mut Value, name: &str) -> &'a mut Vec<Value> {
    let items = &mut node[name];
    if !items.is_array() {
        *items = Value::Array(Vec::new());
    }
    items.as_array_mut().expect("an array")
}

pub fn etag(body: &str) -> String {
    let hash = body.bytes().fold(FNV_OFFSET, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME));
    format!("W/\"{hash:016x}\"")
}
