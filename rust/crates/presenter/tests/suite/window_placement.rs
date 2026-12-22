//! WindowPlacement.cs 與 MainWindow.xaml.cs 的「視窗位置」（C# 版沒有測試）；spec §10.1、§14.2。
//! 相交與置中的計算另外和 C# 版逐行比對（`golden_window_placement`）。

use iigy_core::models::WindowPlacement;
use iigy_presenter::window_placement::{
    DipRect, MainWindowPlacement, PixelRect, ScreenEdge, Screens, WindowState, maximized_bounds,
};

const fn pixels(left: i32, top: i32, right: i32, bottom: i32) -> PixelRect {
    PixelRect { left, top, right, bottom }
}

const PRIMARY: PixelRect = pixels(0, 0, 1920, 1032);
const SECOND: PixelRect = pixels(-1920, 200, 0, 1232);

fn screens() -> Screens {
    Screens { primary: PRIMARY, all: vec![SECOND, PRIMARY] }
}

fn saved(left: f64, top: f64, width: f64, height: f64, maximized: bool) -> WindowPlacement {
    WindowPlacement { left: Some(left), top: Some(top), width, height, maximized }
}

fn dips(left: f64, top: f64, width: f64, height: f64) -> DipRect {
    DipRect { left, top, width, height }
}

#[test]
fn 還原儲存的位置() {
    let (_, bounds) = MainWindowPlacement::restore(&saved(-1500.0, 300.0, 900.0, 600.0, false), &screens(), 1.0);

    assert_eq!(bounds, dips(-1500.0, 300.0, 900.0, 600.0));
    assert_eq!(bounds.to_pixels(1.0), pixels(-1500, 300, -600, 900));
}

#[test]
fn 從沒存過時在主螢幕置中() {
    let (_, bounds) = MainWindowPlacement::restore(&WindowPlacement::default(), &screens(), 1.0);
    assert_eq!(bounds, dips(460.0, 196.0, 1000.0, 640.0));

    // 只有其中一個座標也不算。
    let half = WindowPlacement { left: Some(5.0), ..WindowPlacement::default() };
    assert_eq!(MainWindowPlacement::restore(&half, &screens(), 1.0).1, bounds);
}

#[test]
fn 螢幕拔掉之後改到主螢幕置中_大小照舊() {
    let only_primary = Screens { primary: PRIMARY, all: vec![PRIMARY] };

    let (_, bounds) = MainWindowPlacement::restore(&saved(-1500.0, 300.0, 900.0, 600.0, false), &only_primary, 1.0);

    assert_eq!(bounds, dips(510.0, 216.0, 900.0, 600.0));
}

#[test]
fn 只碰到邊不算相交() {
    // 右緣剛好在工作區左緣。
    let touching = saved(-600.0, 0.0, 600.0, 400.0, false);
    let only_primary = Screens { primary: PRIMARY, all: vec![PRIMARY] };
    assert_eq!(MainWindowPlacement::restore(&touching, &only_primary, 1.0).1.left, 660.0);

    let one_pixel_in = saved(-599.0, 0.0, 600.0, 400.0, false);
    assert_eq!(MainWindowPlacement::restore(&one_pixel_in, &only_primary, 1.0).1.left, -599.0);
}

#[test]
fn 儲存的大小小於下限時用下限() {
    let (_, bounds) = MainWindowPlacement::restore(&saved(10.0, 10.0, 100.0, 50.0, false), &screens(), 1.0);

    assert_eq!(bounds, dips(10.0, 10.0, 600.0, 400.0));
}

#[test]
fn 存的是系統DPI的邏輯單位_像素要換算() {
    // 150%：邏輯單位 1200 是像素 1800，還在主螢幕裡。
    let (_, bounds) = MainWindowPlacement::restore(&saved(1200.0, 100.0, 800.0, 500.0, false), &screens(), 1.5);
    assert_eq!(bounds.to_pixels(1.5), pixels(1800, 150, 3000, 900));

    // 1300 是像素 1950，已經在螢幕外。
    let (_, bounds) = MainWindowPlacement::restore(&saved(1300.0, 100.0, 800.0, 500.0, false), &screens(), 1.5);
    assert_eq!(bounds.to_pixels(1.5), pixels(360, 141, 1560, 891));
}

