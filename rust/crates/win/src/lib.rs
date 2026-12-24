//! Windows 專屬的實作：WinHTTP、時鐘、認證管理員、執行 gh、具名核心物件、開機自動啟動、資料夾位置與顯示語言，
//! 以及和 UI 套件無關的桌面功能：系統匣圖示、系統通知、剪貼簿、視窗外框、螢幕。
//!
//! 對應 C# 版 App 的 `Services` 與命令列的 `CliEnvironment`，以及 .NET 內建、Rust 沒有的部分（`SocketsHttpHandler`、
//! `TimeProvider.System`、`Process`）。`unsafe` 只出現在這個 crate，每一段都寫明為什麼成立（`SAFETY`）。
//!
//! 具名核心物件、認證的目標名稱、開機啟動的值與資料夾名稱都是參數，預設是正式的名稱：測試與並排試用的版本用自己的，
//! 不會碰到使用者正在跑的 App。

#![cfg(windows)]

pub mod app_probe;
pub mod clipboard;
pub mod clock;
pub mod credential_store;
pub mod custom_frame;
pub mod display;
pub mod display_language;
mod environment_proxy;
pub mod folders;
pub mod hidden_window;
pub mod input_method;
pub mod instance_names;
pub mod memory_guard;
pub mod message_box;
pub mod os_error;
pub mod patched_file;
pub mod popup_menu;
pub mod process_info;
pub mod process_runner;
pub mod session_monitor;
pub mod shell;
pub mod single_instance;
pub mod startup_manager;
#[cfg(any(test, feature = "test-desktop"))]
pub mod test_desktop;
pub mod tray_icon;
pub mod tray_image;
pub mod ui_timer;
mod wide;
pub mod win_http;
pub mod window_control;
pub mod window_frame;
pub mod window_handle;

pub use app_probe::{AppProbe, RefreshSignal, SignalOpen};
pub use clock::SystemClock;
pub use credential_store::WindowsCredentialStore;
pub use custom_frame::CustomFrame;
pub use hidden_window::{HiddenWindow, UiPoster};
pub use instance_names::InstanceNames;
pub use process_runner::WindowsProcessRunner;
pub use session_monitor::{SessionEvent, SessionMonitor};
pub use single_instance::SingleInstanceGuard;
pub use startup_manager::{StartupManager, StartupState};
pub use tray_icon::{TrayEvent, TrayIcon, TrayState};
pub use ui_timer::UiTimer;
pub use win_http::WinHttpTransport;
pub use window_handle::WindowHandle;
