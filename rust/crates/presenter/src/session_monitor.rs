//! 把 Windows 的鎖定、解鎖、睡眠、喚醒、網路恢復、時間或時區變更轉成引擎指令（SessionMonitor.cs；spec §6.5、§6.4）。
//!
//! 只在 UI 執行緒使用；別的執行緒收到的事件（網路變化）先排回 UI 執行緒。收到睡眠後系統只給約 2 秒，
//! 所以這裡只回傳指令，App 立刻交給 `AppHost::post`，不做任何耗時的工作。
//!
//! 和 C# 版不同的地方：
//! - C# 版另外比對 `SystemEvents` 的處理常式是不是在 UI 執行緒上執行。這裡由 App 自己的視窗程序收訊息，一定在 UI 執行緒，不必比對。
//! - 改時區時不必清快取：`TimeProvider::local_offset` 每次都重問系統。

use iigy_core::engine::EngineCommand;

/// 系統事件；只列會用到的。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemEvent {
    Locked,
    Unlocked,
    Suspending,
    Resumed,
    /// 系統時間或時區改變（`WM_TIMECHANGE`）。
    TimeChanged,
    /// 現在有沒有網路可用。系統的通知可以重複送來，值沒變時不做事。
    NetworkAvailability(bool),
}

impl SystemEvent {
    /// `WM_WTSSESSION_CHANGE` 的 wParam（WtsApi32.h 的 `WTS_SESSION_*`）。
    /// 只處理鎖定與解鎖（spec §6.5）；登入、登出、遠端連線等其他原因不改變輪詢行為。
    pub const fn from_session_change(reason: usize) -> Option<Self> {
        const WTS_SESSION_LOCK: usize = 7;
        const WTS_SESSION_UNLOCK: usize = 8;
        match reason {
            WTS_SESSION_LOCK => Some(Self::Locked),
            WTS_SESSION_UNLOCK => Some(Self::Unlocked),
            _ => None,
        }
    }

    /// `WM_POWERBROADCAST` 的 wParam（WinUser.h 的 `PBT_*`），分法同 .NET 的 `SystemEvents`。
    /// 無人值守喚醒（`PBT_APMRESUMEAUTOMATIC`）.NET 不轉送，由引擎比對 tick 間隔補上（spec §6.5）；這裡照樣不轉送，
    /// 使用者在場的喚醒會接著送 `PBT_APMRESUMESUSPEND`，兩個都處理的話每次喚醒會刷新兩次。
    pub const fn from_power_broadcast(event: usize) -> Option<Self> {
        const PBT_APMSUSPEND: usize = 4;
        const PBT_APMSTANDBY: usize = 5;
        const PBT_APMRESUMECRITICAL: usize = 6;
        const PBT_APMRESUMESUSPEND: usize = 7;
        const PBT_APMRESUMESTANDBY: usize = 8;
        match event {
            PBT_APMSUSPEND | PBT_APMSTANDBY => Some(Self::Suspending),
            PBT_APMRESUMECRITICAL | PBT_APMRESUMESUSPEND | PBT_APMRESUMESTANDBY => Some(Self::Resumed),
            _ => None,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    NotStarted,
    Listening {
        network_available: bool,
    },
    Stopped,
}

#[derive(Debug, Default)]
pub struct SessionMonitor {
    state: State,
}

impl SessionMonitor {
    pub fn new() -> Self {
        Self::default()
    }

    /// 開始轉送。只有第一次呼叫有作用。`network_available`：現在有沒有網路，之後從沒有變成有才算恢復
    /// （.NET 的 `NetworkAvailabilityChanged` 也是和訂閱當下的狀態比較）。
    pub fn start(&mut self, network_available: bool) {
        if self.state == State::NotStarted {
            self.state = State::Listening { network_available };
        }
    }

    /// 停止轉送，之後的事件一律忽略，也不能再開始。
    pub fn stop(&mut self) {
        self.state = State::Stopped;
    }

    /// 要交給引擎的指令；`None` 時不做事。
    pub fn on_event(&mut self, event: SystemEvent) -> Option<EngineCommand> {
        let State::Listening { network_available } = &mut self.state else {
            return None;
        };
        match event {
            SystemEvent::Locked => Some(EngineCommand::SetLocked(true)),
            SystemEvent::Unlocked => Some(EngineCommand::SetLocked(false)),
            SystemEvent::Suspending => Some(EngineCommand::Suspend),
            SystemEvent::Resumed => Some(EngineCommand::Resume),
            // 引擎用新時區重算顯示（spec §6.5）。
            SystemEvent::TimeChanged => Some(EngineCommand::TimeZoneChanged),
            SystemEvent::NetworkAvailability(available) => {
                let changed = std::mem::replace(network_available, available) != available;
                // 只在網路恢復時立即探測一次；斷線由引擎依連線錯誤自己判定（spec §6.4）。
                (changed && available).then_some(EngineCommand::NetworkAvailable)
            }
        }
    }
}
