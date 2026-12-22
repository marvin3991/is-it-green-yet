//! 剪貼簿是整個登入工作階段共用的，所以都標成 `ignore`，要用的時候再跑：會短暫換掉使用者的剪貼簿，結束時放回原本的文字。

use std::sync::mpsc;
use std::thread;

use windows_sys::Win32::System::DataExchange::{EnumClipboardFormats, GetClipboardData, GetClipboardOwner};
use windows_sys::Win32::System::Ole::{CF_LOCALE, CF_OEMTEXT, CF_TEXT};

use super::*;
use crate::test_desktop::hidden_window;
use crate::wide::until_nul;

/// 剪貼簿目前的文字與所有格式。
fn read(owner: &HiddenWindow) -> (Option<String>, Vec<u32>) {
    // SAFETY: 視窗有效。
    assert_ne!(unsafe { OpenClipboard(owner.handle().hwnd()) }, 0, "{}", os_error::last());
    let _open = OpenedClipboard;
    let mut formats = Vec::new();
    // SAFETY: 剪貼簿由這個執行緒打開。
    while let format @ 1.. = unsafe { EnumClipboardFormats(formats.last().copied().unwrap_or(0)) } {
        formats.push(format);
    }
    // SAFETY: 剪貼簿由這個執行緒打開；區塊屬於剪貼簿，關閉之前有效，內容以 0 結尾。
    let text = unsafe {
        let block = GetClipboardData(u32::from(CF_UNICODETEXT));
        (!block.is_null()).then(|| {
            let text = GlobalLock(block) as *const u16;
            let length = (0..).take_while(|index| *text.add(*index) != 0).count();
            let copy = until_nul(std::slice::from_raw_parts(text, length));
            GlobalUnlock(block);
            copy
        })
    };
    (text, formats)
}

#[test]
#[ignore = "會動到使用者的剪貼簿"]
fn 放進去的文字讀得回來() {
    let window = hidden_window();
    let (original, formats) = read(&window);
    // 有圖片、檔案、帶格式的文字時放不回去，不測。
    let text_only = [CF_UNICODETEXT, CF_TEXT, CF_OEMTEXT, CF_LOCALE].map(u32::from);
    assert!(
        formats.iter().all(|format| text_only.contains(format)),
        "剪貼簿裡不只有純文字（格式 {formats:?}），沒有動它"
    );

    // 剪貼簿管理程式可能正好在讀，所以像 App 一樣重試。
    let set = |text: &str| {
        for _ in 0..50 {
            match set_text(&window, text) {
                Err(ClipboardError::Busy(_)) => thread::sleep(std::time::Duration::from_millis(20)),
                result => return result.unwrap(),
            }
        }
        panic!("剪貼簿一直被佔用");
    };
    let long = "第一行\r\n第二行 😀\t".repeat(20_000);
    let mut results = Vec::new();
    for text in ["IsItGreenYet 測試", "", long.as_str()] {
        set(text);
        // SAFETY: 沒有前提。
        let owned = unsafe { GetClipboardOwner() } == window.handle().hwnd();
        results.push((read(&window).0.as_deref() == Some(text), owned));
    }

    // 先放回去再檢查。
    match &original {
        Some(text) => set(text),
        None => {
            // SAFETY: 視窗有效；剪貼簿由這個執行緒打開。
            unsafe {
                assert_ne!(OpenClipboard(window.handle().hwnd()), 0);
                let _open = OpenedClipboard;
                EmptyClipboard();
            }
        }
    }
    assert_eq!(read(&window).0, original);
    assert_eq!(results, [(true, true); 3]);
}

#[test]
#[ignore = "會短暫佔住使用者的剪貼簿"]
fn 被佔用時回報忙碌而且不動內容() {
    let window = hidden_window();
    let (opened, wait_opened) = mpsc::channel();
    let (finish, wait_finish) = mpsc::channel::<()>();
    let holder = thread::spawn(move || {
        let window = hidden_window();
        // SAFETY: 視窗有效。只打開，不改內容。
        let success = unsafe { OpenClipboard(window.handle().hwnd()) } != 0;
        let _open = OpenedClipboard;
        opened.send(success).unwrap();
        let _ = wait_finish.recv();
    });
    assert!(wait_opened.recv().unwrap(), "別的程式正在用剪貼簿，再跑一次");
    let result = set_text(&window, "不該放進去");
    finish.send(()).unwrap();
    holder.join().unwrap();
    assert!(matches!(result, Err(ClipboardError::Busy(_))), "{result:?}");
}
