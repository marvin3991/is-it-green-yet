//! 都在看不到的測試桌面上，不會搶走使用者的焦點。

use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::UI::WindowsAndMessaging::{WS_OVERLAPPEDWINDOW, WS_VISIBLE};

use super::*;
use crate::test_desktop::{TestWindow, find_window, on_private_desktop, pump_one};

const PLACE: Rect = Rect { left: 40, top: 60, right: 540, bottom: 460 };

fn window(style: u32) -> TestWindow {
    let window = TestWindow::new("iigy-test-control", style);
    set_bounds(window.0, PLACE);
    window
}

fn pump() {
    while pump_one() {}
}

#[test]
fn 最大化與縮到最小時仍記得一般狀態的範圍() {
    on_private_desktop(|| {
        let window = window(WS_OVERLAPPEDWINDOW | WS_VISIBLE);
        assert_eq!((show_state(window.0), bounds(window.0)), (ShowState::Normal, Some(PLACE)));

        for state in [ShowState::Maximized, ShowState::Minimized, ShowState::Normal] {
            set_show_state(window.0, state);
            pump();
            assert_eq!((show_state(window.0), normal_bounds(window.0)), (state, Some(PLACE)));
            assert_eq!(bounds(window.0) == Some(PLACE), state == ShowState::Normal, "{state:?}");
        }
    });
}

#[test]
fn 藏起來時對系統來說還是顯示著() {
    on_private_desktop(|| {
        let window = window(WS_OVERLAPPEDWINDOW);
        assert!(!is_visible(window.0));
        if !set_cloaked(window.0, true) {
            println!("這個 Windows 不支援隱藏，跳過");
            return;
        }
        set_show_state(window.0, ShowState::Normal);
        let cloaked = || {
            let mut value = 0u32;
            // SAFETY: 指標指向有效的區域變數，大小就是它的大小。
            unsafe {
                let size = size_of_val(&value) as u32;
                DwmGetWindowAttribute(window.0.hwnd(), DWMWA_CLOAKED as u32, (&raw mut value).cast(), size);
            }
            value != 0
        };
        assert!(is_visible(window.0) && cloaked());
        set_cloaked(window.0, false);
        assert!(!cloaked());
    });
}

#[test]
fn 叫到前景之後是用中的視窗() {
    on_private_desktop(|| {
        let (first, second) = (window(WS_OVERLAPPEDWINDOW | WS_VISIBLE), window(WS_OVERLAPPEDWINDOW | WS_VISIBLE));
        activate(first.0);
        assert!(is_active(first.0) && !is_active(second.0));
        activate(second.0);
        assert!(!is_active(first.0) && is_active(second.0));
    });
}

#[test]
fn 試建視窗之後不留下東西() {
    on_private_desktop(|| {
        check_creation().unwrap();
        assert!(find_window("Static").is_none());
    });
}

#[test]
fn 視窗已經關掉時沒有作用() {
    on_private_desktop(|| {
        let gone = window(WS_OVERLAPPEDWINDOW).0;
        assert_eq!((bounds(gone), normal_bounds(gone)), (None, None));
        assert_eq!(show_state(gone), ShowState::Normal);
        assert!(!is_visible(gone) && !is_active(gone) && !set_cloaked(gone, true));
        set_show_state(gone, ShowState::Maximized);
        set_bounds(gone, PLACE);
        activate(gone);
        repaint(gone);
        set_icon_from_resource(gone, 1);
    });
}
