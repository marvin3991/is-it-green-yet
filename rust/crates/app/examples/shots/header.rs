//! 主視窗清單以外的部分：標題列、橫幅、篩選列與它們的下拉、空狀態、訊息條。
//!
//! 用真的 `App` 畫：打開下拉、勾選、搜尋都是滑鼠與鍵盤做的，和參考圖的「在資料組之上的改變」相同。

use std::time::Duration;

use iigy_app::ui;
use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::engine::{BannerInfo, BannerKind, LoadingProgress, MonitorSnapshot};
use iigy_core::localization::AppLanguage;
use iigy_core::models::{AppSettings, FilterPreferences, RefreshMode};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Global, LogicalPosition};

use super::Scene;
use super::support::app_stage::AppStage;
use super::support::picture::Picture;
use super::support::{data, headless};

const ZH: AppLanguage = AppLanguage::TraditionalChinese;
const EN: AppLanguage = AppLanguage::English;
const NORMAL: (f32, f32) = (1000.0, 640.0);
const SMALLEST: (f32, f32) = (600.0, 400.0);

pub const SCENES: &[Scene] = &[
    ("main-600x400-en", || docs(EN, SMALLEST, |_| {})),
    ("main-1200x760-en", || docs(EN, (1200.0, 760.0), |_| {})),
    ("main-1000x640-inactive", || {
        docs(ZH, NORMAL, |stage| {
            stage.ui().window().dispatch_event(WindowEvent::WindowActiveChanged(false));
            ui::Chrome::get(&stage.ui()).set_active(false);
        })
    }),
    ("main-maximized", || {
        docs(ZH, (2560.0, 1392.0), |stage| {
            ui::Chrome::get(&stage.ui()).set_maximized(true);
        })
    }),
    ("main-pinned", || {
        window(ZH, |settings| settings.always_on_top = true, || Some(data::snapshot("docs")), NORMAL, |_| {})
    }),
    ("main-paused", || {
        let paused = || Some(MonitorSnapshot { refresh_mode: RefreshMode::Paused, ..data::snapshot("docs") });
        window(ZH, |settings| settings.refresh_mode = RefreshMode::Paused, paused, NORMAL, |_| {})
    }),
    // ── 標題列的按鈕 ──
    ("main-titlebar-pin-hover", || title_bar(|stage| headless::hover_on(&stage.ui(), "視窗置頂"))),
    ("main-titlebar-pin-pressed", || title_bar(|stage| hold(stage, "視窗置頂"))),
    ("main-titlebar-pin-focused", || title_bar(|stage| tab(stage, 1))),
    ("main-titlebar-repomanager-hover", || title_bar(|stage| headless::hover_on(&stage.ui(), "repo 管理"))),
    ("main-titlebar-settings-hover", || title_bar(|stage| headless::hover_on(&stage.ui(), "設定"))),
    ("main-titlebar-close-hover", || title_bar(|stage| headless::hover_on(&stage.ui(), "收到系統匣"))),
    ("main-titlebar-close-pressed", || title_bar(|stage| hold(stage, "收到系統匣"))),
    ("main-titlebar-close-focused", || title_bar(|stage| tab(stage, 4))),
    // ── 橫幅 ──
    ("main-banner-unauthorized", || banner(ZH, NORMAL, BannerKind::Unauthorized, UNAUTHORIZED)),
    ("main-banner-primary-limit", || banner(ZH, NORMAL, BannerKind::PrimaryLimit, "主額度用完，預計 01:45 恢復。")),
    ("main-banner-secondary-limit", || {
        let text = "持續被限流（第 5 次），程式預定 01:38 再試；GitHub 沒有提供恢復時間。";
        banner(ZH, NORMAL, BannerKind::SecondaryLimit, text)
    }),
    ("main-banner-offline", || banner(ZH, NORMAL, BannerKind::Offline, OFFLINE)),
    ("main-banner-server-errors", || {
        banner(ZH, NORMAL, BannerKind::ServerErrors, "GitHub 回應異常 · 最後更新 01:07:33")
    }),
    ("main-banner-version-error", || {
        banner(ZH, NORMAL, BannerKind::VersionError, "GitHub API 版本已經停止支援，請更新程式。")
    }),
    ("main-banner-deprecated", || {
        banner(ZH, NORMAL, BannerKind::Deprecated, "GitHub API 版本即將停止支援，請留意程式更新。")
    }),
    ("main-banner-database-recovered", || banner(ZH, NORMAL, BannerKind::DatabaseRecovered, DATABASE_RECOVERED)),
    ("main-banner-settings-recovered", || {
        banner(ZH, NORMAL, BannerKind::SettingsRecovered, "設定檔損毀，已改名保留並回復成預設值。")
    }),
    ("main-banner-settings-load-failed", || {
        let text = "讀不到設定檔（可能被其他程式佔用）：這次用預設值，不會寫回，原本的設定還在。重新啟動 IsItGreenYet 即可；\
                    還是一樣的話，先關掉佔用檔案的程式。";
        banner(ZH, NORMAL, BannerKind::SettingsRecovered, text)
    }),
    ("main-banner-unexpected-error", || {
        banner(ZH, NORMAL, BannerKind::UnexpectedError, "發生未預期的錯誤，已記錄到 error.log。")
    }),
    ("main-banner-unauthorized-600x400", || banner(ZH, SMALLEST, BannerKind::Unauthorized, UNAUTHORIZED)),
    ("main-banner-offline-600x400", || banner(ZH, SMALLEST, BannerKind::Offline, OFFLINE)),
    ("main-banner-database-recovered-600x400", || {
        banner(ZH, SMALLEST, BannerKind::DatabaseRecovered, DATABASE_RECOVERED)
    }),
    ("main-banner-unauthorized-en", || {
        let text = "Not signed in to GitHub. Run gh auth login in a terminal, or paste a PAT in Settings.";
        banner(EN, NORMAL, BannerKind::Unauthorized, text)
    }),
    ("main-banner-database-recovered-en", || {
        let text = "The cache database couldn't be read, so it was renamed to cache.db.corrupt-20261029-011530.bak and \
                    rebuilt. Repo mute and force-include settings were lost; set them again in Repo manager.";
        banner(EN, NORMAL, BannerKind::DatabaseRecovered, text)
    }),
    // ── 訊息條 ──
    ("main-snackbar", || message(NORMAL, "已靜音 octo-org/sample-app，可到 repo 管理取消。")),
    ("main-snackbar-600x400", || {
        let text = "已靜音 octo-org/a-very-long-repository-name-for-layout-testing，可到 repo 管理取消。 \
                    缺少權限，沒有送出。到設定頁按「檢查連線」可以重新檢查。";
        message(SMALLEST, text)
    }),
    // ── 空狀態 ──
    ("main-empty-loading", || window(ZH, |_| {}, || None, NORMAL, |_| {})),
    ("main-empty-loading-progress", || {
        empty(ZH, NORMAL, || MonitorSnapshot { loading: LoadingProgress { completed: 3, total: 12 }, ..data::empty() })
    }),
    ("main-empty-not-logged-in", || empty(ZH, NORMAL, not_logged_in)),
    ("main-empty-not-logged-in-environment", || {
        empty(ZH, NORMAL, || MonitorSnapshot { token_source: TokenSource::GhEnvironment, ..not_logged_in() })
    }),
    ("main-empty-offline", || empty(ZH, NORMAL, || MonitorSnapshot { offline: true, ..data::empty() })),
    ("main-empty-no-data-hint", || empty(ZH, NORMAL, data::empty)),
    ("main-empty-no-data", || {
        let loading = LoadingProgress { completed: 2, total: 2 };
        empty(ZH, NORMAL, || MonitorSnapshot { rows: Default::default(), loading, ..data::snapshot("docs") })
    }),
    ("main-empty-filtered-out", || docs(ZH, NORMAL, |stage| search(stage, "zzz"))),
    ("main-empty-not-logged-in-600x400", || empty(ZH, SMALLEST, not_logged_in)),
    ("main-empty-not-logged-in-en", || empty(EN, NORMAL, not_logged_in)),
    // ── 搜尋與篩選 ──
    ("main-search", || {
        docs(ZH, NORMAL, |stage| {
            search(stage, "build");
            // 焦點移走：按一下標題列的空白處不會，所以用 Tab。
            tab(stage, 1);
            unfocus(stage);
        })
    }),
    ("main-search-focused", || docs(ZH, NORMAL, |stage| search(stage, "build"))),
    ("main-search-selected", || {
        docs(ZH, NORMAL, |stage| {
            search(stage, "build 重新");
            stage.ui().invoke_select_in_search(2, 9);
        })
    }),
    ("main-search-empty-focused", || docs(ZH, NORMAL, |stage| stage.ui().invoke_focus_search())),
    ("main-filters-active", || filters_active(NORMAL)),
    ("main-filters-active-600x400", || filters_active(SMALLEST)),
    ("main-filters-disabled", || window(ZH, |_| {}, || None, NORMAL, |_| {})),
    // ── 下拉 ──
    ("menu-filter-repo", || dropdown("Repo")),
    ("menu-filter-workflow", || dropdown("Workflow")),
    ("menu-filter-event", || dropdown("Event")),
    ("menu-filter-status", || dropdown("Status")),
    ("menu-filter-branch", || dropdown("Branch")),
    ("menu-filter-actor", || dropdown("Actor")),
    ("menu-filter-status-checked", || status_checked(|stage| headless::hover_on(&stage.ui(), "等待核准"))),
    ("menu-filter-status-keyboard", || {
        status_checked(|stage| {
            headless::press(&stage.ui(), Key::DownArrow);
            headless::press(&stage.ui(), Key::DownArrow);
        })
    }),
    ("menu-filter-branch-many", || many_branches(|_| {})),
    ("menu-filter-branch-many-end", || {
        many_branches(|stage| {
            let position = LogicalPosition::new(500.0, 300.0);
            let (delta_x, delta_y) = (0.0, -5000.0);
            stage.ui().window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x, delta_y });
        })
    }),
    ("menu-refresh", || docs(ZH, NORMAL, |stage| click(stage, "自動更新：自動"))),
    ("menu-refresh-hover", || {
        docs(ZH, NORMAL, |stage| {
            click(stage, "自動更新：自動");
            headless::hover_on(&stage.ui(), "1 分");
        })
    }),
    ("menu-filter-status-en", || docs(EN, NORMAL, |stage| click(stage, "Status"))),
    ("menu-refresh-en", || docs(EN, NORMAL, |stage| click(stage, "Auto-refresh: Auto"))),
    // ── 輸入框的右鍵選單，用鍵盤打開 ──
    ("menu-edit-empty", || {
        docs(ZH, NORMAL, |stage| {
            stage.ui().invoke_focus_search();
            headless::press(&stage.ui(), Key::Menu);
        })
    }),
    ("menu-edit-selected", || {
        docs(ZH, NORMAL, |stage| {
            search(stage, "build");
            headless::press_with(&stage.ui(), &[Key::Control], 'a');
            headless::press(&stage.ui(), Key::Menu);
        })
    }),
    // ── 滑鼠停留提示 ──
    ("tooltip-pin", || tip("視窗置頂")),
    ("tooltip-close", || tip("收到系統匣")),
    ("tooltip-summary", || {
        tip("11 筆執行 · 2 進行中 · 1 失敗 · 最後更新 01:22:49 · API 剩餘 4870/5000 · 2 個 repo 無法更新")
    }),
];

