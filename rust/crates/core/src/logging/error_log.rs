//! error.log（ErrorLog.cs）。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;

use super::{NEW_LINE, SecretRedactor, append_utf8, usable_directory};
use crate::error::attempt;
use crate::time::{DateTimeOffset, TimeProvider};
use crate::{CoreError, Result, tuning};

const FILE_NAME: &str = "error.log";

const OLD_FILE_NAME: &str = "error.log.old";

/// error.log：未預期的錯誤。超過 `ERROR_LOG_MAX_BYTES` 整份改名為 .old（同 SAM）。
/// 記錄失敗絕不能再往外丟錯誤，否則會變成無窮迴圈。
pub struct ErrorLog {
    directory: Option<PathBuf>,
    redactor: Arc<SecretRedactor>,
    time: Arc<dyn TimeProvider>,
    /// 每種錯誤（種類＋訊息）最近一次回 `true` 的單調時間戳；同一把鎖也讓整筆紀錄不會交錯。
    last_reported: Mutex<HashMap<String, i64>>,
}

impl ErrorLog {
    pub fn new(directory: impl Into<PathBuf>, redactor: Arc<SecretRedactor>, time: Arc<dyn TimeProvider>) -> Self {
        Self { directory: usable_directory(directory.into()), redactor, time, last_reported: Mutex::default() }
    }

    /// 這種錯誤（種類＋訊息）在 `ERROR_BANNER_DEDUP_WINDOW` 內第一次出現時回 `true`，供呼叫端決定要不要顯示橫幅。
    pub fn write(&self, context: &str, error: &CoreError) -> bool {
        attempt(|| {
            let mut last_reported = self.last_reported.lock();
            // 同一種錯誤照樣每次都寫進 log，只有橫幅要去重。
            let first_in_window = self.is_first_in_window(&mut last_reported, error);
            self.try_append(context, &error_text(error));
            Ok(first_in_window)
        })
        // 連時間都取不到時不回報橫幅，避免每一輪都跳。
        .unwrap_or(false)
    }

    /// 同 [`Self::write`] 寫整筆錯誤，但不碰橫幅的去重紀錄：不跳橫幅的路徑用這個，才不會佔掉之後真的要跳橫幅的那一次。
    pub fn write_without_banner(&self, context: &str, error: &CoreError) {
        let _gate = self.last_reported.lock();
        self.try_append(context, &error_text(error));
    }

    pub fn write_message(&self, context: &str, message: &str) {
        let _gate = self.last_reported.lock();
        self.try_append(context, message);
    }

    /// 視窗從回 `true` 的那一刻起算，期間重複出現不延長；滿 `ERROR_BANNER_DEDUP_WINDOW` 後再出現就重新算第一次。
    /// 用單調時鐘，系統時間被調整也不受影響。
    fn is_first_in_window(&self, last_reported: &mut HashMap<String, i64>, error: &CoreError) -> bool {
        let key = format!("{}\n{error}", error.type_name());
        let now = self.time.timestamp();
        // 過期的紀錄直接清掉，長時間執行也不會一直累積。
        last_reported.retain(|_, at| self.time.elapsed_between(*at, now) < tuning::ERROR_BANNER_DEDUP_WINDOW);

        if last_reported.contains_key(&key) {
            return false;
        }

        last_reported.insert(key, now);
        true
    }

    /// 呼叫端已持有 `last_reported` 的鎖。
    fn try_append(&self, context: &str, body: &str) {
        let Some(directory) = &self.directory else { return };

        // 寫不進 log 就算了，不能因此中斷程式。
        let _ = attempt(|| self.append(directory, context, body));
    }

    fn append(&self, directory: &Path, context: &str, body: &str) -> Result<()> {
        let path = directory.join(FILE_NAME);
        fs::create_dir_all(directory)?;

        // 檔案過大就整份換掉，避免長期執行把磁碟塞滿。
        if fs::metadata(&path).is_ok_and(|file| file.is_file() && file.len() > tuning::ERROR_LOG_MAX_BYTES as u64) {
            fs::rename(&path, directory.join(OLD_FILE_NAME))?;
        }

        let timestamp = timestamp_text(self.time.local_now());
        let entry = format!("[{timestamp}] {context}{NEW_LINE}{body}{NEW_LINE}{NEW_LINE}");

        // 錯誤訊息可能帶 token 或簽名網址，整筆遮罩後才落地（spec §13.4）。
        append_utf8(&path, &self.redactor.redact(&entry))?;
        Ok(())
    }
}

/// 同 SAM 的時間格式（本地時間）：`2026-10-24 10:07:33`。
fn timestamp_text(at: DateTimeOffset) -> String {
    let civil = at.civil();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        civil.year, civil.month, civil.day, civil.hour, civil.minute, civil.second
    )
}

/// 種類、訊息與包著的錯誤，排法同 .NET 的 `Exception.ToString()`；Rust 的錯誤沒有堆疊可以寫。
fn error_text(error: &CoreError) -> String {
    let mut text = describe(error);
    let mut inner = error.inner();
    while let Some(error) = inner {
        text.push_str(NEW_LINE);
        text.push_str(" ---> ");
        text.push_str(&describe(error));
        inner = error.inner();
    }
    text
}

fn describe(error: &CoreError) -> String {
    // 系統與 SQLite 的說明文字不含錯誤碼，查問題要用（.NET 的 Win32Exception、SqliteException 也會寫）。
    let code = match error {
        CoreError::Os { code, .. } => Some(*code),
        _ => error.sqlite_code(),
    };
    match code {
        Some(code) => format!("{} ({code}): {error}", error.type_name()),
        None => format!("{}: {error}", error.type_name()),
    }
}
