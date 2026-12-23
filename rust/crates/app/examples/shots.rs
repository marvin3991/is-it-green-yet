//! 不開視窗，把每個視窗畫成 PNG：`cargo run -p iigy-app --example shots -- <資料夾> [名稱的開頭…]`。
//!
//! 圖的名稱和 C# 版的參考圖相同。環境變數 `IIGY_REFERENCES` 設成參考圖的資料夾時，另外比較：
//! 印出差多少，並存一張 `<名稱>.compare.png`（參考圖在上、這裡畫的在下）。

#[path = "../tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use iigy_app::app_window::Placement;
use iigy_app::ui;
use iigy_app::windows::{Confirm, ErrorWindow, Notices};
use iigy_core::github::WriteAction;
use iigy_core::localization::write_text::{self, ConfirmTarget};
use iigy_core::localization::{self, AppLanguage};
use iigy_presenter::dialogs::{ConfirmDialogView, ErrorDialogView, NoticesDialogView};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};
use support::gallery::Gallery;
use support::picture::Picture;
use support::stage::{HostStage, MainStage};
use support::{data, headless};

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
    ("confirm-rerunfailedjobs", || confirm(WriteAction::RerunFailedJobs)),
    ("confirm-rerunall", || confirm(WriteAction::RerunAll)),
    ("confirm-cancel", || confirm(WriteAction::Cancel)),
    ("confirm-forcecancel", || confirm(WriteAction::ForceCancel)),
    ("error-short", || error("無法開啟資料夾，詳細內容已記錄到 error.log。")),
    ("error-rejected", || {
        error(
            "權限不足，沒有執行：缺少 Actions write（需要 actions=write）。這個 repo 的寫入已停用。\n\n\
             GitHub 的訊息：Resource not accessible by personal access token",
        )
    }),
    ("error-scroll", || error(&"很長的訊息，一行接著一行。\n".repeat(60))),
    ("notices-top", || notices(720.0, 560.0, ui::ScrollStep::ToTop)),
    ("notices-bottom", || notices(720.0, 560.0, ui::ScrollStep::ToBottom)),
    ("notices-480x360", || notices(480.0, 360.0, ui::ScrollStep::ToTop)),
];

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

/// 參考圖用的那一筆。
fn confirm(action: WriteAction) -> Picture {
    let stage = HostStage::new(AppLanguage::TraditionalChinese, |_| {});
    let target = ConfirmTarget {
        repo_full_name: "octo-org/sample-app".to_owned(),
        workflow: "CI".to_owned(),
        run_number: 128,
        attempt: 2,
        branch: Some("feature/login".to_owned()),
    };
    let view = ConfirmDialogView::new(&write_text::confirm(action, &target, localization::current()));
    let dialog = Confirm::new(&stage.events, Placement::CenterOfScreen, view).expect("a dialog");
    content_sized(dialog.window.ui(), ui::ConfirmDialog::get_wanted)
}

fn error(message: &str) -> Picture {
    let stage = HostStage::new(AppLanguage::TraditionalChinese, |_| {});
    let view = ErrorDialogView::new("IsItGreenYet", message);
    let dialog = ErrorWindow::new(&stage.events, Placement::CenterOfScreen, view).expect("a dialog");
    content_sized(dialog.window.ui(), ui::ErrorDialog::get_wanted)
}

fn notices(width: f32, height: f32, step: ui::ScrollStep) -> Picture {
    let stage = HostStage::new(AppLanguage::TraditionalChinese, |_| {});
    let dialog = Notices::new(&stage.events, Placement::CenterOfScreen, NoticesDialogView::new()).expect("a dialog");
    let ui = dialog.window.ui();
    headless::show(ui, width, height);
    ui.invoke_scroll_message(step);
    headless::settle();
    Picture::of(ui)
}

/// 高度由內容決定的對話框。
fn content_sized<C: ComponentHandle>(window: &C, height: fn(&C) -> f32) -> Picture {
    const WIDTH: f32 = 480.0;
    headless::show(window, WIDTH, height(window));
    headless::show(window, WIDTH, height(window));
    Picture::of(window)
}

fn main() -> std::io::Result<()> {
    let mut arguments = std::env::args().skip(1);
    let folder = PathBuf::from(arguments.next().expect("要存圖的資料夾"));
    let prefixes: Vec<String> = arguments.collect();
    let references = std::env::var_os("IIGY_REFERENCES").map(PathBuf::from);
    std::fs::create_dir_all(&folder)?;
    support::list_shots::draw(&folder, &prefixes, references.as_deref())?;
    for (name, draw) in SCENES {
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
