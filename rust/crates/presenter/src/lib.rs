//! 畫面的邏輯（C# 版 App 的 ViewModels、視窗後置程式碼裡和 UI 套件無關的部分）。給 UI 層的說明在 `README.md`。
//!
//! 只在 UI 執行緒使用，不含任何 UI 套件的型別：
//! - C# 的 `PropertyChanged` 沒有對應的東西。UI 呼叫一個 `&mut self` 方法之後，重新讀一次畫面要的值，只更新不同的部分。
//! - 每個視窗一個 `view()`，回傳純資料的 `…View`，要畫的文字與狀態都在裡面。清單的一列是 `Rc<…View>`：
//!   內容沒變時沿用同一個 `Rc`，UI 用 `Rc::ptr_eq` 就知道哪幾列要重畫。
//! - 要用到設定、引擎與 error.log 的方法由呼叫端傳入 [`window_host::WindowHost`]（[`app_host::AppHost`]）。
//! - 要 UI 做的事以 `…Effect` 回傳；做完有結果的，交給同名的 `finish_…`。C# 在 UI 執行緒 `await` 的操作也是這樣拆成兩步。

pub mod app_host;
pub mod app_lifetime;
pub mod app_startup;
pub mod collection_sync;
pub mod dialogs;
pub mod filter_view_model;
pub mod keyboard;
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
pub mod window_host;
pub mod window_navigator;
pub mod window_placement;
