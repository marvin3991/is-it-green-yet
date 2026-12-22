//! CliTests.cs：命令列 IsItGreenYet-cli（第二階段 spec §10）。§10.6 的退出碼順序表、一行純 ASCII 的 JSON、只讀不建檔不改名、
//! `--refresh` 的訊號與等待。暫存資料夾裡建真的 DB；App 是否在執行、刷新事件用假的；時間用手動時鐘，等待立即完成並推進時鐘。
//! 都在測試的行程裡呼叫 `cli_app::run`，不啟動 exe（除了 `real_exe`，它只跑不讀 cache.db 的兩個指令）。
#![allow(non_snake_case)]

mod contract;
mod golden;
mod harness;
mod output;
mod real_exe;
mod refresh;
mod status;
mod system_environment;
