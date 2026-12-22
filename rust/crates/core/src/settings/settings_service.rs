//! 讀寫 settings.json（SettingsService.cs）。
//!
//! 設定檔壞掉絕不能讓程式開不起來，所以讀取失敗一律回落到預設值：改得了名就改名保留原檔；改名也失敗而且檔案還在
//! （例如其他程式開著）時，原檔不動、這次拒絕寫入（[`SettingsService::load_failed_file_kept`]），免得拿預設值蓋掉使用者的設定。

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::settings_json::{from_json, to_json};
use crate::localization::{self, AppLanguage};
use crate::models::AppSettings;
use crate::time::TimeProvider;
use crate::{CoreError, Result};

pub struct SettingsService {
    file_path: PathBuf,
    time: Arc<dyn TimeProvider>,
    first_run_language: AppLanguage,
    last_recovery_backup_path: Option<PathBuf>,
    last_load_error: Option<CoreError>,
}

impl SettingsService {
    /// `first_run_language`：沒有 settings.json（第一次執行）時的預設語言，由 Windows 顯示語言決定
    /// （[`AppLanguage::from_display_culture`]）。`time` 決定損毀備份的檔名。
    pub fn new(file_path: impl Into<PathBuf>, time: Arc<dyn TimeProvider>, first_run_language: AppLanguage) -> Self {
        let file_path = file_path.into();
        assert!(!file_path.to_str().is_some_and(crate::is_blank), "the settings path must not be blank");
        Self { file_path, time, first_run_language, last_recovery_backup_path: None, last_load_error: None }
    }

    /// 上一次 [`Self::load`] 因設定檔損毀而改名保留的路徑；正常讀取時是 `None`。
    pub fn last_recovery_backup_path(&self) -> Option<&Path> {
        self.last_recovery_backup_path.as_deref()
    }

    /// 上一次 [`Self::load`] 讀不到設定檔、改名也失敗而且檔案還在時的原因；其他情況是 `None`。
    pub fn last_load_error(&self) -> Option<&CoreError> {
        self.last_load_error.as_ref()
    }

    /// 上一次 [`Self::load`] 回的是預設值，原檔還留著沒動（原因見 [`Self::last_load_error`]）：這時 [`Self::save`] 一律拒絕，
    /// 否則檔案一放開，任何一次儲存都會拿預設值蓋掉使用者的設定。佔用的程式放開之後，重新啟動就恢復。
    /// 只在這種情況拒絕，持續性的失敗不能拒絕，否則設定會永遠存不進去：改名成功時照常儲存；
    /// 權限連改名都拒絕（[`ErrorKind::PermissionDenied`]，例如拒絕完全控制）時重新啟動也一樣，也照常儲存，原檔會被覆蓋。
    pub fn load_failed_file_kept(&self) -> bool {
        self.last_load_error.as_ref().is_some_and(|error| !is_permission_denied(error))
    }

    /// 只有預期之外的錯誤才回 `Err`；讀不到或內容損毀都回預設值。
    pub fn load(&mut self) -> Result<AppSettings> {
        self.last_recovery_backup_path = None;
        self.last_load_error = None;

        if !self.file_path.is_file() {
            // 第一次執行：語言依 Windows 顯示語言。設定檔已經存在（包括損毀、改名保留）時是既有使用者，語言的預設是繁體中文。
            return Ok(AppSettings { language: self.first_run_language, ..AppSettings::default() });
        }

        match self.read() {
            Ok(settings) => Ok(settings.unwrap_or_default().normalized()),
            Err(error @ (CoreError::Json(_) | CoreError::Io(_))) => {
                self.last_recovery_backup_path = self.try_backup_broken_file();
                if self.last_recovery_backup_path.is_none() && self.file_path.is_file() {
                    self.last_load_error = Some(error);
                }

                // 原檔還留著時讀不到使用者的選擇，用預設值送請求可能違反「關閉後完全不送」，所以這次執行不檢查新版本。
                // 其他失敗維持預設開啟：權限連改名都拒絕時，之後的 save 會覆蓋檔案，設成關閉就永久關掉了；內容損毀已改名時有橫幅也有備份。
                Ok(AppSettings { check_for_updates: !self.load_failed_file_kept(), ..AppSettings::default() })
            }
            Err(error) => Err(error),
        }
    }

