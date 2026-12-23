//! 啟動與結束的順序、資料庫與設定檔損毀的處理（App.xaml.cs 裡和 WPF 無關的部分；spec §3.3、§15）。
//!
//! 順序寫在 [`launch`] 與 [`shut_down`]，要碰視窗、系統匣與具名核心物件的地方交給 App 實作的 [`Shell`]。App 的主程式：
//!
//! 1. 最先做：記下啟動時間、目前目錄換成系統資料夾（gh 用裸檔名啟動，Windows 會找目前目錄，不能跑到那裡的 gh.exe）、
//!    問 Windows 的顯示語言、裝上 panic 的處理（`iigy-win` 的 `process_info`）。
//! 2. 建立 [`AppErrors`] 與自己的 [`Shell`]，呼叫 [`launch`]。
//! 3. [`LaunchOutcome::Running`] 時跑訊息迴圈，直到 [`crate::unhandled_error_reporter::ErrorEffect::Quit`]、
//!    `AppLifetime::main_window_closed` 回 `true`，或 Windows 登出、關機。
//! 4. 不管哪一種結果，最後都呼叫 [`shut_down`]。

use std::path::Path;
use std::sync::Arc;

use iigy_core::app_paths::AppPaths;
use iigy_core::data::{DatabaseInitResult, clear_all_pools, database_initializer};
use iigy_core::error::attempt;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::logging::ErrorLog;
use iigy_core::models::AppSettings;
use iigy_core::settings::SettingsService;
use iigy_core::time::{DateTimeOffset, TimeProvider};
use iigy_core::{CoreError, Result};

use crate::app_host::{AppHost, AppHostParts, AppHostPlatform, StartupWarning, StartupWarningKind};
use crate::session_monitor::SESSION_SUBSCRIPTION_FAILED_CONTEXT;
use crate::tray::TRAY_FAILED_CONTEXT;
use crate::unhandled_error_reporter::{AppErrors, ErrorBox};

/// 視窗、對話框與系統匣圖示的名稱。
pub const APP_TITLE: &str = "IsItGreenYet";

/// 看到這個參數就不顯示主視窗，只出現在系統匣（spec §3.3、Q15）；開機自動啟動的登錄檔值帶著它（`iigy-win` 的 `startup_manager`）。
pub const TRAY_ARGUMENT: &str = "--tray";

/// 在監聽執行緒上呼叫的訊號。
pub type Signal = Box<dyn Fn() + Send>;

pub struct Launch {
    pub paths: AppPaths,
    pub time: Arc<dyn TimeProvider>,
    /// 通知的時間界線是程式啟動時間（spec §9.3），在做任何耗時的初始化之前記下來。
    pub started_at_utc: DateTimeOffset,
    /// Windows 的顯示語言，例如 `zh-TW`；第一次執行（沒有 settings.json）用它決定預設語言。
    pub display_culture: Option<String>,
    /// 命令列參數，不含程式自己。
    pub arguments: Vec<String>,
}

#[derive(Debug)]
pub enum SingleInstance {
    /// 第一份。`refresh_signal_error`：建立命令列刷新事件失敗的原因；這時還沒有 error.log，由 [`launch`] 建立之後寫一筆。
    First {
        refresh_signal_error: Option<CoreError>,
    },
    AlreadyRunning,
}

/// App 的 UI 層。啟動的方法依宣告的順序呼叫，任何一個回錯誤或 panic 都會中止啟動（另外註明的除外）。
/// 結束的方法不管啟動到哪一步都會呼叫，還沒建立的東西就不做事；其中一個 panic，其他照樣呼叫。
pub trait Shell {
    // ── 啟動 ──────────────────────────────────────────────────────

    fn acquire_single_instance(&mut self) -> Result<SingleInstance>;

    /// 已經有一份在跑：請它把視窗叫出來（spec §15「重複啟動」）。接著就結束。
    fn signal_existing_instance(&mut self);

    /// 引擎要的平台實作。`time` 是 [`Launch::time`]。
    fn create_platform(&mut self, time: Arc<dyn TimeProvider>) -> Result<AppHostPlatform>;

