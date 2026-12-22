//! 主視窗（C# 的 ViewModels 與 MainWindow.xaml.cs 沒有自己的測試，這裡依原始碼與 spec §10 寫）。
//! ViewModel 的逐步比對在 `tests/main_golden`；換介面語言的測試也在那裡。

mod actions;
mod clipboard;
mod collection_sync;
mod filter_bar;
mod keyboard;
mod links;
mod list_width;
mod rows;
mod run_menu;
mod snapshots;
mod status_icon;
mod support;
mod timers;
mod window;
mod writes;