#[test]
fn 存回去再還原是同一個像素位置() {
    for scale in [1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.25, 3.0] {
        for window in [pixels(-1877, 333, -613, 1171), pixels(1, 1, 1921, 1033), pixels(7, 13, 2000, 1500)] {
            let bounds = window.to_dips(scale);
            assert_eq!(bounds.to_pixels(scale), window, "{scale}");
        }
    }
}

#[test]
fn 最大化要等視窗建好才切() {
    let (mut placement, bounds) =
        MainWindowPlacement::restore(&saved(-1500.0, 300.0, 900.0, 600.0, true), &screens(), 1.0);

    // 先在副螢幕的一般位置建立，最大化才會發生在副螢幕。
    assert_eq!(bounds.left, -1500.0);
    assert!(placement.window_created());
    assert!(!placement.window_created());

    let (mut normal, _) = MainWindowPlacement::restore(&WindowPlacement::default(), &screens(), 1.0);
    assert!(!normal.window_created());
}

#[test]
fn 最小化中結束_記得原本是最大化() {
    let (mut placement, _) = MainWindowPlacement::restore(&WindowPlacement::default(), &screens(), 1.0);
    let normal = Some(dips(10.0, 20.0, 900.0, 600.0));
    let maximized = |placement: &MainWindowPlacement, state| placement.save(state, normal).unwrap().maximized;

    assert!(!maximized(&placement, WindowState::Minimized));
    assert_eq!(placement.state_before_minimized(), WindowState::Normal);

    placement.state_changed(WindowState::Maximized);
    placement.state_changed(WindowState::Minimized);
    assert!(maximized(&placement, WindowState::Minimized));
    assert_eq!(placement.state_before_minimized(), WindowState::Maximized);

    assert!(maximized(&placement, WindowState::Maximized));
    assert!(!maximized(&placement, WindowState::Normal));
    placement.state_changed(WindowState::Normal);
    assert!(!maximized(&placement, WindowState::Minimized));
}

#[test]
fn 存的是一般狀態的位置_從沒顯示過就不覆蓋() {
    let (placement, _) = MainWindowPlacement::restore(&WindowPlacement::default(), &screens(), 1.0);

    assert_eq!(placement.save(WindowState::Normal, None), None);
    assert_eq!(placement.save(WindowState::Normal, Some(dips(f64::NAN, 0.0, 900.0, 600.0))), None);
    assert_eq!(placement.save(WindowState::Normal, Some(dips(0.0, 0.0, f64::INFINITY, 600.0))), None);
    assert_eq!(
        placement.save(WindowState::Maximized, Some(dips(-5.5, 7.25, 100.0, 5000.0))),
        Some(saved(-5.5, 7.25, 600.0, 5000.0, true))
    );
}

#[test]
fn DPI問不到時當成百分之百() {
    for scale in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(pixels(10, 20, 30, 50).to_dips(scale), dips(10.0, 20.0, 20.0, 30.0));
        assert_eq!(dips(10.0, 20.0, 20.0, 30.0).to_pixels(scale), pixels(10, 20, 30, 50));
    }
}

#[test]
fn 最大化不蓋住工作列() {
    // 副螢幕：範圍相對於它自己的左上角。
    let monitor = pixels(-1920, 200, 0, 1280);
    let work = pixels(-1920, 200, 0, 1232);

    assert_eq!(maximized_bounds(monitor, work, |_| false), pixels(0, 0, 1920, 1032));
    // 一般的工作列已經從工作區扣掉：那一邊沒有貼齊，不管回答什麼都不處理。
    assert_eq!(maximized_bounds(monitor, work, |edge| edge == ScreenEdge::Bottom), pixels(0, 0, 1920, 1032));
}

#[test]
fn 自動隱藏的工作列那一邊留兩個像素() {
    let monitor = pixels(-1920, 200, 0, 1280);
    for (edge, expected) in [
        (ScreenEdge::Left, pixels(2, 0, 1920, 1080)),
        (ScreenEdge::Top, pixels(0, 2, 1920, 1080)),
        (ScreenEdge::Right, pixels(0, 0, 1918, 1080)),
        (ScreenEdge::Bottom, pixels(0, 0, 1920, 1078)),
    ] {
        assert_eq!(maximized_bounds(monitor, monitor, |asked| asked == edge), expected, "{edge:?}");
    }
    assert_eq!(maximized_bounds(monitor, monitor, |_| true), pixels(2, 2, 1918, 1078));
}