    /// 建立主視窗並還原位置，還不要顯示。帶 `--tray` 時也一樣建立：系統事件要有視窗才收得到（spec §6.5）。
    fn create_main_window(&mut self, host: &mut AppHost) -> Result<()>;

    /// 加入系統匣圖示，用 `TrayIconController::new` 的樣子。回錯誤時降級成一般視窗（寫 error.log、不跳訊息，spec §12、§15），啟動照常。
    /// 還在重試（登入時工作列可能還沒準備好）時回 `Ok`，重試的次數用完才呼叫 `MainWindow::tray_failed`。
    fn create_tray_icon(&mut self, host: &mut AppHost) -> Result<()>;

    /// 系統匣可不可用（`MainWindow::set_tray_available`）。不可用時 ✕ 直接結束程式，不收到看不到的系統匣（spec §10.1、§12），
    /// [`Self::remove_tray_icon`] 以外不再碰系統匣。
    fn set_tray_available(&mut self, available: bool);

    /// 建立提示視窗，先不顯示。
    fn create_toast(&mut self, host: &mut AppHost) -> Result<()>;

    /// 開始監聽其他行程的啟動通知與命令列的刷新訊號；兩個訊號都可以在監聽執行緒上直接呼叫。
    fn listen_to_other_instances(&mut self, activation: Signal, refresh: Signal) -> Result<()>;

    /// 訂閱鎖定、睡眠、時間改變與網路恢復（`session_monitor`）。失敗時照常輪詢、照常通知，不擋啟動（spec §6.5）：
    /// 鎖定偵測只用來省額度。只有一部分訂閱不到時回 `Ok`，另外回報（`session_monitor` 的 `…_FAILED_CONTEXT`）。
    fn subscribe_system_events(&mut self, host: &mut AppHost) -> Result<()>;

    fn show_main_window(&mut self) -> Result<()>;

    // ── 結束 ──────────────────────────────────────────────────────

    /// 真的關掉還開著的視窗；主視窗照平常關閉一樣先存好位置。
    fn close_windows(&mut self, host: Option<&mut AppHost>);

    /// `ToastWindow::shut_down`，再關掉視窗。
    fn close_toast(&mut self);

    /// 不移除的話圖示會殘留在系統匣，直到滑鼠移過去。
    fn remove_tray_icon(&mut self);

    fn unsubscribe_system_events(&mut self) -> Result<()>;

    fn release_single_instance(&mut self);

    /// 系統訊息框：只有「確定」、錯誤圖示、沒有 owner，關掉才返回。
    fn show_system_message_box(&mut self, message: &str);
}

#[derive(Debug)]
pub enum LaunchOutcome {
    /// 啟動完成，進入訊息迴圈。
    Running,
    /// 已經有一份在跑，也通知它了：安靜地結束。
    AlreadyRunning,
    /// 啟動失敗：顯示這個錯誤（關掉後交回 `AppErrors::closed`），然後結束。不收掉的話會變成沒有視窗的行程。
    Failed(ErrorBox),
}

pub struct Launched {
    /// 失敗時也可能已經建立，結束時一樣交給 [`shut_down`]。
    pub host: Option<AppHost>,
    pub outcome: LaunchOutcome,
}

