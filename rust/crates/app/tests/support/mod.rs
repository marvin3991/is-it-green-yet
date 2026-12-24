//! 測試與 `examples/shots.rs`、`examples/demo.rs` 共用的：沒有視窗的 Slint、存成圖、參考圖用的固定資料、
//! 一個接上真的畫面邏輯的主視窗。
//!
//! 每個測試執行檔只用到一部分。
#![allow(dead_code, reason = "每個使用的地方只用一部分")]

pub mod app_stage;
pub mod data;
pub mod dialogs;
pub mod driver;
pub mod gallery;
pub mod headless;
pub mod list_shots;
pub mod picture;
pub mod real;
pub mod script;
pub mod settings;
pub mod settings_app;
pub mod settings_scenes;
pub mod stage;
pub mod world;
