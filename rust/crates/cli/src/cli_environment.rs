//! 命令列碰到的外部資源（CliEnvironment.cs），測試時換成假的。

use std::io::Write;
use std::path::PathBuf;

use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::{Result, embedded_notices};
use iigy_win::{AppProbe, InstanceNames, SystemClock, app_probe, folders};

use crate::console;

/// 開啟 App 的刷新事件的結果（第二階段 spec §10.5 命令列端第 2 步）。
pub enum SignalOpen {
    /// 用完立刻丟掉，不可以握著等（§10.5 命令列端第 4 步）。
    Opened(Box<dyn RefreshSignal>),
    /// 事件不存在：App 是第一階段的版本。
    Missing,
    AccessDenied,
}

/// 開好的刷新事件。
pub trait RefreshSignal {
    /// 發出訊號。
    fn set(&self) -> Result<()>;
}

/// 時間、cache.db 的位置、自己的版本、App 是否在執行、App 的刷新事件、等待，以及 `notices` 用的內嵌全文與原始 stdout。
pub trait CliEnvironment {
    /// 牆鐘和狀態表的時間比（心跳、資料過舊）；單調時鐘算 `--refresh` 的等待上限。
    fn time(&self) -> &dyn TimeProvider;

    fn database_path(&self) -> Result<PathBuf>;

    fn cli_version(&self) -> &str;

    /// 檢查 App 的單一實例 Mutex；檢查完不能握著任何控制代碼。
    fn probe_app(&self) -> Result<AppProbe>;

    /// 開啟 App 建立的刷新事件。
    fn open_refresh_signal(&self) -> Result<SignalOpen>;

    fn delay(&self, delay: TimeSpan) -> Result<()>;

    /// LICENSE 與第三方聲明全文。
    fn read_notices(&self) -> Result<String>;

    /// 不經過編碼轉換的 stdout，只有 `notices` 用。
    fn open_raw_stdout(&self) -> Result<Box<dyn Write>>;
}

/// 正式執行時的環境：`%LOCALAPPDATA%\IsItGreenYet` 的 cache.db、系統時鐘、真的 Mutex 與事件。
#[derive(Default)]
pub struct SystemEnvironment {
    clock: SystemClock,
    names: InstanceNames,
}

impl SystemEnvironment {
    /// 只給測試用：換掉具名核心物件的名稱，避免碰到使用者正在跑的 App。
    pub fn with_names(names: InstanceNames) -> Self {
        Self { clock: SystemClock, names }
    }
}

impl CliEnvironment for SystemEnvironment {
    fn time(&self) -> &dyn TimeProvider {
        &self.clock
    }

    /// 要用到時才問：`--help` 與 `notices` 不需要它。
    fn database_path(&self) -> Result<PathBuf> {
        Ok(folders::default_app_paths()?.cache_db_path())
    }

    fn cli_version(&self) -> &str {
        iigy_version::INFORMATIONAL_VERSION
    }

    fn probe_app(&self) -> Result<AppProbe> {
        app_probe::probe_app(&self.names.mutex)
    }

    fn open_refresh_signal(&self) -> Result<SignalOpen> {
        Ok(match app_probe::open_refresh_signal(&self.names.refresh)? {
            iigy_win::SignalOpen::Opened(signal) => SignalOpen::Opened(Box::new(signal)),
            iigy_win::SignalOpen::Missing => SignalOpen::Missing,
            iigy_win::SignalOpen::AccessDenied => SignalOpen::AccessDenied,
        })
    }

    fn delay(&self, delay: TimeSpan) -> Result<()> {
        std::thread::sleep(delay.to_duration());
        Ok(())
    }

    fn read_notices(&self) -> Result<String> {
        Ok(embedded_notices::read_all())
    }

    fn open_raw_stdout(&self) -> Result<Box<dyn Write>> {
        Ok(console::standard_output())
    }
}

impl RefreshSignal for iigy_win::RefreshSignal {
    fn set(&self) -> Result<()> {
        self.set()
    }
}
