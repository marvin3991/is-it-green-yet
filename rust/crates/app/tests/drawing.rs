//! 畫出來的圖：字夠不夠亮、行高與基線、每個視窗的大小與顏色。
//!
//! CI 的 Windows 字型不一定和開發用的電腦相同，所以不和存好的圖比，只看位置與顏色；少了字型的項目會說明並跳過。

#[path = "support/mod.rs"]
mod support;

use iigy_app::app_window::Placement;
use iigy_app::ui;
use iigy_app::windows::{Confirm, ErrorWindow, Notices};
use iigy_core::github::WriteAction;
use iigy_core::localization::write_text::{self, ConfirmTarget};
use iigy_core::localization::{self, AppLanguage};
use iigy_core::tuning;
use iigy_presenter::dialogs::{ConfirmDialogView, ErrorDialogView, NoticesDialogView};
use slint::ComponentHandle;
use support::headless;
use support::picture::{Picture, luminance};
use support::stage::{HostStage, MainStage};

const CHINESE: &str = "Microsoft JhengHei UI";
const LATIN: &str = "Consolas";

/// 少了 `family` 時說明並回 `true`。
fn is_missing(family: &str) -> bool {
    let missing = !headless::has_font(family);
    if missing {
        println!("這台電腦沒有 {family}，跳過");
    }
    missing
}

slint::slint! {
    #[edition = "1.19"]
    import { Look } from "ui/theme.slint";
    export component Line inherits Window {
        in property <string> text;
        in property <string> family: Look.font-family;
        in property <length> size: Look.font-body;
        out property <length> line-height: label.preferred-height;
        out property <length> line-width: label.preferred-width;
        background: #000000;
        label := Text {
            x: 0; y: 0;
            text: root.text;
            color: #ffffff;
            font-family: root.family;
            font-size: root.size;
        }
    }
}

fn line(text: &str, family: &str, size: f32) -> Line {
    headless::install();
    let window = Line::new().unwrap();
    window.set_text(text.into());
    window.set_family(family.into());
    window.set_size(size);
    headless::show(&window, 200.0, 60.0);
    window
}

/// 提示（hinting）不見時，中文的筆畫會變淡：`[patch.crates-io]` 沒套用時 cargo 只會警告，靠這個測試發現。
#[test]
fn 中文字的筆畫夠亮() {
    headless::install();
    if is_missing(CHINESE) {
        return;
    }
    /// 筆畫看起來是實心的，而不是灰的。
    const BRIGHT: f64 = 170.0;
    let window = line("更新說明文件", "Consolas", 14.0);
    let (width, height) = (window.get_line_width() as u32, window.get_line_height() as u32);
    let bright = Picture::of(&window).area(0, 0, width, height).filter(|pixel| luminance(*pixel) > BRIGHT).count();
    let percent = 100.0 * bright as f64 / f64::from(width * height);
    println!("夠亮的像素 {percent:.1}%");
    assert!(percent > MINIMUM_BRIGHT, "{percent:.1}%：字型提示沒有開");
}

/// 有提示與沒提示的中間（兩個數字都是在同一台電腦上量的，見 [`中文字的筆畫夠亮`]）。
const MINIMUM_BRIGHT: f64 = 12.0;

/// 第一列有顏色的像素與最後一列；用來看字的上下位置。
fn rows_with_ink(window: &Line) -> (u32, u32) {
    let picture = Picture::of(window);
    let has_ink = |y: &u32| picture.area(0, *y, picture.width, 1).any(|pixel| luminance(pixel) > 60.0);
    let rows: Vec<u32> = (0..picture.height).filter(has_ink).collect();
    (*rows.first().unwrap(), *rows.last().unwrap())
}

/// WPF 的行高與基線一律看 Consolas，後備字型不會把它撐高（src/fonts.rs）。
#[test]
fn 中英文的行高一樣_基線也一樣() {
    headless::install();
    if is_missing(LATIN) || is_missing(CHINESE) {
        return;
    }
    // 字級與 WPF 量出來的基線（參考圖的座標：文字框上緣到基線）。
    for (size, baseline) in [(12.0, 11), (14.0, 13)] {
        let latin = line("H", LATIN, size);
        let mixed = line("H 更新", LATIN, size);
        assert_eq!(latin.get_line_height(), mixed.get_line_height(), "{size}");
        // Slint 把文字自己的高度往上取整。
        assert_eq!(latin.get_line_height(), (size * 1.1709_f32).ceil(), "{size}");
        // 大寫字母剛好站在基線上。
        assert_eq!(rows_with_ink(&latin).1 + 1, baseline, "{size}");
    }
    let paragraph = line("H\nH\nH", "Consolas Paragraph", 14.0);
    assert_eq!(paragraph.get_line_height(), 3.0 * 17.0);
}

