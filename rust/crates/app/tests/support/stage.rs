//! 一個接上真的畫面邏輯的主視窗，沒有引擎在跑：快照由測試給，事件由測試處理。
//!
//! 用的是 App 自己的 `Main`／`MainUi` 的畫面部分，所以圖和真的視窗一樣。對話框與提示用各自模組的建構方法直接畫，
//! 要整個 App 一起跑的看 `tests/real_windows.rs` 與 `examples/demo.rs`。

use std::path::Path;
use std::sync::Arc;

use iigy_app::app_window::Placement;
use iigy_app::events::{Event, Events};
use iigy_app::keys::KeyPress;
use iigy_app::setup::{Outside, Setup};
use iigy_app::ui;
use iigy_app::windows::{MainUi, RunListState};
use iigy_core::auth::{CredentialStore, ProcessResult, ProcessRunner};
use iigy_core::cancel::Cancel;
use iigy_core::engine::MonitorSnapshot;
use iigy_core::http::{HttpTransport, TransportError};
use iigy_core::localization::{self, AppLanguage};
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::models::AppSettings;
use iigy_core::settings::SettingsService;
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::{BoxFuture, Result};
use iigy_presenter::app_host::{AppHost, AppHostParts, AppHostPlatform, StartupEntry};
use iigy_presenter::app_startup::APP_TITLE;
use iigy_presenter::keyboard::Modifiers;
use iigy_presenter::main_window::keyboard::FocusTarget;
use iigy_presenter::main_window::{MainEffect, MainWindow};
use iigy_presenter::window_placement::{MainWindowPlacement, PixelRect, Screens};
use iigy_test_support::{FakeHttp, ManualClock, TempWorkspace};
use iigy_win::InstanceNames;
use slint::platform::Key;
use slint::{Global, SharedString};

use super::{data, headless};

/// 出圖用的版本，同參考圖。
pub const APP_VERSION: &str = "0.4.1+0000000000000000000000000000000000000000";

/// 測試與 demo 用的 PAT 名稱，和正式的不同。
pub const CREDENTIAL_TARGET: &str = "IsItGreenYet-test:github.com";

/// 沒有安裝 gh。
pub struct NoGh;

impl ProcessRunner for NoGh {
    fn run<'a>(
        &'a self,
        _: &'a str,
        _: &'a [&'a str],
        _: &'a std::collections::BTreeSet<&'a str>,
        _: TimeSpan,
        _: &'a Cancel,
    ) -> BoxFuture<'a, Result<ProcessResult>> {
        let result = ProcessResult { started: false, exit_code: -1, standard_output: String::new(), timed_out: false };
        Box::pin(std::future::ready(Ok(result)))
    }
}

/// 沒有存過 PAT；寫入與刪除都當成成功，不留下來。
pub struct NoCredentials;

