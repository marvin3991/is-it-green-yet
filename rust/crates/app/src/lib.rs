//! `IsItGreenYet` 的 Windows App：把畫面邏輯（`iigy-presenter`）畫成視窗，把滑鼠、鍵盤與系統的事交給它。
//!
//! | 模組 | 內容 |
//! |---|---|
//! | [`startup`] | 啟動到結束的順序 |
//! | [`events`]、[`runtime`]、[`outside`] | 事件佇列、借用 App 的規則、有自己訊息迴圈的動作 |
//! | [`app`] | 擁有全部狀態，一次處理一個事件 |
//! | [`shell`]、[`setup`] | 視窗與系統服務的擁有者；這次執行用的環境 |
//! | [`app_window`]、[`platform`]、[`fonts`] | 一個視窗；Slint 的設定；字型與行高 |
//! | [`windows`] | 每個視窗一個模組，對應 `ui/` 的 `.slint` 檔 |
//! | [`rows`]、[`keys`]、[`arrow_keys`] | 清單的資料、按鍵、用方向鍵移動焦點 |
//!
//! 架構與規則見 `rust/ARCHITECTURE.md` 的「App」。

pub mod app;
pub mod app_window;
pub mod arrow_keys;
pub mod events;
pub mod fonts;
pub mod keys;
pub mod outside;
pub mod platform;
pub mod row_geometry;
pub mod rows;
pub mod runtime;
pub mod setup;
pub mod shell;
pub mod startup;
pub mod windows;

/// `ui/app.slint` 產生的程式碼。
pub mod ui {
    #![allow(clippy::all, clippy::pedantic, unreachable_pub, reason = "產生的程式碼")]
    slint::include_modules!();
}