/// commit 的標題常有這些字。Consolas 與微軟正黑體都沒有，要再往後找；找不到時 Slint 畫成空白，連方框都沒有。
#[test]
fn 符號與罕用的漢字畫得出來() {
    headless::install();
    let cases = [("Segoe UI Symbol", "✓✗✔⇒➜➡❯▶⬆⚠♻𝕏"), ("MingLiU-ExtB", "𠮷")];
    for (family, characters) in cases {
        if is_missing(family) {
            continue;
        }
        for character in characters.chars() {
            let window = line(&character.to_string(), LATIN, 14.0);
            let (width, height) = (window.get_line_width() as u32, window.get_line_height() as u32);
            let drawn = Picture::of(&window).area(0, 0, width, height).any(|pixel| luminance(pixel) > 0.0);
            assert!(drawn, "{character}（U+{:04X}）是空白", u32::from(character));
        }
    }
}

fn close_to(pixel: [u8; 3], expected: [u8; 3]) -> bool {
    /// 四捨五入與半透明疊色的誤差。
    const TOLERANCE: u8 = 2;
    pixel.iter().zip(expected).all(|(value, expected)| value.abs_diff(expected) <= TOLERANCE)
}

const WINDOW: [u8; 3] = [0x12, 0x17, 0x1C];
const SURFACE: [u8; 3] = [0x1A, 0x22, 0x29];
const DANGER: [u8; 3] = [0xFF, 0x7B, 0x79];

/// 座標與顏色取自 C# 版畫的 main-1000x640。
#[test]
fn 主視窗的外框與清單() {
    let main = MainStage::showing("docs", 1000.0, 640.0);
    let picture = Picture::of(main.ui());
    assert_eq!((picture.width, picture.height), (1000, 640));
    assert!(close_to(picture.at(500, 20), SURFACE), "標題列 {:?}", picture.at(500, 20));
    assert!(close_to(picture.at(500, 44), SURFACE) && close_to(picture.at(500, 46), WINDOW), "標題列高 44");
    // 第 1 列（y 120）是失敗：紅色的圓，在左邊同一個位置。
    let icon = picture.area(25, 120, 16, 65).filter(|pixel| close_to(*pixel, DANGER)).count();
    assert!(icon > 20, "{icon}");
    // 捲軸在右邊 969～986。
    let bar = picture.at(978, 130);
    assert!(!close_to(bar, WINDOW), "{bar:?}");
    assert!(close_to(picture.at(960, 130), WINDOW) && close_to(picture.at(988, 130), WINDOW));
}

// ── 對話框與大小 ────────────────────────────────────────────────────────

/// 高度由內容決定的對話框：排好版之後的樣子。
fn sized<C: ComponentHandle>(window: &C, wanted: fn(&C) -> f32) -> (f32, Picture) {
    const WIDTH: f32 = 480.0;
    // 第一次量的時候寬度還沒定，再量一次才是換行之後的高度。
    for _ in 0..2 {
        headless::show(window, WIDTH, wanted(window));
    }
    (wanted(window), Picture::of(window))
}

/// 確認對話框的高度照內容（C# 版：兩行說明 238，三行 255）；訊息真的畫出來、讀得到。
#[test]
fn 確認對話框的高度照內容() {
    let stage = HostStage::new(AppLanguage::TraditionalChinese, |_| {});
    let target = ConfirmTarget {
        repo_full_name: "octo-org/sample-app".to_owned(),
        workflow: "CI".to_owned(),
        run_number: 128,
        attempt: 2,
        branch: Some("feature/login".to_owned()),
    };
    let mut heights = Vec::new();
    for action in [WriteAction::Cancel, WriteAction::RerunAll] {
        let text = write_text::confirm(action, &target, localization::current());
        let dialog = Confirm::new(&stage.events, Placement::CenterOfScreen, ConfirmDialogView::new(&text)).unwrap();
        let ui = dialog.window.ui();
        let (height, picture) = sized(ui, ui::ConfirmDialog::get_wanted);
        heights.push(height);
        // 說明在標題下面，左邊 25 開始；有字才會有亮的像素。
        let ink = picture.area(25, 60, 300, 40).filter(|pixel| luminance(*pixel) > 120.0).count();
        assert!(ink > 200, "{action:?} 的說明沒有畫出來：{ink}");
        assert!(ui.get_cancel_focused(), "焦點一開始在「不要」");
        assert!(!ui.get_message_scrollable());
    }
    if !is_missing(LATIN) && !is_missing(CHINESE) {
        assert_eq!(heights, [238.0, 255.0]);
    }
}

