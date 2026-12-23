//! 不開視窗，把每個視窗畫成 PNG：`cargo run -p iigy-app --example shots -- <資料夾> [名稱的開頭…]`。
//!
//! 圖的名稱和 C# 版的參考圖相同。環境變數 `IIGY_REFERENCES` 設成參考圖的資料夾時，另外比較：
//! 印出差多少，並存一張 `<名稱>.compare.png`（參考圖在上、這裡畫的在下）。

#[path = "shots/header.rs"]
mod header;
#[path = "../tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use iigy_app::events::Event;
use iigy_app::ui;
use iigy_app::windows::RepoManagerEvent;
use iigy_core::github::WriteAction;
use iigy_core::localization::write_text::ConfirmTarget;
use iigy_core::localization::{self, AppLanguage, TextTable};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Global, LogicalPosition};
use support::dialogs::{DialogStage, RepoStage, ToastStage};
use support::gallery::Gallery;
use support::picture::Picture;
use support::stage::MainStage;
use support::{data, dialogs, headless, settings_scenes};

type Scene = (&'static str, fn() -> Picture);

const SCENES: &[Scene] = &[
    ("gallery", || Picture::of(&Gallery::shown(820.0, 860.0))),
    ("gallery-menu", || {
        let gallery = Gallery::shown(820.0, 860.0);
        gallery.set_menu_open(true);
        headless::settle();
        headless::press(&gallery, slint::platform::Key::DownArrow);
        Picture::of(&gallery)
    }),
    ("gallery-states", states),
    ("gallery-tip", || {
        let gallery = Gallery::shown(820.0, 860.0);
        headless::hover_on(&gallery, "停用");
        headless::wait(Duration::from_millis(1100));
        Picture::of(&gallery)
    }),
    ("main-1000x640", || main_window(AppLanguage::TraditionalChinese, "docs", 1000.0, 640.0)),
    ("main-1000x640-en", || main_window(AppLanguage::English, "docs", 1000.0, 640.0)),
    ("main-600x400", || main_window(AppLanguage::TraditionalChinese, "docs", 600.0, 400.0)),
    ("main-1200x760", || main_window(AppLanguage::TraditionalChinese, "docs", 1200.0, 760.0)),
    ("main-few", || main_window(AppLanguage::TraditionalChinese, "few", 1000.0, 640.0)),
    ("main-states", || main_window(AppLanguage::TraditionalChinese, "states", 1000.0, 1190.0)),
    ("confirm-rerunfailedjobs", || Picture::of(&confirm(WriteAction::RerunFailedJobs).ui)),
    ("confirm-rerunfailedjobs-en", || {
        Picture::of(&dialogs::confirm(AppLanguage::English, WriteAction::RerunFailedJobs, &dialogs::target()).ui)
    }),
    ("confirm-rerunall", || Picture::of(&confirm(WriteAction::RerunAll).ui)),
    ("confirm-cancel", || Picture::of(&confirm(WriteAction::Cancel).ui)),
    ("confirm-forcecancel", || Picture::of(&confirm(WriteAction::ForceCancel).ui)),
    ("confirm-long", || {
        let target = ConfirmTarget {
            repo_full_name: "octo-org/a-very-long-repository-name-for-layout-testing".to_owned(),
            workflow: "Build and publish container images".to_owned(),
            run_number: 12345,
            attempt: 51,
            branch: Some("feature/very-long-branch-name-for-testing-重新整理".to_owned()),
        };
        Picture::of(&dialogs::confirm(ZH, WriteAction::RerunFailedJobs, &target).ui)
    }),
    ("confirm-hover", || hovered_confirm(WriteAction::RerunAll)),
    ("confirm-danger-hover", || hovered_confirm(WriteAction::Cancel)),
    ("confirm-focused", || focused_confirm(WriteAction::RerunAll)),
    ("confirm-danger-focused", || focused_confirm(WriteAction::Cancel)),
    ("error-short", || Picture::of(&error(|text| text.common_folder_failed.to_owned()).ui)),
    ("error-ok-focused", || {
        let dialog = error(|text| text.common_folder_failed.to_owned());
        headless::press(&dialog.ui, Key::Tab);
        Picture::of(&dialog.ui)
    }),
    ("error-startup", || {
        let path = r"C:\Users\octocat\AppData\Local\IsItGreenYet\cache.db";
        let reason = "SQLite Error 26: 'file is not a database'.";
        Picture::of(&error(|text| localization::format(text.startup_database_failed, &[path, reason])).ui)
    }),
    ("error-rejected", || {
        let message = "權限不足，沒有執行：缺少 Actions write（需要 actions=write）。這個 repo 的寫入已停用。\n\n\
                       GitHub 的訊息：Resource not accessible by personal access token";
        Picture::of(&error(|_| message.to_owned()).ui)
    }),
    ("error-scroll", || {
        let line = |line| format!("第 {line} 行：很長的例外訊息，超過最大高度 320 時在訊息區裡捲動");
        let lines: Vec<String> = (1..=30).map(line).collect();
        let log = r"C:\Users\octocat\AppData\Local\IsItGreenYet\error.log";
        Picture::of(&error(|text| localization::format(text.error_unexpected_with_log, &[log, &lines.join("\n")])).ui)
    }),
    ("notices-top", || notices(720.0, 560.0, ui::ScrollStep::ToTop)),
    ("notices-bottom", || notices(720.0, 560.0, ui::ScrollStep::ToBottom)),
    ("notices-480x360", || notices(480.0, 360.0, ui::ScrollStep::ToTop)),
    ("repos", || repos(ZH, 720.0, 560.0)),
    ("repos-en", || repos(AppLanguage::English, 720.0, 560.0)),
    ("repos-480x360", || repos(ZH, 480.0, 360.0)),
    ("repos-480x360-en", || repos(AppLanguage::English, 480.0, 360.0)),
    ("repos-tall", || repos(ZH, 720.0, 900.0)),
    ("repos-tall-en", || repos(AppLanguage::English, 720.0, 900.0)),
    ("repos-tall-480", || repos(ZH, 480.0, 1000.0)),
    ("repos-tall-480-en", || repos(AppLanguage::English, 480.0, 1000.0)),
    ("repos-539-wide", || repos(ZH, 539.0, 560.0)),
    ("repos-538-compact", || repos(ZH, 538.0, 560.0)),
    ("repos-627-wide-en", || repos(AppLanguage::English, 627.0, 560.0)),
    ("repos-search", || searched_repos("octocat", false)),
    ("repos-search-skipped", || searched_repos("octocat", true)),
    ("repos-no-match", || searched_repos("zzz", true)),
    ("repos-loading", || Picture::of(&RepoStage::new(ZH, || None, 720.0, 560.0).ui)),
    ("repos-empty", || Picture::of(&RepoStage::new(ZH, || Some(data::empty()), 720.0, 560.0).ui)),
    ("repos-row-hover", || {
        changed_repos(|stage| {
            // 列的空白處。
            headless::hover(&stage.ui, 250.0, 200.0);
        })
    }),
    ("repos-row-selected", || {
        changed_repos(|stage| {
            headless::click(&stage.ui, 250.0, 200.0, PointerEventButton::Left);
            headless::hover(&stage.ui, 400.0, 60.0);
        })
    }),
    ("repos-mute-hover", || changed_repos(|stage| headless::hover_on(&stage.ui, MUTE_SAMPLE_APP))),
    ("repos-mute-focused", || {
        changed_repos(|stage| {
            // ✕、搜尋、只看略過、第 1 列與它的「靜音」、第 2 列與它的「靜音」。
            for _ in 0..7 {
                headless::press(&stage.ui, Key::Tab);
            }
        })
    }),
    ("repos-mute-pending", || {
        changed_repos(|stage| {
            headless::click_on(&stage.ui, MUTE_SAMPLE_APP);
            headless::hover(&stage.ui, 400.0, 60.0);
        })
    }),
    ("repos-search-focused", || changed_repos(|stage| headless::click_on(&stage.ui, "搜尋"))),
    ("repos-tooltip-row2", || tooltip("強制納入 octo-org/sample-app")),
    ("repos-tooltip-row6", || tooltip("強制納入 octo-org/docs_site")),
    ("repos-tooltip-row9", || tooltip("強制納入 octocat/muted-repo")),
    ("toast-failure", || toast(ZH, "failure")),
    ("toast-failure-en", || toast(AppLanguage::English, "failure-en")),
    ("toast-success", || toast(ZH, "success")),
    ("toast-neutral", || toast(ZH, "neutral")),
    ("toast-short", || toast(ZH, "short")),
    ("toast-long", || toast(ZH, "long")),
    ("toast-two", || toast(ZH, "two")),
    ("toast-many", || toast(ZH, "many")),
    ("toast-many-en", || toast(AppLanguage::English, "many-en")),
    ("toast-many-success", || toast(ZH, "many-success")),
    ("toast-locked", || toast(ZH, "locked")),
    ("toast-locked-en", || toast(AppLanguage::English, "locked-en")),
    ("toast-update", || toast(ZH, "update")),
    ("toast-update-and-run", || toast(ZH, "update-and-run")),
    ("toast-line-hover", || {
        let stage = ToastStage::new(ZH, || dialogs::toast("many"));
        headless::hover_on(stage.ui(), "成功：octo-org/sample-app · CI #202");
        Picture::of(stage.ui())
    }),
    ("toast-tip", || {
        let stage = ToastStage::new(ZH, || dialogs::toast("long"));
        headless::hover(stage.ui(), 200.0, 50.0);
        headless::wait(Duration::from_millis(1100));
        Picture::of(stage.ui())
    }),
    ("toast-close-hover", || closing_toast(false)),
    ("toast-close-pressed", || closing_toast(true)),
];

const ZH: AppLanguage = AppLanguage::TraditionalChinese;
const MUTE_SAMPLE_APP: &str = "靜音 octo-org/sample-app";

/// 每個控制項一行：一般、滑過、按下、鍵盤焦點、鍵盤焦點又滑過。和參考圖的 `sheet-*` 對照。
fn states() -> Picture {
    /// 報讀名稱，以及按幾次 Tab 會到。
    const CONTROLS: [(&str, usize); 11] = [
        ("視窗置頂", 1),
        ("檢查連線", 5),
        ("儲存", 6),
        ("強制取消", 7),
        ("刪除", 8),
        ("feature/login", 9),
        ("清除篩選", 10),
        ("Repo", 11),
        ("Repo（2）", 12),
        ("只看需要注意", 15),
        ("搜尋", 19),
    ];
    /// 控制項四周各留多少，看得到變粗的框線。
    const MARGIN: f32 = 6.0;
    const CELL: (u32, u32) = (210, 52);
    let cell = |label: &str, tabs: usize, hover: bool, press: bool| {
        let gallery = Gallery::shown(820.0, 860.0);
        for _ in 0..tabs {
            headless::press(&gallery, Key::Tab);
        }
        let element = headless::find(&gallery, label);
        let (corner, (x, y)) = (element.absolute_position(), headless::center(&element));
        if hover {
            headless::hover(&gallery, x, y);
        }
        if press {
            let position = LogicalPosition::new(x, y);
            let button = PointerEventButton::Left;
            gallery.window().dispatch_event(WindowEvent::PointerPressed { position, button });
            headless::settle();
        }
        Picture::of(&gallery).crop((corner.x - MARGIN) as i32, (corner.y - MARGIN) as i32, CELL.0, CELL.1)
    };
    let row = |(label, tabs): (&str, usize)| {
        let cells = [
            cell(label, 0, false, false),
            cell(label, 0, true, false),
            cell(label, 0, true, true),
            cell(label, tabs, false, false),
            cell(label, tabs, true, false),
        ];
        cells.into_iter().reduce(|line, cell| line.beside(&cell)).expect("five cells")
    };
    CONTROLS.into_iter().map(row).reduce(|sheet, row| sheet.above(&row)).expect("some rows")
}

fn main_window(language: AppLanguage, name: &str, width: f32, height: f32) -> Picture {
    let stage = MainStage::with(language, |_| {}, || Some(data::snapshot(name)), width, height);
    Picture::of(stage.ui())
}

fn confirm(action: WriteAction) -> DialogStage<ui::ConfirmDialog> {
    dialogs::confirm(ZH, action, &dialogs::target())
}

fn hovered_confirm(action: WriteAction) -> Picture {
    let dialog = confirm(action);
    let label = dialog.ui.get_confirm_label();
    headless::hover_on(&dialog.ui, &label);
    Picture::of(&dialog.ui)
}

fn focused_confirm(action: WriteAction) -> Picture {
    let dialog = confirm(action);
    headless::press(&dialog.ui, Key::Tab);
    // 焦點框只有 1 px 的按鈕矮一點，對話框跟著矮（同 C# 版）。
    headless::show(&dialog.ui, 480.0, dialog.ui.get_wanted());
    Picture::of(&dialog.ui)
}

fn error(message: impl FnOnce(&'static TextTable) -> String) -> DialogStage<ui::ErrorDialog> {
    dialogs::error(ZH, || message(localization::of(localization::current())))
}

fn notices(width: f32, height: f32, step: ui::ScrollStep) -> Picture {
    let dialog = dialogs::notices(ZH, width, height);
    dialog.ui.invoke_scroll_message(step);
    headless::settle();
    Picture::of(&dialog.ui)
}

fn repos(language: AppLanguage, width: f32, height: f32) -> Picture {
    Picture::of(&RepoStage::new(language, || Some(dialogs::repos()), width, height).ui)
}

fn changed_repos(change: impl FnOnce(&RepoStage)) -> Picture {
    let mut stage = RepoStage::new(ZH, || Some(dialogs::repos()), 720.0, 560.0);
    change(&stage);
    stage.pump();
    Picture::of(&stage.ui)
}

fn searched_repos(text: &str, skipped_only: bool) -> Picture {
    changed_repos(|stage| {
        let send = |event| stage.host.events().send(Event::RepoManager(event));
        send(RepoManagerEvent::SearchEdited(text.to_owned()));
        ui::RepoManagerData::get(&stage.ui).set_search_text(text.into());
        if skipped_only {
            send(RepoManagerEvent::SkippedOnlyToggled);
        }
    })
}

fn tooltip(label: &str) -> Picture {
    let stage = RepoStage::new(ZH, || Some(dialogs::repos()), 720.0, 560.0);
    headless::hover_on(&stage.ui, label);
    headless::wait(Duration::from_millis(1100));
    Picture::of(&stage.ui)
}

fn toast(language: AppLanguage, name: &str) -> Picture {
    Picture::of(ToastStage::new(language, || dialogs::toast(name)).ui())
}

fn closing_toast(pressed: bool) -> Picture {
    let stage = ToastStage::new(ZH, || dialogs::toast("two"));
    let (x, y) = headless::center(&headless::find(stage.ui(), "關閉"));
    headless::hover(stage.ui(), x, y);
    if pressed {
        let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Left);
        stage.ui().window().dispatch_event(WindowEvent::PointerPressed { position, button });
        headless::settle();
    }
    Picture::of(stage.ui())
}

fn main() -> std::io::Result<()> {
    let mut arguments = std::env::args().skip(1);
    let folder = PathBuf::from(arguments.next().expect("要存圖的資料夾"));
    let prefixes: Vec<String> = arguments.collect();
    let references = std::env::var_os("IIGY_REFERENCES").map(PathBuf::from);
    std::fs::create_dir_all(&folder)?;
    support::list_shots::draw(&folder, &prefixes, references.as_deref())?;
    for (name, draw) in SCENES.iter().chain(header::SCENES).chain(settings_scenes::SCENES) {
        if !prefixes.is_empty() && !prefixes.iter().any(|prefix| name.starts_with(prefix.as_str())) {
            continue;
        }
        let picture = draw();
        picture.save(&folder.join(format!("{name}.png")))?;
        let compared = references.as_ref().map(|references| compare(&picture, &folder, references, name));
        println!("{name} {}x{} {}", picture.width, picture.height, compared.transpose()?.unwrap_or_default());
    }
    Ok(())
}

fn compare(picture: &Picture, folder: &Path, references: &Path, name: &str) -> std::io::Result<String> {
    let path = references.join(format!("{name}.png"));
    if !path.exists() {
        return Ok("沒有參考圖".to_owned());
    }
    let reference = Picture::open(&path)?;
    reference.above(picture).save(&folder.join(format!("{name}.compare.png")))?;
    if (reference.width, reference.height) != (picture.width, picture.height) {
        return Ok(format!("參考圖是 {}x{}", reference.width, reference.height));
    }
    Ok(format!("差異明顯的像素 {:.2}%", reference.difference(picture)))
}
