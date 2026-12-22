//! IsItGreenYet-cli（第二階段 spec §10）：讀 App 寫的狀態表，用一行 JSON 與退出碼表示整體狀態。
//!
//! 對應 C# 版的 `IsItGreenYet.Cli`。邏輯在 [`cli_app`]，碰到的外部資源都經過 [`cli_environment::CliEnvironment`]，
//! 測試不必啟動行程。`main.rs` 只負責接上真的環境與主控台。

pub mod cli_app;
pub mod cli_environment;
pub mod cli_output;
pub mod console;
