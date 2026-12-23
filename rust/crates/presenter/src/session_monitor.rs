//! 把 Windows 的鎖定、解鎖、睡眠、喚醒、網路恢復、時間或時區變更轉成引擎指令（SessionMonitor.cs；spec §6.5、§6.4）。
//!
//! 向系統訂閱、把訊息變成事件是 `iigy-win` 的 `session_monitor`，這裡只決定每一種事件要對引擎下什麼指令。
//! 收到睡眠後系統只給約 2 秒，App 要立刻把指令交給 `AppHost::post`，不做任何耗時的工作。
//!
//! 和 C# 版不同的地方：
//! - C# 版另外比對 `SystemEvents` 的處理常式是不是在 UI 執行緒上執行。這裡由 App 自己的視窗程序收訊息，一定在 UI 執行緒，不必比對。
//! - 改時區時不必清快取：`TimeProvider::local_offset` 每次都重問系統。
//! - 取消訂閱之後就沒有事件，不必另外記「已經停止」。

use iigy_core::engine::EngineCommand;

/// 訂閱不到鎖定、睡眠或時間改變的通知時 error.log 的標題，App 用 `AppHost::report_background_error` 回報。
/// 鎖定偵測只用來省額度，不當作正確性依據：照常輪詢、照常通知，不擋啟動（spec §6.5）。
pub const SESSION_SUBSCRIPTION_FAILED_CONTEXT: &str = "訂閱系統事件失敗";

/// 訂閱不到網路變化時的標題，其他同上。
pub const NETWORK_SUBSCRIPTION_FAILED_CONTEXT: &str = "訂閱網路狀態變化失敗";

/// 會用到的系統事件。登入、登出、遠端連線等其他事件不改變輪詢行為（spec §6.5）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemEvent {
    Locked,
    Unlocked,
    Suspending,
    /// 醒來，而且有使用者在。無人值守的喚醒 .NET 不轉送，由引擎比對 tick 間隔補上（spec §6.5），這裡也不處理：
    /// 使用者在場時兩種通知都會來，都處理的話每次喚醒會刷新兩次。
    Resumed,
    /// 系統時間或時區改變。
    TimeChanged,
    /// 網路從不通變成通。只在恢復時立即探測一次；斷線由引擎依連線錯誤自己判定（spec §6.4）。
    NetworkAvailable,
}

impl SystemEvent {
    /// 要交給引擎的指令。
    pub const fn command(self) -> EngineCommand {
        match self {
            Self::Locked => EngineCommand::SetLocked(true),
            Self::Unlocked => EngineCommand::SetLocked(false),
            Self::Suspending => EngineCommand::Suspend,
            Self::Resumed => EngineCommand::Resume,
            // 引擎用新時區重算顯示（spec §6.5）。
            Self::TimeChanged => EngineCommand::TimeZoneChanged,
            Self::NetworkAvailable => EngineCommand::NetworkAvailable,
        }
    }
}
