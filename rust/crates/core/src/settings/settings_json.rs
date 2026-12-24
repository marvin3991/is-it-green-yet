//! settings.json 的內容與 [`AppSettings`] 互轉（SettingsJsonConverters.cs 與 SettingsService 的 `JsonSerializerOptions`）。
//!
//! 讀的時候很寬鬆：鍵不分大小寫、重複的鍵取最後一個、不認得的鍵跳過、接受註解與結尾逗號。
//! 寫的時候 22 個欄位都寫、順序固定，沒有值的寫成 `null`。

use crate::Result;
use crate::json::{JsonReader, JsonWriter, WriteJson, parse_iso_8601};
use crate::localization::AppLanguage;
use crate::models::{AppSettings, AuthMode, FilterPreferences, RefreshMode, WindowPlacement};
use crate::time::{DateTimeOffset, TimeProvider, TimeSpan};

// ── 列舉欄位的字串值（spec §14.2）─────────────────────────────────────

const REFRESH_MODES: [(RefreshMode, &str); 5] = [
    (RefreshMode::Auto, "auto"),
    (RefreshMode::Seconds30, "30s"),
    (RefreshMode::Minute1, "1m"),
    (RefreshMode::Minutes5, "5m"),
    (RefreshMode::Paused, "paused"),
];

const AUTH_MODES: [(AuthMode, &str); 2] = [(AuthMode::GhCli, "ghCli"), (AuthMode::Pat, "pat")];

/// 介面語言：不認得的值（例如 `zh-TW`、`EN`）回落到繁體中文，同沒有這個欄位的既有使用者。
const LANGUAGES: [(AppLanguage, &str); 2] = [
    (AppLanguage::TraditionalChinese, AppLanguage::TRADITIONAL_CHINESE_CODE),
    (AppLanguage::English, AppLanguage::ENGLISH_CODE),
];

/// 讀到不認得的值（拼錯、大小寫不同、數字、null、物件或陣列）一律回落到預設值、不當成錯誤：
/// 一個欄位寫錯，不該讓整份設定被當成損毀而全部回到預設。
fn read_known<T: Copy + Default>(reader: &mut JsonReader, known: &[(T, &str)]) -> Result<T> {
    if !reader.is_string()? {
        // 物件或陣列要整個跳過，後面的欄位才讀得到。
        reader.skip()?;
        return Ok(T::default());
    }
    let text = reader.string()?;
    Ok(known.iter().find(|(_, json)| *json == text).map_or_else(T::default, |(value, _)| *value))
}

