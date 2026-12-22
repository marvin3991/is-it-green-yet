//! 具名核心物件的名稱，App 與命令列要用同一組。

use iigy_core::tuning;

/// 第二份行程通知第一份把視窗叫出來的事件；`Local\` 只在目前的登入工作階段內有效（spec §3.3）。
pub const ACTIVATE_SIGNAL_NAME: &str = r"Local\IsItGreenYet.Activate";

/// 預設是正式的名稱。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceNames {
    /// 單一實例的 Mutex。
    pub mutex: String,
    /// 喚回視窗的事件。
    pub activate: String,
    /// 命令列 `--refresh` 的事件。
    pub refresh: String,
}

impl InstanceNames {
    /// 接在正式名稱後面：測試與並排試用的版本用，避免碰到使用者正在跑的 App。
    pub fn with_suffix(suffix: &str) -> Self {
        Self {
            mutex: format!("{}{suffix}", tuning::SINGLE_INSTANCE_MUTEX_NAME),
            activate: format!("{ACTIVATE_SIGNAL_NAME}{suffix}"),
            refresh: format!("{}{suffix}", tuning::REFRESH_SIGNAL_NAME),
        }
    }
}

impl Default for InstanceNames {
    fn default() -> Self {
        Self::with_suffix("")
    }
}