    /// 只讀出介面語言，不改動任何檔案（損毀時也不改名）：App 在建立資料夾、開啟快取資料庫之前就要顯示錯誤時用它決定語言。
    /// 結果和之後 [`Self::load`] 讀到的語言相同：沒有設定檔時依 Windows 顯示語言；讀不到、格式錯誤、沒有欄位或不認得的值時是繁體中文。
    /// 和 `load` 一樣讀整份：語言欄位正確、其他欄位型別錯誤時，`load` 視為損毀、回到預設，這裡也回繁體中文
    /// （只讀語言欄位時會回英文，最早期的錯誤訊息就和之後的畫面不同語言）。
    pub fn peek_language(&self) -> AppLanguage {
        if !self.file_path.is_file() {
            return self.first_run_language;
        }
        self.read().ok().flatten().unwrap_or_default().language
    }

    /// 先寫暫存檔再置換，避免寫到一半當機留下半截設定檔。
    ///
    /// [`Self::load_failed_file_kept`] 成立時回 `Err`，不碰任何檔案；訊息是 `settings` 的語言，可以直接顯示給使用者。
    pub fn save(&self, settings: &AppSettings) -> Result<()> {
        if self.load_failed_file_kept() {
            let message = localization::of(settings.language).settings_save_refused_file_kept;
            return Err(CoreError::Io(io::Error::other(message)));
        }

        if let Some(directory) = std::path::absolute(&self.file_path)?.parent() {
            fs::create_dir_all(directory)?;
        }

        let temp_path = self.path_with_suffix(".tmp");
        let json = to_json(&settings.clone().normalized());
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        share_for_reading(&mut options).open(&temp_path)?.write_all(json.as_bytes())?;
        replace_file(&temp_path, &self.file_path)?;
        Ok(())
    }

    fn read(&self) -> Result<Option<AppSettings>> {
        let mut content = Vec::new();
        open_for_reading(&self.file_path)?.read_to_end(&mut content)?;
        from_json(&decode_text(&content), self.time.as_ref())
    }

    /// 連改名都失敗就算了，回落到預設值比擋住啟動重要。
    fn try_backup_broken_file(&self) -> Option<PathBuf> {
        let now = self.time.local_now().civil();
        // 本地時間的 yyyyMMddHHmmss，方便對照。
        let stamp =
            format!("{:04}{:02}{:02}{:02}{:02}{:02}", now.year, now.month, now.day, now.hour, now.minute, now.second);
        let backup_path = self.path_with_suffix(&format!(".broken-{stamp}.bak"));
        replace_file(&self.file_path, &backup_path).ok().map(|()| backup_path)
    }

    fn path_with_suffix(&self, suffix: &str) -> PathBuf {
        let mut path = OsString::from(&self.file_path);
        path.push(suffix);
        path.into()
    }
}

fn is_permission_denied(error: &CoreError) -> bool {
    matches!(error, CoreError::Io(error) if error.kind() == ErrorKind::PermissionDenied)
}

/// `File.ReadAllText` 的開檔方式：別的程式開著寫入時讀不到。那時的內容可能只寫到一半，當成讀不到比當成損毀安全。
fn open_for_reading(path: &Path) -> io::Result<File> {
    share_for_reading(OpenOptions::new().read(true)).open(path)
}

/// 只和其他「讀」的程式共用（`FileShare.Read`）；標準函式庫預設連寫入與刪除都共用。
fn share_for_reading(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        /// Win32 的 `FILE_SHARE_READ`。
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    options
}

/// `File.Move(…, overwrite: true)`。
fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// `File.ReadAllText(path, Encoding.UTF8)`：開頭有 BOM 時照它的編碼（UTF-8、UTF-16、UTF-32），沒有就是 UTF-8。
/// 不合法的位元組換成 U+FFFD，由 JSON 的解析決定能不能用。
fn decode_text(bytes: &[u8]) -> String {
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        // UTF-16 小端的 BOM 是 UTF-32 小端的前半，先看長的。
        [0xFF, 0xFE, 0, 0, rest @ ..] => decode_utf32(rest, u32::from_le_bytes),
        [0, 0, 0xFE, 0xFF, rest @ ..] => decode_utf32(rest, u32::from_be_bytes),
        [0xFF, 0xFE, rest @ ..] => decode_utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => decode_utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// 檔案結尾不足一個字元的位元組是一個 U+FFFD。
fn decode_utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let (units, tail) = bytes.as_chunks();
    char::decode_utf16(units.iter().map(|pair| unit(*pair)))
        .map(|decoded| decoded.unwrap_or(char::REPLACEMENT_CHARACTER))
        .chain((!tail.is_empty()).then_some(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn decode_utf32(bytes: &[u8], unit: fn([u8; 4]) -> u32) -> String {
    let (units, tail) = bytes.as_chunks();
    units
        .iter()
        .map(|four| char::from_u32(unit(*four)).unwrap_or(char::REPLACEMENT_CHARACTER))
        .chain((!tail.is_empty()).then_some(char::REPLACEMENT_CHARACTER))
        .collect()
}