/// 列舉值在設定檔裡的寫法。
struct Known<'a, T>(T, &'a [(T, &'static str)]);

impl<T: PartialEq> WriteJson for Known<'_, T> {
    fn write_json(&self, writer: &mut JsonWriter) {
        let (_, json) = self.1.iter().find(|(value, _)| *value == self.0).expect("every value has a JSON text");
        json.write_json(writer);
    }
}

// ── 讀 ────────────────────────────────────────────────────────────

/// 還沒有正規化的設定；內容是 JSON 的 `null` 時是 `None`。
/// `time` 只用來解讀沒有寫時差的時間（當成本地時間，同 .NET）。
pub fn from_json(text: &str, time: &dyn TimeProvider) -> Result<Option<AppSettings>> {
    let mut reader = JsonReader::lenient(text);
    let settings = reader.nullable(|reader| read_settings(reader, time))?;
    reader.end()?;
    Ok(settings)
}

fn read_settings(reader: &mut JsonReader, time: &dyn TimeProvider) -> Result<AppSettings> {
    let mut settings = AppSettings::default();
    reader.object(|reader, name| {
        match name.to_ascii_lowercase().as_str() {
            "authmode" => settings.auth_mode = read_known(reader, &AUTH_MODES)?,
            "ignoreghtokenenv" => settings.ignore_gh_token_env = reader.bool()?,
            "includeforks" => settings.include_forks = reader.bool()?,
            "includecollaboratorrepos" => settings.include_collaborator_repos = reader.bool()?,
            "refreshmode" => settings.refresh_mode = read_known(reader, &REFRESH_MODES)?,
            "previousrefreshmode" => settings.previous_refresh_mode = read_known(reader, &REFRESH_MODES)?,
            "notifytrackedfailure" => settings.notify_tracked_failure = reader.bool()?,
            "notifymyrunsuccess" => settings.notify_my_run_success = reader.bool()?,
            "notifywatchedrundone" => settings.notify_watched_run_done = reader.bool()?,
            "failuretoastseconds" => settings.failure_toast_seconds = reader.i32()?,
            "successtoastseconds" => settings.success_toast_seconds = reader.i32()?,
            "logtaillines" => settings.log_tail_lines = reader.i32()?,
            "alwaysontop" => settings.always_on_top = reader.bool()?,
            "runatstartup" => settings.run_at_startup = reader.bool()?,
            "minimizetotray" => settings.minimize_to_tray = reader.bool()?,
            "allowwriteactions" => settings.allow_write_actions = reader.bool()?,
            "checkforupdates" => settings.check_for_updates = reader.bool()?,
            "lastupdatecheckutc" => {
                settings.last_update_check_utc = reader.nullable(|reader| read_time(reader, time))?;
            }
            "lastnotifiedversion" => settings.last_notified_version = reader.nullable(JsonReader::string)?,
            "language" => settings.language = read_known(reader, &LANGUAGES)?,
            // 寫成 null 時用預設的物件。
            "window" => settings.window = reader.nullable(read_window)?.unwrap_or_default(),
            "filters" => settings.filters = reader.nullable(read_filters)?.unwrap_or_default(),
            _ => reader.skip()?,
        }
        Ok(())
    })?;
    Ok(settings)
}

fn read_window(reader: &mut JsonReader) -> Result<WindowPlacement> {
    let mut window = WindowPlacement::default();
    reader.object(|reader, name| {
        match name.to_ascii_lowercase().as_str() {
            "left" => window.left = reader.nullable(JsonReader::f64)?,
            "top" => window.top = reader.nullable(JsonReader::f64)?,
            "width" => window.width = reader.f64()?,
            "height" => window.height = reader.f64()?,
            "maximized" => window.maximized = reader.bool()?,
            _ => reader.skip()?,
        }
        Ok(())
    })?;
    Ok(window)
}

fn read_filters(reader: &mut JsonReader) -> Result<FilterPreferences> {
    let mut filters = FilterPreferences::default();
    reader.object(|reader, name| {
        match name.to_ascii_lowercase().as_str() {
            "repos" => filters.repos = read_values(reader)?,
            "workflows" => filters.workflows = read_values(reader)?,
            "events" => filters.events = read_values(reader)?,
            "statuses" => filters.statuses = read_values(reader)?,
            "branches" => filters.branches = read_values(reader)?,
            "actors" => filters.actors = read_values(reader)?,
            "attentiononly" => filters.attention_only = reader.bool()?,
            _ => reader.skip()?,
        }
        Ok(())
    })?;
    Ok(filters)
}

/// 清單本身或其中的項目是 null 時略過，和正規化的結果相同。
fn read_values(reader: &mut JsonReader) -> Result<Vec<String>> {
    let mut values = Vec::new();
    reader.nullable(|reader| {
        reader.array(|reader| {
            values.extend(reader.nullable(JsonReader::string)?);
            Ok(())
        })
    })?;
    Ok(values)
}

fn read_time(reader: &mut JsonReader, time: &dyn TimeProvider) -> Result<DateTimeOffset> {
    let text = reader.string()?;
    parse_iso_8601(&text)
        .and_then(|(local, offset)| {
            let offset = offset.unwrap_or_else(|| offset_of_local_time(local, time));
            Some(local.checked_add(-offset)?.to_offset(offset))
        })
        .ok_or_else(|| reader.error())
}

/// `local` 是本地的年月日時分秒（以 UTC 表示）。時鐘往回調的重複時間、往前跳而不存在的時間都用標準時間，同 .NET。
fn offset_of_local_time(local: DateTimeOffset, time: &dyn TimeProvider) -> TimeSpan {
    /// 往前後各看一天，一定跨過這一刻附近的調整。
    const AROUND: TimeSpan = TimeSpan::from_days(1);
    let near = |delta| time.local_offset(local.checked_add(delta).unwrap_or(local));
    let (before, after) = (near(-AROUND), near(AROUND));
    let fits = |offset: TimeSpan| local.checked_add(-offset).is_some_and(|at| time.local_offset(at) == offset);
    match (fits(before), fits(after)) {
        (true, false) => before,
        (false, true) => after,
        // 標準時間的時差比日光節約時間小。
        _ => before.min(after),
    }
}

// ── 寫 ────────────────────────────────────────────────────────────

/// `settings` 裡的數字必須是有限數；先呼叫 `normalized()`。
pub fn to_json(settings: &AppSettings) -> String {
    JsonWriter::settings(settings)
}

impl WriteJson for AppSettings {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.object(|writer| {
            writer.field("authMode", &Known(self.auth_mode, &AUTH_MODES));
            writer.field("ignoreGhTokenEnv", &self.ignore_gh_token_env);
            writer.field("includeForks", &self.include_forks);
            writer.field("includeCollaboratorRepos", &self.include_collaborator_repos);
            writer.field("refreshMode", &Known(self.refresh_mode, &REFRESH_MODES));
            writer.field("previousRefreshMode", &Known(self.previous_refresh_mode, &REFRESH_MODES));
            writer.field("notifyTrackedFailure", &self.notify_tracked_failure);
            writer.field("notifyMyRunSuccess", &self.notify_my_run_success);
            writer.field("notifyWatchedRunDone", &self.notify_watched_run_done);
            writer.field("failureToastSeconds", &self.failure_toast_seconds);
            writer.field("successToastSeconds", &self.success_toast_seconds);
            writer.field("logTailLines", &self.log_tail_lines);
            writer.field("alwaysOnTop", &self.always_on_top);
            writer.field("runAtStartup", &self.run_at_startup);
            writer.field("minimizeToTray", &self.minimize_to_tray);
            writer.field("allowWriteActions", &self.allow_write_actions);
            writer.field("checkForUpdates", &self.check_for_updates);
            writer.field("lastUpdateCheckUtc", &self.last_update_check_utc);
            writer.field("lastNotifiedVersion", &self.last_notified_version);
            writer.field("language", &Known(self.language, &LANGUAGES));
            writer.field("window", &self.window);
            writer.field("filters", &self.filters);
        });
    }
}

impl WriteJson for WindowPlacement {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.object(|writer| {
            writer.field("left", &self.left);
            writer.field("top", &self.top);
            writer.field("width", &self.width);
            writer.field("height", &self.height);
            writer.field("maximized", &self.maximized);
        });
    }
}

impl WriteJson for FilterPreferences {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.object(|writer| {
            writer.field("repos", &self.repos);
            writer.field("workflows", &self.workflows);
            writer.field("events", &self.events);
            writer.field("statuses", &self.statuses);
            writer.field("branches", &self.branches);
            writer.field("actors", &self.actors);
            writer.field("attentionOnly", &self.attention_only);
        });
    }
}
