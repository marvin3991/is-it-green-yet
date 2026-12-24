//! 都在看不到的測試桌面上，不會搶走使用者的焦點。

use windows_sys::Win32::UI::WindowsAndMessaging::{
    GW_OWNER, GetForegroundWindow, GetWindow, IsZoomed, SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, WS_EX_TOPMOST,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

use super::*;
use crate::test_desktop::{TestWindow, on_private_desktop, pump_one};

const CLASS: &str = "iigy-test-window";

fn shown() -> TestWindow {
    TestWindow::new(CLASS, WS_OVERLAPPEDWINDOW | WS_VISIBLE)
}

fn hidden() -> TestWindow {
    TestWindow::new(CLASS, WS_OVERLAPPEDWINDOW)
}

fn extended_style(window: &TestWindow) -> u32 {
    // SAFETY: 視窗屬於這個執行緒。
    unsafe { GetWindowLongPtrW(window.0.hwnd(), GWL_EXSTYLE) as u32 }
}

fn is_topmost(window: &TestWindow) -> bool {
    extended_style(window) & WS_EX_TOPMOST != 0
}

/// 看得到、縮到最小、最大化。
fn placement(window: &TestWindow) -> (bool, bool, bool) {
    let window = window.0.hwnd();
    // SAFETY: 只查詢。
    unsafe { (IsWindowVisible(window) != 0, IsIconic(window) != 0, IsZoomed(window) != 0) }
}

fn show(window: &TestWindow, command: i32) {
    // SAFETY: 視窗屬於這個執行緒。
    unsafe { ShowWindow(window.0.hwnd(), command) };
}

fn is_enabled(window: &TestWindow) -> bool {
    // SAFETY: 只查詢。
    unsafe { IsWindowEnabled(window.0.hwnd()) != 0 }
}

fn active() -> HWND {
    // SAFETY: 沒有前提。
    unsafe { GetActiveWindow() }
}

/// 摧毀之後還留著的控制代碼。
fn destroyed() -> WindowHandle {
    hidden().0
}

#[test]
fn 外框的顏色順序是藍綠紅() {
    assert_eq!(color_ref(Color { red: 0x12, green: 0x34, blue: 0x56 }), 0x0056_3412);
}

#[test]
fn 外框設不成時回false而不出錯() {
    on_private_desktop(|| {
        let window = hidden();
        let border = Some(Color { red: 0xF3, green: 0xC9, blue: 0x69 });
        let supported = apply_frame(window.0, Corner::Round, border);
        println!("這個 Windows 支援 DWM 的圓角與框線色：{supported}");
        // 同一個 Windows 上，每種圓角、有沒有框線色的結果都一樣。
        for corner in [Corner::Default, Corner::Round, Corner::RoundSmall] {
            assert_eq!(apply_frame(window.0, corner, None), supported, "{corner:?}");
        }
        assert!(!apply_frame(destroyed(), Corner::Round, border));
    });
}

#[test]
fn 提示視窗顯示時不搶焦點() {
    on_private_desktop(|| {
        let main = shown();
        bring_to_front(main.0, false);
        let toast = hidden();
        set_no_activate_tool_window(toast.0);
        let added = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        assert_eq!(extended_style(&toast) & added, added);
        show_without_activation(toast.0);
        set_topmost(toast.0, true);
        assert_eq!(placement(&toast), (true, false, false));
        assert!(is_topmost(&toast));
        assert_eq!(active(), main.0.hwnd());
        set_topmost(toast.0, false);
        assert!(!is_topmost(&toast));
    });
}

#[test]
fn 叫回前景時還原成縮小前的樣子() {
    on_private_desktop(|| {
        let other = shown();
        let main = shown();
        for (prepare, zoomed) in [
            (&[SW_HIDE][..], false),
            (&[SW_MINIMIZE][..], false),
            (&[SW_MAXIMIZE, SW_MINIMIZE][..], true),
            // 最大化時收到系統匣再叫回來。
            (&[SW_HIDE][..], true),
        ] {
            for command in prepare {
                show(&main, *command);
            }
            // SAFETY: 視窗屬於這個執行緒。
            unsafe { SetActiveWindow(other.0.hwnd()) };
            bring_to_front(main.0, false);
            while pump_one() {}
            assert_eq!(placement(&main), (true, false, zoomed), "{prepare:?}");
            assert_eq!(active(), main.0.hwnd(), "{prepare:?}");
            assert!(!is_topmost(&main), "短暫置頂之後要還原");
        }
        // SAFETY: 沒有前提。這個桌面不在螢幕上，但前景視窗是每個桌面各自的。
        println!("測試桌面的前景視窗是主視窗：{}", unsafe { GetForegroundWindow() } == main.0.hwnd());
        bring_to_front(main.0, true);
        assert!(is_topmost(&main), "使用者設了視窗置頂");
    });
}

#[test]
fn 擁有者可以設定與取消() {
    on_private_desktop(|| {
        let (owner, dialog) = (shown(), hidden());
        // SAFETY: 只查詢。
        let current = || unsafe { GetWindow(dialog.0.hwnd(), GW_OWNER) };
        set_owner(dialog.0, Some(owner.0));
        assert_eq!(current(), owner.0.hwnd());
        set_owner(dialog.0, None);
        assert!(current().is_null());
    });
}

#[test]
fn 對話框開著時停用其他視窗() {
    on_private_desktop(|| {
        let (main, already_disabled, invisible, dialog) = (shown(), shown(), hidden(), hidden());
        set_enabled(already_disabled.0, false);
        // 不用 `bring_to_front`：主視窗已經顯示時它只搶前景，Windows 可以不給，用中的就還是另一個視窗。
        // SAFETY: 視窗屬於這個執行緒。
        unsafe { SetActiveWindow(main.0.hwnd()) };
        assert_eq!(active(), main.0.hwnd());

        let scope = ModalScope::begin(dialog.0);
        show(&dialog, SW_SHOW);
        assert!(!is_enabled(&main) && !is_enabled(&already_disabled));
        assert!(is_enabled(&invisible) && is_enabled(&dialog), "看不到的不必停用");
        assert_eq!(active(), dialog.0.hwnd());

        drop(scope);
        assert!(is_enabled(&main));
        assert!(!is_enabled(&already_disabled), "本來就停用的不能打開");
        assert_eq!(active(), main.0.hwnd(), "回到開啟之前的視窗");
    });
}

#[test]
fn 對話框裡再開對話框() {
    on_private_desktop(|| {
        let (main, first, second) = (shown(), hidden(), hidden());
        bring_to_front(main.0, false);
        let outer = ModalScope::begin(first.0);
        show(&first, SW_SHOW);
        let inner = ModalScope::begin(second.0);
        show(&second, SW_SHOW);
        assert!(!is_enabled(&main) && !is_enabled(&first) && is_enabled(&second));
        drop(inner);
        show(&second, SW_HIDE);
        assert!(!is_enabled(&main) && is_enabled(&first), "外層還開著，主視窗要維持停用");
        drop(outer);
        assert!(is_enabled(&main));
    });
}

#[test]
fn 已經切到別的視窗時不搶回來() {
    on_private_desktop(|| {
        let (main, dialog) = (shown(), hidden());
        bring_to_front(main.0, false);
        let scope = ModalScope::begin(dialog.0);
        show(&dialog, SW_SHOW);
        // 對話框開著時才出現的視窗（例如提示）沒有停用。
        let late = shown();
        // SAFETY: 視窗屬於這個執行緒。
        unsafe { SetActiveWindow(late.0.hwnd()) };
        drop(scope);
        assert_eq!(active(), late.0.hwnd());
    });
}

#[test]
fn 視窗已經關掉時沒有作用() {
    on_private_desktop(|| {
        let gone = destroyed();
        set_no_activate_tool_window(gone);
        show_without_activation(gone);
        set_topmost(gone, true);
        bring_to_front(gone, true);
        set_owner(gone, None);
        set_enabled(gone, true);
        let main = shown();
        // 對話框與之前作用中的視窗在途中關掉。
        let scope = ModalScope::begin(gone);
        drop(main);
        drop(scope);
    });
}
