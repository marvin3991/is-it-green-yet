//! 執行中換語言（MainWindow.xaml.cs 的 `ApplySavedSettings` 與 `OnLanguageChanged`）。

use std::sync::Arc;

use iigy_core::localization::{self, AppLanguage};
use iigy_core::models::AppSettings;
use iigy_presenter::app_host::{StartupWarning, StartupWarningKind};
use iigy_presenter::main_window::MainWindow;
use iigy_presenter::window_placement::{MainWindowPlacement, PixelRect, Screens};
use iigy_test_support::ManualClock;

use super::samples::now;

fn main_window(settings: &AppSettings, warning: Option<&StartupWarning>) -> MainWindow {
    let screen = PixelRect { left: 0, top: 0, right: 1920, bottom: 1040 };
    let screens = Screens { primary: screen, all: vec![screen] };
    let (placement, _) = MainWindowPlacement::restore(&settings.window, &screens, 1.0);
    MainWindow::new(settings, warning, placement, ManualClock::new(now()) as Arc<_>)
}

#[test]
fn 設定頁儲存之後立即換成新的語言() {
    let _guard = super::language_guard();
    super::start_in_chinese();
    let mut settings = AppSettings::default();
    let mut main = main_window(&settings, None);
    assert!(!main.apply_saved_settings(&settings), "語言沒變");

    settings.language = AppLanguage::English;
    settings.always_on_top = true;
    assert!(main.apply_saved_settings(&settings));
    assert_eq!(localization::current(), AppLanguage::English);
    let view = main.view(&settings);
    assert!(view.topmost);
    assert_eq!((view.title_bar.pin_label, view.title_bar.close_label), ("Don't keep on top", "Exit"));
    assert_eq!(view.refresh_mode_text, "Auto-refresh: Auto");
    assert_eq!(view.empty_state.expect("empty state").title, "Loading");
    super::start_in_chinese();
}

/// 關掉的啟動提示不會因為換語言又出現。
#[test]
fn 啟動提示跟著語言換而關掉的不再出現() {
    let _guard = super::language_guard();
    super::start_in_chinese();
    let mut settings = AppSettings::default();
    let warning = StartupWarning::new(StartupWarningKind::SettingsRecovered);
    let mut main = main_window(&settings, Some(&warning));
    let chinese = main.view(&settings).banner.expect("banner").text;

    settings.language = AppLanguage::English;
    assert!(main.apply_saved_settings(&settings));
    let banner = main.view(&settings).banner.expect("banner");
    assert_ne!(banner.text, chinese);
    assert_eq!((banner.text, banner.dismiss_label), (warning.banner(AppLanguage::English).text, Some("Close")));

    main.dismiss_banner();
    settings.language = AppLanguage::TraditionalChinese;
    assert!(main.apply_saved_settings(&settings));
    assert_eq!(main.view(&settings).banner, None);
    super::start_in_chinese();
}