const UNAUTHORIZED: &str = "尚未登入 GitHub。請在終端機執行 gh auth login，或到設定貼上 PAT。";
const OFFLINE: &str = "離線 · 最後更新 01:07:33";
const DATABASE_RECOVERED: &str = "快取資料庫無法讀取，已改名保留為 cache.db.corrupt-20261029-011530.bak 並重建；repo 的\
                                  靜音與強制納入設定已遺失，請到 repo 管理重新設定。";

fn window(
    language: AppLanguage,
    settings: fn(&mut AppSettings),
    snapshot: fn() -> Option<MonitorSnapshot>,
    (width, height): (f32, f32),
    act: impl FnOnce(&AppStage),
) -> Picture {
    let stage = AppStage::showing(language, settings, snapshot, width, height);
    act(&stage);
    stage.settle();
    Picture::of(&stage.ui())
}

fn docs(language: AppLanguage, size: (f32, f32), act: impl FnOnce(&AppStage)) -> Picture {
    window(language, |_| {}, || Some(data::snapshot("docs")), size, act)
}

fn title_bar(act: impl FnOnce(&AppStage)) -> Picture {
    window(ZH, |_| {}, || Some(data::snapshot("few")), SMALLEST, act)
}

fn banner(language: AppLanguage, size: (f32, f32), kind: BannerKind, text: &str) -> Picture {
    docs(language, size, |stage| {
        let banner = BannerInfo { kind, text: text.to_owned(), until: None, notice_id: 0 };
        stage.publish(MonitorSnapshot { banner: Some(banner), ..data::snapshot("docs") });
    })
}