impl CredentialStore for NoCredentials {
    fn read(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn write(&self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }

    fn delete(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

/// 沒有設定開機啟動；改了也不碰登錄檔。
pub struct NoStartupEntry;

impl StartupEntry for NoStartupEntry {
    fn is_enabled(&self) -> bool {
        false
    }

    fn needs_rewrite(&self) -> bool {
        false
    }

    fn set_enabled(&self, _: bool) -> Result<()> {
        Ok(())
    }
}

/// 整個 App 用的假環境：暫存資料夾、假網路、假的核心物件名稱；不開瀏覽器，也不跳系統訊息框。
///
/// `name` 每個用的地方不同，同時跑的才不會互相當成同一份。
pub fn fake_setup(
    name: &str,
    workspace: &TempWorkspace,
    transport: Arc<dyn HttpTransport>,
    time: Arc<dyn TimeProvider>,
) -> Setup {
    let log = |what: &'static str| move |text: String| println!("[{what}] {text}");
    let (urls, folders, messages) = (log("open url"), log("open folder"), log("message box"));
    Setup {
        paths: workspace.paths().clone(),
        names: InstanceNames::with_suffix(&format!("-{name}-{}", std::process::id())),
        title: APP_TITLE.to_owned(),
        credentials: Arc::new(NoCredentials),
        credential_target: CREDENTIAL_TARGET.to_owned(),
        startup_entry: Arc::new(NoStartupEntry),
        processes: Arc::new(NoGh),
        transport: Box::new(move || Ok(transport.clone())),
        time,
        arguments: Vec::new(),
        display_culture: Some("zh-TW".to_owned()),
        app_version: APP_VERSION.to_owned(),
        outside: Outside {
            open_url: Box::new(move |url| {
                urls(url.to_string());
                Ok(())
            }),
            open_folder: Box::new(move |folder: &Path| {
                folders(folder.display().to_string());
                Ok(())
            }),
            show_message: Box::new(move |title, message| messages(format!("{title}: {message}"))),
            play_error_sound: Box::new(|| {}),
        },
    }
}

/// 沒有引擎在跑的 `AppHost`：沒有網路，時鐘停在 [`data::now`]，時區是台北。
pub struct HostStage {
    pub host: AppHost,
    pub clock: Arc<ManualClock>,
    pub events: Events,
    // 最後才刪資料夾。
    pub workspace: TempWorkspace,
}

impl HostStage {
    /// 語言是整個行程共用的：同一個測試執行檔裡的測試同時跑，要用同一種語言，不然會互相影響。
    pub fn new(language: AppLanguage, change: impl FnOnce(&mut AppSettings)) -> Self {
        headless::install();
        localization::set_current(language);
        let workspace = TempWorkspace::new();
        let clock = ManualClock::with_offset(data::now(), TimeSpan::from_hours(8));
        let redactor = Arc::new(SecretRedactor::new());
        let paths = workspace.paths().clone();
        let mut settings = AppSettings { language, ..AppSettings::default() };
        change(&mut settings);
        let parts = AppHostParts {
            settings_store: SettingsService::new(paths.settings_path(), clock.clone(), language),
            settings,
            error_log: Arc::new(ErrorLog::new(workspace.root(), redactor.clone(), clock.clone())),
            paths,
            redactor,
            started_at_utc: data::now(),
            startup_warning: None,
        };
        let platform = AppHostPlatform {
            transport: FakeHttp::new(|_| Err(TransportError::new("offline"))),
            credentials: Arc::new(NoCredentials),
            credential_target: CREDENTIAL_TARGET.to_owned(),
            processes: Arc::new(NoGh),
            startup_entry: Arc::new(NoStartupEntry),
            time: clock.clone(),
            app_version: APP_VERSION.to_owned(),
            wake_ui: Arc::new(|| {}),
        };
        let host = AppHost::new(parts, platform).expect("a host");
        Self { host, clock, events: Events::unattended(), workspace }
    }
}

/// 清單有幾筆；`get_rows` 只有建立了的那幾列。
pub fn row_count(ui: &ui::MainWindow) -> usize {
    ui::RunListData::get(ui).get_row_count().try_into().expect("a count")
}

/// 主視窗。
pub struct MainStage {
    pub logic: MainWindow,
    pub window: MainUi,
    pub stage: HostStage,
}

impl MainStage {
    /// 繁體中文、預設的設定，固定資料 `name`（見 [`data`]）。
    pub fn showing(name: &str, width: f32, height: f32) -> Self {
        Self::with(AppLanguage::TraditionalChinese, |_| {}, || Some(data::snapshot(name)), width, height)
    }

    /// `snapshot` 在換好語言之後才呼叫：快照裡的文字也有語言。
    pub fn with(
        language: AppLanguage,
        settings: impl FnOnce(&mut AppSettings),
        snapshot: impl FnOnce() -> Option<MonitorSnapshot>,
        width: f32,
        height: f32,
    ) -> Self {
        Self::build(language, settings, snapshot, None, width, height)
    }

    /// 從系統匣再打開的視窗：清單回到 `list` 記下的樣子。
    pub fn reopened(
        language: AppLanguage,
        list: &RunListState,
        snapshot: MonitorSnapshot,
        width: f32,
        height: f32,
    ) -> Self {
        Self::build(language, |_| {}, || Some(snapshot), Some(list), width, height)
    }

    fn build(
        language: AppLanguage,
        settings: impl FnOnce(&mut AppSettings),
        snapshot: impl FnOnce() -> Option<MonitorSnapshot>,
        list: Option<&RunListState>,
        width: f32,
        height: f32,
    ) -> Self {
        let stage = HostStage::new(language, settings);
        let screen = PixelRect { left: 0, top: 0, right: 2560, bottom: 1392 };
        let screens = Screens { primary: screen, all: vec![screen] };
        let (placement, _) = MainWindowPlacement::restore(&stage.host.settings().window, &screens, 1.0);
        let mut logic = MainWindow::new(stage.host.settings(), None, placement, stage.host.time().clone());
        logic.set_tray_available(true);
        logic.set_visible(&stage.host, true);
        if let Some(snapshot) = snapshot() {
            logic.on_snapshot(&stage.host, Arc::new(snapshot));
        }
        let window = MainUi::new(&stage.events, Placement::CenterOfScreen, APP_TITLE).expect("a window");
        if let Some(list) = list {
            window.list.restore(window.window.ui(), list);
        }
        let mut main = Self { logic, window, stage };
        main.refresh();
        headless::show(main.ui(), width, height);
        // 第一次排版的大小決定要隱藏哪些欄位。
        let effects = main.pump();
        assert!(effects.is_empty(), "{effects:?}");
        main
    }

    /// 處理清單送來的事件，直到沒有新的為止；回傳畫面邏輯要 App 做的事。其他地方的事件丟掉。
    pub fn pump(&mut self) -> Vec<MainEffect> {
        let mut effects = Vec::new();
        loop {
            headless::settle();
            let events = self.stage.events.take();
            if events.is_empty() {
                return effects;
            }
            for event in events {
                if let Event::RunList(event) = event {
                    effects.extend(self.window.list.handle(event, &mut self.logic, &self.stage.host));
                }
                self.window.refresh(&self.logic.view(self.stage.host.settings()));
            }
        }
    }

    /// 按一個鍵，同真的視窗：先問畫面邏輯，它不要的才交給有焦點的元件。
    pub fn press(&mut self, modifiers: &[Key], key: Key) -> Vec<MainEffect> {
        let held = Modifiers {
            control: modifiers.contains(&Key::Control),
            shift: modifiers.contains(&Key::Shift),
            alt: modifiers.contains(&Key::Alt),
            windows: false,
        };
        let press = KeyPress::new(&SharedString::from(key), held);
        let focus = self.window.list.focus_target(self.ui()).unwrap_or(FocusTarget::Other);
        let outcome = self.logic.key_down(&mut self.stage.host, press.key, press.modifiers, focus);
        let mut effects: Vec<MainEffect> = outcome.effect.into_iter().collect();
        if outcome.handled {
            self.refresh();
        } else {
            headless::press_with(self.ui(), modifiers, key);
        }
        effects.extend(self.pump());
        effects
    }

    pub fn ui(&self) -> &ui::MainWindow {
        self.window.window.ui()
    }

    /// 同 App 每件事之後做的：重讀 `view()`，只設變了的部分。
    pub fn refresh(&mut self) {
        self.window.refresh(&self.logic.view(self.stage.host.settings()));
        headless::settle();
    }
}
