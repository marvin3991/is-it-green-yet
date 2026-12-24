use super::*;

/// 每一邊單獨與一起，以及工作區沒有貼齊螢幕邊緣（那一邊有一般的工作列）時不內縮。
#[test]
fn 自動隱藏的工作列那一邊留空隙() {
    const MONITOR: Rect = Rect { left: -1920, top: 0, right: 0, bottom: 1080 };
    const NONE: AutoHideEdges = AutoHideEdges { left: false, top: false, right: false, bottom: false };
    let taskbar_at_bottom = Rect { bottom: 1032, ..MONITOR };
    let cases = [
        (MONITOR, NONE, MONITOR),
        (MONITOR, AutoHideEdges { left: true, ..NONE }, Rect { left: -1918, ..MONITOR }),
        (MONITOR, AutoHideEdges { top: true, ..NONE }, Rect { top: 2, ..MONITOR }),
        (MONITOR, AutoHideEdges { right: true, ..NONE }, Rect { right: -2, ..MONITOR }),
        (MONITOR, AutoHideEdges { bottom: true, ..NONE }, Rect { bottom: 1078, ..MONITOR }),
        (Rect { left: -1872, ..MONITOR }, AutoHideEdges { left: true, ..NONE }, Rect { left: -1872, ..MONITOR }),
        (Rect { top: 48, ..MONITOR }, AutoHideEdges { top: true, ..NONE }, Rect { top: 48, ..MONITOR }),
        (Rect { right: -48, ..MONITOR }, AutoHideEdges { right: true, ..NONE }, Rect { right: -48, ..MONITOR }),
        (taskbar_at_bottom, NONE, taskbar_at_bottom),
        (taskbar_at_bottom, AutoHideEdges { bottom: true, ..NONE }, taskbar_at_bottom),
        (
            taskbar_at_bottom,
            AutoHideEdges { left: true, top: true, right: true, bottom: true },
            Rect { left: -1918, top: 2, right: -2, bottom: 1032 },
        ),
    ];
    for (work, edges, expected) in cases {
        assert_eq!(reserve_auto_hide_taskbars(MONITOR, work, edges), expected, "{work:?} {edges:?}");
    }
}

#[test]
fn 問不到dpi時當成一倍() {
    for (dpi, scale) in [(0, 1.0), (96, 1.0), (120, 1.25), (144, 1.5), (288, 3.0)] {
        assert_eq!(scale_of(dpi), scale);
    }
}

fn contains(outer: Rect, inner: Rect) -> bool {
    outer.left <= inner.left && outer.top <= inner.top && inner.right <= outer.right && inner.bottom <= outer.bottom
}

/// 這台電腦目前的設定，只檢查彼此一致。
#[test]
fn 螢幕的資訊彼此一致() {
    let monitors = monitors();
    let primary = primary_monitor().expect("主螢幕");
    assert!(primary.is_primary);
    assert_eq!((primary.bounds.left, primary.bounds.top), (0, 0));
    assert_eq!(monitors.iter().filter(|monitor| monitor.is_primary).collect::<Vec<_>>(), [&primary]);
    for monitor in &monitors {
        assert!(monitor.work_area.width() > 0 && monitor.work_area.height() > 0, "{monitor:?}");
        assert!(contains(monitor.bounds, monitor.work_area), "{monitor:?}");
        assert!(contains(monitor.work_area, maximized_area(monitor)), "{monitor:?}");
        assert!(monitor.scale >= 1.0, "{monitor:?}");
        let corner = Point { x: monitor.bounds.left, y: monitor.bounds.top };
        assert_eq!(monitor_at(corner), Some(*monitor));
    }
    // 在所有螢幕外面時是最近的，不是沒有。
    assert!(monitor_at(Point { x: i32::MIN / 2, y: i32::MIN / 2 }).is_some());

    let window = crate::test_desktop::hidden_window();
    assert!(monitor_of_window(window.handle()).is_some());
    assert!(window_scale(window.handle()) >= 1.0);
    let gone = window.handle();
    drop(window);
    assert_eq!(window_scale(gone), 1.0);
}

#[test]
fn 系統設定在合理的範圍() {
    assert!(system_scale() >= 1.0);
    // 100% 縮放是 16，500% 是 80。
    assert!((16..=80).contains(&tray_icon_size()), "{}", tray_icon_size());
    // 控制台可以設 200～900 毫秒，登錄檔可以更長。
    let double_click = double_click_time();
    assert!(double_click > TimeSpan::ZERO && double_click <= TimeSpan::from_millis(5000), "{double_click:?}");
    println!("動畫：{}，系統縮放：{}", animations_enabled(), system_scale());
    // 控制台可以設 0（關掉）到 100 行，或一次一頁。
    let wheel = wheel_scroll_lines();
    assert!(wheel.is_none_or(|lines| lines <= 100), "{wheel:?}");
}

/// 使用者可能正在用滑鼠，所以只看是不是落在某個螢幕裡；鎖定畫面時問不到。
#[test]
fn 滑鼠游標在其中一個螢幕上() {
    let Some(point) = cursor_position() else {
        println!("問不到游標的位置，跳過");
        return;
    };
    let bounds = monitor_at(point).unwrap().bounds;
    assert!((bounds.left..bounds.right).contains(&point.x), "{point:?} {bounds:?}");
    assert!((bounds.top..bounds.bottom).contains(&point.y), "{point:?} {bounds:?}");
}