fn message(size: (f32, f32), text: &str) -> Picture {
    docs(ZH, size, |stage| {
        stage.with(|app| app.ui.main.as_mut().expect("the main window").logic.show_message(text));
    })
}

fn empty(language: AppLanguage, size: (f32, f32), snapshot: impl FnOnce() -> MonitorSnapshot) -> Picture {
    window(language, |_| {}, || None, size, |stage| stage.publish(snapshot()))
}

fn not_logged_in() -> MonitorSnapshot {
    MonitorSnapshot { auth: AuthStatus::Unauthorized, ..data::empty() }
}

fn dropdown(label: &str) -> Picture {
    docs(ZH, NORMAL, |stage| click(stage, label))
}

fn status_checked(act: impl FnOnce(&AppStage)) -> Picture {
    let checked = |settings: &mut AppSettings| {
        settings.filters.statuses = ["InProgress", "Success", "Failure"].map(str::to_owned).to_vec();
    };
    window(
        ZH,
        checked,
        || Some(data::snapshot("docs")),
        NORMAL,
        |stage| {
            click(stage, "Status（3）");
            act(stage);
        },
    )
}

fn many_branches(act: impl FnOnce(&AppStage)) -> Picture {
    window(
        ZH,
        |_| {},
        || Some(data::snapshot("many")),
        NORMAL,
        |stage| {
            click(stage, "Branch");
            act(stage);
        },
    )
}

