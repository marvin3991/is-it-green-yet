//! 命令列印到 stdout 的 JSON 與退出碼（CliOutput.cs；第二階段 spec §10.3、§10.6）。

use iigy_core::data::StatusSnapshotRow;
use iigy_core::json::{JsonWriter, WriteJson};
use iigy_core::status::StatusPayload;
use iigy_core::time::DateTimeOffset;

/// §10.6 的退出碼。1 > 2 > 0 的順序和 App 的整體狀態一致（P1 §7.3）。
pub mod exit_code {
    pub const SUCCESS: i32 = 0;
    pub const FAILURE: i32 = 1;
    pub const IN_PROGRESS: i32 = 2;
    pub const NO_DATA: i32 = 3;
    pub const ERROR: i32 = 4;
}

/// 輸出的 `state`（§10.3）。前四個也是狀態表 `overall` 的四種值（App 寫，§10.3）。
pub mod state {
    pub const FAILURE: &str = "failure";
    pub const IN_PROGRESS: &str = "in_progress";
    pub const SUCCESS: &str = "success";
    pub const NO_DATA: &str = "no_data";
    pub const ERROR: &str = "error";
}

/// 輸出的 `reason`（§10.6）。
pub mod reason {
    pub const INTERNAL_ERROR: &str = "internal_error";
    pub const APP_NOT_RUNNING: &str = "app_not_running";
    pub const REFRESH_UNREACHABLE: &str = "refresh_unreachable";
    pub const REFRESH_UNSUPPORTED: &str = "refresh_unsupported";
    pub const DB_ERROR: &str = "db_error";
    pub const SCHEMA_MISMATCH: &str = "schema_mismatch";
    pub const NO_STATUS: &str = "no_status";
    pub const REFRESH_TIMEOUT: &str = "refresh_timeout";
    pub const STALE: &str = "stale";
    pub const SIGNED_OUT: &str = "signed_out";
    pub const VERSION_ERROR: &str = "version_error";
    pub const DATA_STALE: &str = "data_stale";
    pub const NO_DATA: &str = "no_data";
}

/// §10.6 判斷的結果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CliDecision {
    pub exit_code: i32,
    /// `None`：不輸出 JSON（第 1 列，參數錯誤）。
    pub state: Option<&'static str>,
    pub reason: Option<&'static str>,
}

/// 這個 JSON 結構的版本：從 1 開始，欄位只增不改，改變意義時加 1（§10.3）。
pub const CURRENT_SCHEMA_VERSION: i32 = 1;

/// 一份輸出：欄位順序照 spec §10.3 的範例，寫成一行純 ASCII（`status_json::serialize`）。
/// 讀不到狀態表時 App 寫的欄位是 `null`、`runs` 是空陣列；錯誤時讀得到狀態表照樣附上（§10.6）。
#[derive(Clone, Copy, Debug)]
pub struct CliOutput<'a> {
    /// [`state`] 的其中一個；沒有錯誤時等於 `overall`。
    pub state: &'static str,
    /// 和程式的退出碼相同。
    pub exit_code: i32,
    /// `state` 是 error 或 no_data 時的原因代碼，其他時候是 `None`。
    pub reason: Option<&'static str>,
    /// 命令列自己的版本。
    pub cli_version: &'a str,
    /// 命令列產生這份輸出的時間。
    pub generated_at: DateTimeOffset,
    /// `--refresh` 等到這次刷新完成（§10.5）。
    pub refreshed: bool,
    /// 狀態表的那一列；`status_json` 不能用時也有，附上資料列層級的欄位。
    pub row: Option<&'a StatusSnapshotRow>,
    pub payload: Option<&'a StatusPayload>,
}

impl WriteJson for CliOutput<'_> {
    fn write_json(&self, writer: &mut JsonWriter) {
        let Self { row, payload, .. } = *self;
        writer.object(|writer| {
            writer.field("schemaVersion", &CURRENT_SCHEMA_VERSION);
            writer.field("state", self.state);
            writer.field("exitCode", &self.exit_code);
            writer.field("reason", &self.reason);
            writer.field("cliVersion", self.cli_version);
            writer.field("appVersion", &row.map(|row| row.app_version.as_str()));
            writer.field("generatedAt", &self.generated_at);
            writer.field("snapshotAt", &payload.map(|payload| payload.snapshot_at));
            writer.field("heartbeatAt", &row.map(|row| row.heartbeat_at));
            writer.field("refreshed", &self.refreshed);
            // 只在這次真的刷新完成時才照表裡的值，否則是之前某一次刷新的結果。
            writer.field("refreshPartial", &(self.refreshed && row.is_some_and(|row| row.refresh_partial)));
            writer.field("overall", &payload.map(|payload| payload.overall.as_str()));
            writer.field("signedIn", &payload.and_then(|payload| payload.signed_in));
            writer.field("apiVersionError", &payload.map(|payload| payload.api_version_error));
            writer.field("refreshMode", &payload.map(|payload| payload.refresh_mode.as_str()));
            writer.field("counts", &payload.map(|payload| &payload.counts));
            writer.field("monitoredRepos", &payload.map(|payload| payload.monitored_repos));
            writer.field("staleRepos", &payload.map(|payload| payload.stale_repos));
            writer.field("connection", &payload.map(|payload| &payload.connection));
            writer.field("lastUpdatedAt", &payload.and_then(|payload| payload.last_updated_at));
            writer.field("runs", payload.map_or(&[][..], |payload| &payload.runs));
        });
    }
}
