//! settings.json 與狀態 JSON 共用的讀寫，規則照 System.Text.Json。
//!
//! 不用 serde_json：設定檔要接受註解、結尾逗號、任何大小寫的鍵與重複的鍵；寫出的內容要和 C# 版逐位元組相同
//! （跳脫的字元、小數與時間的寫法都不一樣）。GitHub 的回應沒有這些要求，那裡用 serde_json。

mod escaped;
mod reader;
mod time;
mod writer;

pub use reader::JsonReader;
pub use time::parse_iso_8601;
pub use writer::{JsonWriter, WriteJson};
