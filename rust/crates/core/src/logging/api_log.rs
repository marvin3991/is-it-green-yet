//! api.log（ApiLog.cs；spec §14.4）。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{fs, io};

use parking_lot::Mutex;

use super::{NEW_LINE, SecretRedactor, append_utf8, usable_directory};
use crate::error::attempt;
use crate::http::Method;
use crate::time::{DateTimeOffset, TimeProvider, TimeSpan};
use crate::uri::Uri;
use crate::{Result, is_blank, tuning};

/// api.log 的一行（spec §14.4）。不含任何標頭或內容。
///
/// 刻意沒有 `Debug`：`redirect_to` 是 `Location` 的原文，可能是帶簽名的下載網址。
#[derive(Clone)]
pub struct ApiLogEntry {
    pub method: Method,
    pub url: Uri,
    pub status_code: i32,
    pub resource: Option<String>,
    pub remaining: Option<i32>,
    pub limit: Option<i32>,
    pub elapsed: TimeSpan,
    /// `Location` 標頭的原文，可以是相對網址；寫進檔案前一定經過 [`SecretRedactor::describe_redirect`]。
    pub redirect_to: Option<String>,
    pub retry_after_seconds: Option<i32>,
}

const FILE_NAME: &str = "api.log";

/// 輪替中途的暫存名稱；api.log 先改名成這個，成功後才推移舊檔。
const ROTATING_FILE_NAME: &str = "api.rotating.log";

const SEPARATOR: char = '\t';

const NOTE_PREFIX: &str = "# ";

/// 額度欄位整個沒有值（例如簽名下載主機的回應）或只缺其中一個數字時的補位，讓每行的欄位數固定。
const MISSING: &str = "-";

/// logs\api.log：每個請求一行，Tab 分隔，超過 `API_LOG_MAX_BYTES` 輪替。寫入失敗一律吞掉。
pub struct ApiLog {
    logs_directory: Option<PathBuf>,
    redactor: Arc<SecretRedactor>,
    time: Arc<dyn TimeProvider>,
    gate: Mutex<()>,
}

impl ApiLog {
    pub fn new(logs_directory: impl Into<PathBuf>, redactor: Arc<SecretRedactor>, time: Arc<dyn TimeProvider>) -> Self {
        Self { logs_directory: usable_directory(logs_directory.into()), redactor, time, gate: Mutex::new(()) }
    }

    pub fn write(&self, entry: &ApiLogEntry) {
        let Some(directory) = &self.logs_directory else { return };

        // 寫不進 log 就算了，不能因此中斷輪詢。
        let _ = attempt(|| {
            let mut line = [
                timestamp_text(self.time.local_now()),
                entry.method.as_str().to_owned(),
                SecretRedactor::describe_url(&entry.url),
                entry.status_code.to_string(),
                quota_text(entry),
                elapsed_text(entry.elapsed),
            ]
            .join(&SEPARATOR.to_string());

            if let Some(location) = &entry.redirect_to {
                line.push(SEPARATOR);
                line.push_str("→ ");
                line.push_str(&SecretRedactor::describe_redirect(&entry.url, location));
            }

            if let Some(retry_after) = entry.retry_after_seconds {
                line.push(SEPARATOR);
                line.push_str(&format!("retry-after={retry_after}"));
            }

            self.append_line(directory, &line)
        });
    }

    /// 寫一行以 `# ` 開頭的註記，例如全域暫停與恢復。
    pub fn note(&self, text: &str) {
        let Some(directory) = &self.logs_directory else { return };

        // 同 write。
        let _ = attempt(|| self.append_line(directory, &format!("{NOTE_PREFIX}{text}")));
    }

    fn append_line(&self, directory: &Path, line: &str) -> Result<()> {
        // 一個請求一行：外來文字裡的換行改成空白，遮罩在最後套用到整行。
        let text = self.redactor.redact(&single_line(line)) + NEW_LINE;
        let path = directory.join(FILE_NAME);

        let _gate = self.gate.lock();
        fs::create_dir_all(directory)?;
        rotate_if_needed(directory, &path)?;
        append_utf8(&path, &text)?;
        Ok(())
    }
}