/// 很長的訊息：對話框不會無限長高，改成捲動，鍵盤捲得到最後。
#[test]
fn 訊息太長時捲動() {
    let stage = HostStage::new(AppLanguage::TraditionalChinese, |_| {});
    let long = "一行說明\n".repeat(200);
    let dialog =
        ErrorWindow::new(&stage.events, Placement::CenterOfScreen, ErrorDialogView::new("IsItGreenYet", &long));
    let dialog = dialog.unwrap();
    let ui = dialog.window.ui();
    let (height, before) = sized(ui, ui::ErrorDialog::get_wanted);
    assert!(height < 600.0, "{height}");
    assert!(ui.get_message_scrollable());
    ui.invoke_scroll_message(ui::ScrollStep::LineDown);
    headless::settle();
    let after = Picture::of(ui);
    assert!(before.difference(&after) > 0.0, "捲動之後畫面不同");
    ui.invoke_scroll_message(ui::ScrollStep::ToTop);
    headless::settle();
    assert_eq!(before.difference(&Picture::of(ui)), 0.0, "捲回最上面");
}

#[test]
fn 授權視窗的文字不會蓋到標題列與按鈕() {
    let stage = HostStage::new(AppLanguage::TraditionalChinese, |_| {});
    let dialog = Notices::new(&stage.events, Placement::CenterOfScreen, NoticesDialogView::new()).unwrap();
    let ui = dialog.window.ui();
    headless::show(ui, 720.0, 560.0);
    for step in [ui::ScrollStep::ToTop, ui::ScrollStep::PageDown, ui::ScrollStep::ToBottom] {
        ui.invoke_scroll_message(step);
        headless::settle();
        let picture = Picture::of(ui);
        // 標題列右半邊只有底色（按鈕在 670 之後），下面放按鈕的那一條左邊也只有底色。
        assert!(picture.area(300, 2, 350, 42).all(|pixel| close_to(pixel, SURFACE)), "{step:?}");
        assert!(picture.area(20, 508, 500, 48).all(|pixel| close_to(pixel, WINDOW)), "{step:?}");
        let ink = picture.area(12, 50, 400, 440).filter(|pixel| luminance(*pixel) > 120.0).count();
        assert!(ink > 1000, "{step:?}：{ink}");
    }
}

/// 視窗的大小寫在兩個地方：`tuning`（擺位置與還原用）與 `.slint`（畫面用）。
#[test]
fn 視窗大小和_tuning_一樣() {
    let main = [
        ("min-width", tuning::WINDOW_MIN_WIDTH),
        ("min-height", tuning::WINDOW_MIN_HEIGHT),
        ("preferred-width", tuning::WINDOW_DEFAULT_WIDTH),
        ("preferred-height", tuning::WINDOW_DEFAULT_HEIGHT),
    ];
    let dialog = [
        ("min-width", tuning::DIALOG_MIN_WIDTH),
        ("min-height", tuning::DIALOG_MIN_HEIGHT),
        ("preferred-width", tuning::DIALOG_DEFAULT_WIDTH),
        ("preferred-height", tuning::DIALOG_DEFAULT_HEIGHT),
    ];
    let files = [
        ("main/window.slint", main),
        ("settings.slint", dialog),
        ("repo_manager.slint", dialog),
        // 授權視窗，和另外兩個一樣大。
        ("dialogs.slint", dialog),
    ];
    for (file, sizes) in files {
        let path = format!("{}/ui/{file}", env!("CARGO_MANIFEST_DIR"));
        let source = std::fs::read_to_string(&path).unwrap();
        for (property, length) in sizes {
            let line = format!("    {property}: {length}px;");
            assert!(source.lines().any(|found| found == line), "{file} 沒有「{}」", line.trim());
        }
    }
}
