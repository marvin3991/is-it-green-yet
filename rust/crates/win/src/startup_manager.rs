//! 開機自動啟動（StartupManager.cs，同 SAM 的結構）。寫 HKCU 不需要系統管理員權限，也不會影響電腦上的其他使用者。
//! 值帶 [`TRAY_ARGUMENT`]，開機時只出現在系統匣、不開視窗（Q15）。

use std::os::windows::fs::MetadataExt;
use std::ptr;

use iigy_core::localization::{self, AppLanguage};
use iigy_core::{CoreError, Result};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW,
};

use crate::os_error;
use crate::wide::wide;

/// App 啟動時看到這個參數就不顯示主視窗（spec §3.3、Q15）。
pub const TRAY_ARGUMENT: &str = "--tray";

/// HKCU 底下的位置。
pub const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const VALUE_NAME: &str = "IsItGreenYet";

const QUOTE: char = '"';

/// UNC 路徑（包括 `\\?\` 開頭的）的開頭。
const NETWORK_PATH_PREFIX: &str = r"\\";

/// 開機自啟在登錄檔裡的狀態。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupState {
    /// 沒有值，或值指向的 exe 已經不存在（開機也啟動不了）。
    Disabled,
    /// 新格式：`"<exe 路徑>" --tray`。
    Enabled,
    /// 沒有帶 `--tray` 的舊格式（同 SAM 的寫法）；視為已啟用，下次儲存設定時改寫成新格式（spec §3.3）。
    EnabledLegacyFormat,
}

/// 預設是正式的位置與名稱；測試與並排試用的版本用自己的。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupManager {
    key_path: String,
    value_name: String,
}

impl Default for StartupManager {
    fn default() -> Self {
        Self::new(RUN_KEY_PATH, VALUE_NAME)
    }
}

impl StartupManager {
    /// `key_path` 是 HKCU 底下的路徑。
    pub fn new(key_path: impl Into<String>, value_name: impl Into<String>) -> Self {
        Self { key_path: key_path.into(), value_name: value_name.into() }
    }

    /// 以登錄檔的實際狀態為準，使用者可能在外面手動改過。舊格式也算已啟用；值指向的 exe 已經不存在時算沒啟用，
    /// 所以 exe 搬走之後設定頁不會顯示已勾選。這裡只讀不寫：勾選並儲存才會改寫成目前執行的 exe。
    pub fn is_enabled(&self) -> bool {
        self.get_state() != StartupState::Disabled
    }

    /// 已啟用、但還是沒有參數的舊格式；設定頁儲存時看到這個要呼叫 `set_enabled(true)` 改寫。
    pub fn needs_rewrite(&self) -> bool {
        self.get_state() == StartupState::EnabledLegacyFormat
    }

    pub fn get_state(&self) -> StartupState {
        // 讀不到登錄檔時保守地回報「沒啟用」，不要讓設定畫面開不起來（同 SAM）。
        evaluate(self.read().as_deref())
    }

    /// 寫入登錄檔失敗時回錯誤，訊息（目前的語言）可直接顯示給使用者。
    pub fn set_enabled(&self, enabled: bool) -> Result<()> {
        self.set_enabled_in(enabled, localization::current())
    }

    pub fn set_enabled_in(&self, enabled: bool, language: AppLanguage) -> Result<()> {
        let text = localization::of(language);
        let command = if enabled {
            let executable = std::env::current_exe().ok();
            let executable = executable.as_ref().and_then(|path| path.to_str()).filter(|path| !path.trim().is_empty());
            let Some(executable) = executable else {
                return Err(CoreError::InvalidOperation(text.startup_auto_start_no_path.to_owned()));
            };
            Some(build_command(executable))
        } else {
            None
        };
        self.write(command.as_deref()).map_err(|error| {
            let message = localization::format(text.startup_auto_start_failed, &[&error.to_string()]);
            error.context(message)
        })
    }