/// spec §14.4 範例：`2026-10-24T10:07:33.123+08:00`。
fn timestamp_text(at: DateTimeOffset) -> String {
    const TICKS_PER_MILLISECOND: u32 = TimeSpan::TICKS_PER_MILLISECOND as u32;
    const MINUTES_PER_HOUR: i64 = 60;

    let civil = at.civil();
    let offset_minutes = at.offset().ticks() / TimeSpan::TICKS_PER_MINUTE;
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}{sign}{:02}:{:02}",
        civil.year,
        civil.month,
        civil.day,
        civil.hour,
        civil.minute,
        civil.second,
        civil.ticks / TICKS_PER_MILLISECOND,
        offset_minutes.abs() / MINUTES_PER_HOUR,
        offset_minutes.abs() % MINUTES_PER_HOUR,
    )
}

/// `core 4870/5000`；缺的部分以 [`MISSING`] 補位。
fn quota_text(entry: &ApiLogEntry) -> String {
    let resource = entry.resource.as_deref().filter(|name| !is_blank(name));
    let quota = (entry.remaining.is_some() || entry.limit.is_some())
        .then(|| format!("{}/{}", number_or_missing(entry.remaining), number_or_missing(entry.limit)));

    match (resource, quota) {
        (None, quota) => quota.unwrap_or_else(|| MISSING.to_owned()),
        (Some(resource), None) => resource.to_owned(),
        (Some(resource), Some(quota)) => format!("{resource} {quota}"),
    }
}

fn number_or_missing(value: Option<i32>) -> String {
    value.map_or_else(|| MISSING.to_owned(), |number| number.to_string())
}

/// 整數毫秒（無條件捨去）；負值當成 0。
fn elapsed_text(elapsed: TimeSpan) -> String {
    let milliseconds = if elapsed < TimeSpan::ZERO { 0 } else { elapsed.total_milliseconds() as i64 };
    format!("{milliseconds}ms")
}

/// 超過 `API_LOG_MAX_BYTES` 時 api.log → api.1.log，舊的依序往後推，最舊的一份被覆蓋掉；
/// 連同目前的檔案最多 1 + `API_LOG_KEEP_FILES` 份。
/// 最可能失敗的一步（api.log 被沒給 FILE_SHARE_DELETE 的程式開著）放在最前面：
/// 失敗就放棄這次輪替、不動任何舊檔，照樣附加到 api.log，下一次寫入再試。
fn rotate_if_needed(directory: &Path, path: &Path) -> io::Result<()> {
    let too_large =
        fs::metadata(path).is_ok_and(|file| file.is_file() && file.len() > tuning::API_LOG_MAX_BYTES as u64);
    if !too_large {
        return Ok(());
    }

    // 暫存檔若是上次程式在輪替中途被結束留下的，直接覆蓋（只是診斷用的舊紀錄）。
    let staging = directory.join(ROTATING_FILE_NAME);
    if fs::rename(path, &staging).is_err() {
        return Ok(());
    }

    if shift_rotated_files(directory).is_err() {
        // 推移到一半失敗：把暫存檔放回 api.log，不拿它覆蓋還沒推走的 api.1.log。
        let _ = fs::rename(&staging, path);
        return Ok(());
    }

    fs::rename(&staging, rotated_path(directory, 1))
}

fn shift_rotated_files(directory: &Path) -> io::Result<()> {
    for index in (1..tuning::API_LOG_KEEP_FILES).rev() {
        let older = rotated_path(directory, index);
        if older.is_file() {
            fs::rename(&older, rotated_path(directory, index + 1))?;
        }
    }
    Ok(())
}

/// 輪替後的舊檔：api.1.log 最新，數字越大越舊（spec §14.4）。
fn rotated_path(directory: &Path, index: i32) -> PathBuf {
    directory.join(format!("api.{index}.log"))
}

fn single_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\r', '\n'], " ")
}