/// 啟動：單一實例 → 資料夾 → error.log → cache.db → settings.json → [`AppHost`] → 主視窗 → 系統匣 → 提示 → 監聽 → 系統事件 → 引擎。
///
/// 介面語言一開始先從 settings.json 只讀出語言（不改動檔案），建立資料夾、開啟資料庫失敗的訊息也用設定的語言。
pub fn launch(shell: &mut impl Shell, launch: Launch, errors: &mut AppErrors) -> Launched {
    let refresh_signal_error = match attempt(|| shell.acquire_single_instance()) {
        Ok(SingleInstance::First { refresh_signal_error }) => refresh_signal_error,
        Ok(SingleInstance::AlreadyRunning) => {
            shell.signal_existing_instance();
            return Launched { host: None, outcome: LaunchOutcome::AlreadyRunning };
        }
        // 名稱被別種核心物件佔用等。還沒有 error.log，原因只在訊息裡。
        Err(error) => return failed(None, errors.unexpected_message(&error), errors),
    };

    let mut settings_store = SettingsService::new(
        launch.paths.settings_path(),
        launch.time.clone(),
        AppLanguage::from_display_culture(launch.display_culture.as_deref()),
    );
    apply_language(settings_store.peek_language());
    if let Err(error) = launch.paths.ensure_created(localization::current()) {
        // %LOCALAPPDATA% 不可寫：訊息已經含路徑（spec §15）。
        return failed(None, error.to_string(), errors);
    }

    let error_log =
        Arc::new(ErrorLog::new(launch.paths.root_directory(), errors.redactor().clone(), launch.time.clone()));
    errors.set_error_log(error_log.clone());
    if let Some(error) = refresh_signal_error {
        error_log.write("建立命令列刷新事件失敗，這次執行不支援 --refresh", &error);
    }

    let database_path = launch.paths.cache_db_path();
    let database = match attempt(|| database_initializer::ensure(&database_path, launch.time.as_ref())) {
        Ok(database) => database,
        Err(error) => {
            error_log.write("快取資料庫初始化失敗", &error);
            let template = localization::of(localization::current()).startup_database_failed;
            return failed(None, errors.message_about(template, &database_path, &error), errors);
        }
    };

    let mut host = None;
    let started = attempt(|| {
        let start_in_tray = has_tray_argument(&launch.arguments);
        let settings = load_settings(&mut settings_store, &launch.paths, &error_log)?;
        let parts = AppHostParts {
            startup_warning: startup_warning(&database, &settings_store, &error_log),
            paths: launch.paths.clone(),
            settings_store,
            settings,
            error_log: error_log.clone(),
            redactor: errors.redactor().clone(),
            started_at_utc: launch.started_at_utc,
        };
        let platform = shell.create_platform(launch.time.clone())?;
        let host = host.insert(AppHost::new(parts, platform)?);
        start_shell(shell, host, start_in_tray)
    });
    match started {
        Ok(()) => Launched { host, outcome: LaunchOutcome::Running },
        Err(error) => {
            error_log.write("啟動失敗", &error);
            let template = localization::of(localization::current()).startup_failed;
            let message = errors.message_about(template, &launch.paths.error_log_path(), &error);
            failed(host, message, errors)
        }
    }
}

/// 啟動失敗時主視窗一定還沒顯示。
fn failed(host: Option<AppHost>, message: String, errors: &mut AppErrors) -> Launched {
    Launched { host, outcome: LaunchOutcome::Failed(errors.show(message, false)) }
}

fn start_shell(shell: &mut impl Shell, host: &mut AppHost, start_in_tray: bool) -> Result<()> {
    shell.create_main_window(host)?;

    let tray_available = match shell.create_tray_icon(host) {
        Ok(()) => true,
        Err(error) => {
            // 系統匣不可用（例如沒有 Explorer）：降級為一般視窗，關閉即結束。
            host.error_log().write(TRAY_FAILED_CONTEXT, &error);
            false
        }
    };
    shell.set_tray_available(tray_available);

    shell.create_toast(host)?;
    shell.listen_to_other_instances(Box::new(host.activation_signal()), Box::new(host.refresh_signal()))?;

    if let Err(error) = attempt(|| shell.subscribe_system_events(host)) {
        host.report_background_error(SESSION_SUBSCRIPTION_FAILED_CONTEXT, &error);
    }

    // 系統匣不可用時 --tray 也照樣顯示視窗，否則程式會在背景跑、卻沒有任何地方叫得出來。
    if !start_in_tray || !tray_available {
        shell.show_main_window()?;
    }

    host.start();
    Ok(())
}