    /// 沒有這個值、不是字串或讀不到時是 `None`。
    fn read(&self) -> Option<String> {
        let path = wide(&self.key_path);
        let name = wide(&self.value_name);
        let mut buffer: Vec<u16> = Vec::new();
        loop {
            let mut bytes = u32::try_from(size_of_val(buffer.as_slice())).ok()?;
            let data = if buffer.is_empty() { ptr::null_mut() } else { buffer.as_mut_ptr() };
            // 只要字串；REG_EXPAND_SZ 由系統展開環境變數之後當成字串（同 .NET 的 `GetValue`）。
            // SAFETY: 名稱以 0 結尾；`bytes` 是緩衝區的長度，緩衝區是 null 時只回報需要的長度。
            let result = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    path.as_ptr(),
                    name.as_ptr(),
                    RRF_RT_REG_SZ,
                    ptr::null_mut(),
                    data.cast(),
                    &mut bytes,
                )
            };
            let units = bytes as usize / size_of::<u16>();
            match result {
                ERROR_SUCCESS if !buffer.is_empty() => {
                    // 系統保證以 0 結尾，只去掉那一個。
                    return Some(String::from_utf16_lossy(&buffer[..units.saturating_sub(1).min(buffer.len())]));
                }
                // 第一次只問長度；問完之後值又變長，或展開後比較長，就用新的長度再讀一次。
                ERROR_SUCCESS | ERROR_MORE_DATA => {
                    let needed = units.max(buffer.len() + 1);
                    buffer.clear();
                    buffer.resize(needed, 0);
                }
                _ => return None,
            }
        }
    }

    /// `None` 是刪掉這個值；本來就沒有也算成功。
    fn write(&self, command: Option<&str>) -> Result<()> {
        let key = self.create_key()?;
        let name = wide(&self.value_name);
        let result = match command {
            Some(command) => {
                let data = wide(command);
                let bytes = u32::try_from(size_of_val(data.as_slice())).expect("a command line is short");
                // SAFETY: 名稱以 0 結尾；資料是以 0 結尾的 UTF-16，長度（byte）就是傳進去的長度。
                unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, REG_SZ, data.as_ptr().cast(), bytes) }
            }
            // SAFETY: 名稱以 0 結尾。
            None => match unsafe { RegDeleteValueW(key.0, name.as_ptr()) } {
                ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
                result => result,
            },
        };
        match result {
            ERROR_SUCCESS => Ok(()),
            // 文字同 .NET 的 UnauthorizedAccessException。
            ERROR_ACCESS_DENIED => Err(os(result, "Attempted to perform an unauthorized operation.".to_owned())),
            _ => Err(os_error::from_code(result)),
        }
    }

    /// 開啟機碼，沒有就建立。
    fn create_key(&self) -> Result<Key> {
        let path = wide(&self.key_path);
        let mut key: HKEY = ptr::null_mut();
        // SAFETY: 路徑以 0 結尾；`key` 指向有效的區域變數；其他指標是 null，表示用預設值或不需要。
        let result = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                ptr::null(),
                &mut key,
                ptr::null_mut(),
            )
        };
        match result {
            ERROR_SUCCESS => Ok(Key(key)),
            // 文字同 .NET 的 UnauthorizedAccessException。
            ERROR_ACCESS_DENIED => {
                let message = format!(r"Access to the registry key 'HKEY_CURRENT_USER\{}' is denied.", self.key_path);
                Err(os(result, message))
            }
            _ => Err(os_error::from_code(result)),
        }
    }
}

fn os(code: WIN32_ERROR, message: String) -> CoreError {
    CoreError::Os { code: code.cast_signed(), message }
}

/// 開好的機碼，丟掉時關閉。
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: 來自成功的 RegCreateKeyExW，只關這一次。
        unsafe { RegCloseKey(self.0) };
    }
}

/// 路徑可能含空白，加引號才不會被拆成多個參數（同 SAM）。
pub fn build_command(executable_path: &str) -> String {
    format!("{QUOTE}{executable_path}{QUOTE} {TRAY_ARGUMENT}")
}

/// 登錄檔的值對應的狀態：指向的 exe 已經不存在就是沒啟用，其他照 [`parse`]。
pub fn evaluate(stored: Option<&str>) -> StartupState {
    if points_to_missing_executable(stored) { StartupState::Disabled } else { parse(stored) }
}

/// 有引號、切得出完整路徑，而且那個檔案不存在。沒有引號的舊值切不準（路徑可能含空白），
/// 相對路徑的結果又會跟著目前目錄變，這些都判斷不了，一律回 `false`，維持 [`parse`] 的結果。
/// 網路路徑也不判斷：這裡在 UI 執行緒上跑，連不上時查檔案會卡住畫面（實測 21～42 秒）。
pub fn points_to_missing_executable(stored: Option<&str>) -> bool {
    let Some((path, _)) = stored.and_then(|stored| split_quoted(stored.trim())) else {
        return false;
    };
    is_path_fully_qualified(path) && !path.starts_with(NETWORK_PATH_PREFIX) && !file_exists(path)
}

/// 有值就算已啟用；執行檔之後的參數裡有 [`TRAY_ARGUMENT`] 才是新格式。
/// 沒有引號的舊值無法可靠地切出路徑（路徑可能含空白），整串當成參數來找，找不到就當舊格式改寫。
pub fn parse(stored: Option<&str>) -> StartupState {
    let command = stored.unwrap_or_default().trim();
    if command.is_empty() {
        return StartupState::Disabled;
    }
    let arguments = match split_quoted(command) {
        Some((_, arguments)) => arguments,
        // 有開頭的引號、沒有結尾的：切不出參數。
        None if command.starts_with(QUOTE) => "",
        None => command,
    };
    let has_tray_argument = arguments.split_whitespace().any(|argument| argument.eq_ignore_ascii_case(TRAY_ARGUMENT));
    if has_tray_argument { StartupState::Enabled } else { StartupState::EnabledLegacyFormat }
}

/// 拆成引號裡的路徑與後面的參數；不是引號開頭、或沒有結尾的引號時是 `None`。
fn split_quoted(command: &str) -> Option<(&str, &str)> {
    command.strip_prefix(QUOTE)?.split_once(QUOTE)
}

/// .NET 的 `Path.IsPathFullyQualified`：不會跟著目前目錄或目前磁碟機改變的路徑。
fn is_path_fully_qualified(path: &str) -> bool {
    let is_separator = |byte: u8| matches!(byte, b'\\' | b'/');
    match *path.as_bytes() {
        [first, second, ..] if is_separator(first) => second == b'?' || is_separator(second),
        [drive, b':', third, ..] => is_separator(third) && drive.is_ascii_alphabetic(),
        _ => false,
    }
}

/// .NET 的 `File.Exists`：資料夾不算，結尾是分隔符號也不算；連結看它自己，不看它指到哪裡。
fn file_exists(path: &str) -> bool {
    !path.ends_with(['\\', '/'])
        && std::fs::symlink_metadata(path)
            .is_ok_and(|metadata| metadata.file_attributes() & FILE_ATTRIBUTE_DIRECTORY == 0)
}
