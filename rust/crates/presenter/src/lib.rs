//! 畫面的邏輯（C# 版 App 的 ViewModels、視窗後置程式碼裡和 UI 套件無關的部分）。
//!
//! 只在 UI 執行緒使用，不含任何 UI 套件的型別：
//! - C# 的 `PropertyChanged` 沒有對應的東西。UI 呼叫一個 `&mut self` 方法之後，重新讀一次畫面要的值，只更新不同的部分。
//! - 清單的一列是 `Rc<…View>`（純資料、可比較）。內容沒變時沿用同一個 `Rc`，UI 用 `Rc::ptr_eq` 就知道哪幾列要重畫。
//! - C# 在 UI 執行緒 `await` 的操作拆成兩步：`begin_…` 回傳要在引擎執行緒上做的事，做完之後 UI 執行緒呼叫 `finish_…`。

pub mod app_host;
pub mod app_lifetime;
pub mod app_startup;
pub mod collection_sync;
pub mod dialogs;
pub mod engine_feed;
pub mod filter_view_model;
pub mod main_view_model;
pub mod main_window;
pub mod repo_manager_view_model;
pub mod run_row_view_model;
pub mod session_monitor;
pub mod settings_token_provider;
pub mod settings_view_model;
pub mod toast;
pub mod tray;
pub mod ui_failure_classifier;
pub mod unhandled_error_reporter;
pub mod window_navigator;
pub mod window_placement;
