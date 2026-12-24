//! §10.6 的退出碼、state、reason 與 §10.3 的 schemaVersion：腳本依賴的公開契約。
//! 用字面值釘住，不引用產品的 `exit_code`、`state`、`reason`，產品改錯值時測試才會失敗。

/// §10.3：JSON 結構的版本從 1 開始。
pub const SCHEMA_VERSION: i32 = 1;

/// §10.6 第 14 列（§10.1 的 --help 也是 0）。
pub const EXIT_SUCCESS: i32 = 0;
/// §10.6 第 12 列。
pub const EXIT_FAILURE: i32 = 1;
/// §10.6 第 13 列。
pub const EXIT_IN_PROGRESS: i32 = 2;
/// §10.6 第 5、15 列。
pub const EXIT_NO_DATA: i32 = 3;
/// §10.6 第 1～4、6～11 列。
pub const EXIT_ERROR: i32 = 4;

// §10.6 的 state 欄；前四個也是 App 寫的 overall（§10.3）
pub const STATE_SUCCESS: &str = "success";
pub const STATE_FAILURE: &str = "failure";
pub const STATE_IN_PROGRESS: &str = "in_progress";
pub const STATE_NO_DATA: &str = "no_data";
pub const STATE_ERROR: &str = "error";

// §10.6 的 reason 欄，依列的順序
pub const REASON_INTERNAL_ERROR: &str = "internal_error";
pub const REASON_APP_NOT_RUNNING: &str = "app_not_running";
pub const REASON_REFRESH_UNREACHABLE: &str = "refresh_unreachable";
pub const REASON_REFRESH_UNSUPPORTED: &str = "refresh_unsupported";
pub const REASON_DB_ERROR: &str = "db_error";
pub const REASON_SCHEMA_MISMATCH: &str = "schema_mismatch";
pub const REASON_NO_STATUS: &str = "no_status";
pub const REASON_REFRESH_TIMEOUT: &str = "refresh_timeout";
pub const REASON_STALE: &str = "stale";
pub const REASON_SIGNED_OUT: &str = "signed_out";
pub const REASON_VERSION_ERROR: &str = "version_error";
pub const REASON_DATA_STALE: &str = "data_stale";
pub const REASON_NO_DATA: &str = "no_data";