fn filters_active(size: (f32, f32)) -> Picture {
    let filters = |settings: &mut AppSettings| {
        let owned = |values: &[&str]| values.iter().map(|value| (*value).to_owned()).collect();
        settings.filters = FilterPreferences {
            repos: owned(&["octo-org/sample-app"]),
            statuses: owned(&["InProgress", "Failure", "Unknown"]),
            actors: owned(&["alice", "hubot"]),
            attention_only: true,
            ..FilterPreferences::default()
        };
    };
    window(ZH, filters, || Some(data::snapshot("docs")), size, |_| {})
}

fn tip(label: &str) -> Picture {
    docs(ZH, NORMAL, |stage| {
        headless::hover_on(&stage.ui(), label);
        headless::wait(Duration::from_millis(1100));
    })
}

fn click(stage: &AppStage, label: &str) {
    headless::click_on(&stage.ui(), label);
    stage.settle();
}

/// 按住滑鼠左鍵不放。
fn hold(stage: &AppStage, label: &str) {
    let ui = stage.ui();
    let (x, y) = headless::center(&headless::find(&ui, label));
    headless::hover(&ui, x, y);
    let position = LogicalPosition::new(x, y);
    ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
}

fn tab(stage: &AppStage, times: usize) {
    for _ in 0..times {
        headless::press(&stage.ui(), Key::Tab);
    }
}

fn unfocus(stage: &AppStage) {
    stage.ui().invoke_take_focus();
}

fn search(stage: &AppStage, text: &str) {
    stage.ui().invoke_focus_search();
    for character in text.chars() {
        headless::press(&stage.ui(), character);
        stage.settle();
    }
}