/// 結束。C# 版的 `OnExit`，加上 WPF 在它之前先關掉所有視窗。
///
/// 先停掉引擎的事件，再收掉提示與系統匣；引擎收尾最多等 5 秒（`AppHost::shut_down`），之後才放開單一實例：
/// 太早放開的話，馬上重新啟動的那一份會和還在收尾的引擎同時寫資料庫。
pub fn shut_down(shell: &mut impl Shell, mut host: Option<AppHost>, errors: &AppErrors) {
    let error_log = errors.error_log();
    let step = |context: &str, work: &mut dyn FnMut() -> Result<()>| {
        // 其中一步出錯，後面的照樣要做：引擎的收尾（寫回還沒寫的選擇、標示已經結束）不能被跳過。
        if let Err(error) = attempt(work)
            && let Some(error_log) = error_log
        {
            error_log.write(context, &error);
        }
    };

    step("關閉視窗失敗", &mut || {
        shell.close_windows(host.as_mut());
        Ok(())
    });
    if let Some(host) = &host {
        host.stop_events();
    }
    step("關閉提示視窗失敗", &mut || {
        shell.close_toast();
        Ok(())
    });
    step("移除系統匣圖示失敗", &mut || {
        shell.remove_tray_icon();
        Ok(())
    });
    step("取消訂閱系統事件失敗", &mut || shell.unsubscribe_system_events());

    match host {
        Some(mut host) => host.shut_down(),
        // 啟動到一半就失敗，只有資料庫的初始化用過連線。
        None => clear_all_pools(),
    }

    step("放開單一實例失敗", &mut || {
        shell.release_single_instance();
        Ok(())
    });

    // 無法復原的錯誤：視窗、系統匣都收掉、單一實例也放開之後才通知，使用者看完就能重新開啟。
    if let Some(message) = errors.exit_notice() {
        shell.show_system_message_box(&message);
    }
}

/// 換成 `language`，回傳有沒有改變；改變時 App 要重算所有程式算出來的文字（主視窗、系統匣、開著的提示與對話框）。
/// 只在 UI 執行緒呼叫。
pub fn apply_language(language: AppLanguage) -> bool {
    let changed = localization::current() != language;
    localization::set_current(language);
    changed
}

/// 有沒有 [`TRAY_ARGUMENT`]，不分大小寫；其他參數忽略。
pub fn has_tray_argument(arguments: &[String]) -> bool {
    arguments.iter().any(|argument| argument.eq_ignore_ascii_case(TRAY_ARGUMENT))
}

fn load_settings(settings_store: &mut SettingsService, paths: &AppPaths, error_log: &ErrorLog) -> Result<AppSettings> {
    let first_run = !paths.settings_path().is_file();
    let settings = settings_store.load()?;

    // 建立任何視窗之前套用設定的語言（和先前只讀出的語言相同時沒有改變）。
    apply_language(settings.language);
    if !first_run {
        return Ok(settings);
    }

    // 第一次執行就把預設值寫出來，使用者才找得到 settings.json。
    // 只在檔案原本不存在時寫：損毀但改名失敗時檔案還在，不能拿預設值蓋掉它。
    match settings_store.save(&settings) {
        // 寫不出來不影響這次執行，之後儲存設定時會再試。
        Err(error @ CoreError::Io(_)) => {
            error_log.write("建立設定檔失敗", &error);
            Ok(settings)
        }
        saved => saved.map(|()| settings),
    }
}

/// 資料庫與設定檔都損毀時，只保留比較嚴重的資料庫那則（spec §10.2 依嚴重度只顯示最重要的一則）。
fn startup_warning(
    database: &DatabaseInitResult,
    settings_store: &SettingsService,
    error_log: &ErrorLog,
) -> Option<StartupWarning> {
    // 橫幅只留一則，error.log 不管最後顯示哪一則都要寫。
    if let Some(error) = settings_store.last_load_error() {
        let context = if settings_store.load_failed_file_kept() {
            "讀不到設定檔，這次用預設值、不會寫回，重新啟動即可"
        } else {
            // 權限連改名都拒絕：重新啟動也一樣，所以不拒絕寫入、沒有橫幅。
            "沒有權限讀取設定檔，也改不了名，這次用預設值，之後儲存時會覆蓋它"
        };
        error_log.write(context, error);
    }

    let kind = if database.recovered_from_corruption {
        StartupWarningKind::DatabaseRebuilt { backup_name: database.backup_path.as_deref().and_then(file_name) }
    } else if settings_store.last_recovery_backup_path().is_some() {
        StartupWarningKind::SettingsRecovered
    } else if settings_store.load_failed_file_kept() {
        StartupWarningKind::SettingsLoadFailed
    } else {
        return None;
    };
    Some(StartupWarning::new(kind))
}

fn file_name(path: &Path) -> Option<String> {
    path.file_name().map(|name| name.to_string_lossy().into_owned())
}
