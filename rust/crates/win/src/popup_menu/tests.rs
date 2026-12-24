use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_RETURN};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GUI_INMENUMODE, GUITHREADINFO, GetGUIThreadInfo, GetMenuItemCount, GetMenuItemInfoW, MENUITEMINFOW, MFT_SEPARATOR,
    MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, WM_KEYDOWN,
};

use super::*;
use crate::hidden_window::UiPoster;
use crate::test_desktop::{hidden_window, on_private_desktop};
use crate::wide::until_nul;
use crate::window_handle::WindowHandle;

fn command(id: u16, text: &str) -> MenuItem {
    MenuItem::Command { id, text: text.to_owned(), enabled: true, checked: false }
}

/// 編號、文字、狀態、是不是分隔線。
fn read(menu: &Menu, position: u32) -> (u32, String, u32, bool) {
    let mut text = [0u16; 64];
    let mut info = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_ID | MIIM_STATE | MIIM_STRING | MIIM_FTYPE,
        dwTypeData: text.as_mut_ptr(),
        cch: text.len() as u32,
        ..Default::default()
    };
    // SAFETY: 結構填好了大小與緩衝區的長度。
    assert_ne!(unsafe { GetMenuItemInfoW(menu.0, position, 1, &mut info) }, 0);
    (info.wID, until_nul(&text), info.fState, info.fType & MFT_SEPARATOR != 0)
}

#[test]
fn 選單的內容照清單() {
    let items = [
        command(1, "開啟"),
        MenuItem::Separator,
        MenuItem::Command { id: 7, text: "暫停 & 恢復".to_owned(), enabled: false, checked: true },
        command(u16::MAX, ""),
    ];
    let menu = Menu::new(&items).unwrap();
    // SAFETY: 選單有效。
    assert_eq!(unsafe { GetMenuItemCount(menu.0) }, 4);
    assert_eq!(read(&menu, 0), (1, "開啟".to_owned(), 0, false));
    assert!(read(&menu, 1).3);
    assert_eq!(read(&menu, 2), (7, "暫停 && 恢復".to_owned(), MF_GRAYED | MF_CHECKED, false));
    assert_eq!(read(&menu, 3), (u32::from(u16::MAX), String::new(), 0, false));
}

#[test]
fn 分不出有沒有選的編號不接受() {
    assert!(matches!(Menu::new(&[command(0, "x")]), Err(CoreError::Argument(_))));
}

/// 在選單自己的訊息迴圈裡執行：等選單真的打開再按鍵。
fn press_when_open(poster: &UiPoster, window: WindowHandle, keys: &'static [u16]) {
    let mut state = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: 結構填好了大小；0 表示前景的執行緒，所以要給自己的編號。
    unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut state) };
    if state.flags & GUI_INMENUMODE == 0 {
        let again = poster.clone();
        poster.post(move || press_when_open(&again, window, keys));
        return;
    }
    for key in keys {
        // SAFETY: 視窗屬於這個執行緒，訊息不帶指標。
        unsafe { PostMessageW(window.hwnd(), WM_KEYDOWN, usize::from(*key), 0) };
    }
}

/// 在看不到的測試桌面上真的打開選單，用鍵盤選。
#[test]
fn 選到的編號與沒有選() {
    on_private_desktop(|| {
        let window = hidden_window();
        let items = [command(5, "第一個"), MenuItem::Separator, command(6, "第二個")];
        let choose = |keys: &'static [u16]| {
            let (poster, handle) = (window.poster(), window.handle());
            let first = poster.clone();
            poster.post(move || press_when_open(&first, handle, keys));
            show(&window, &items, Point { x: 100, y: 100 }).unwrap()
        };
        assert_eq!(choose(&[VK_DOWN, VK_RETURN]), Some(5));
        assert_eq!(choose(&[VK_DOWN, VK_DOWN, VK_RETURN]), Some(6));
        assert_eq!(choose(&[VK_ESCAPE]), None);
    });
}
