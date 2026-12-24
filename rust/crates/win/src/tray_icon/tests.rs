//! 大部分在沒有工作列的測試桌面上，用假的工作列檢查送出去的內容；真的加進系統匣的只有一個，標成 `ignore`。

use windows_sys::Win32::UI::WindowsAndMessaging::{
    MSG, PM_REMOVE, PeekMessageW, SendMessageW, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP,
};

use super::*;
use crate::test_desktop::{FakeTaskbar, Recorder, TrayCall, hidden_window, on_private_desktop};
use crate::tray_image::{BadgePalette, Color, create};

const ICO: &[u8] = include_bytes!("../../../../../src/IsItGreenYet.App/Assets/app.ico");
const PALETTE: BadgePalette = BadgePalette {
    background: Color { red: 0x12, green: 0x17, blue: 0x1C },
    mark: Color { red: 0xF3, green: 0xC9, blue: 0x69 },
};
const NAME: &str = "IsItGreenYet 測試";

fn icon(badge: bool) -> OwnedIcon {
    create(ICO, badge, &PALETTE, 16).unwrap()
}

fn tray(window: &HiddenWindow, events: &Recorder) -> TrayIcon {
    let events = events.clone();
    TrayIcon::new(window, icon(false), NAME, move |event| {
        events.push(match event {
            // 錯誤碼與說明依系統而定。
            TrayEvent::AddFailed(_) => "AddFailed".to_owned(),
            event => format!("{event:?}"),
        });
    })
}

fn send(window: &HiddenWindow, id: u32, wparam: usize, lparam: isize) {
    // SAFETY: 視窗屬於這個執行緒，直接呼叫視窗程序。
    unsafe { SendMessageW(window.handle().hwnd(), id, wparam, lparam) };
}

fn taskbar_created(window: &HiddenWindow) {
    let name = wide(TASKBAR_CREATED);
    // SAFETY: 名稱以 0 結尾。
    send(window, unsafe { RegisterWindowMessageW(name.as_ptr()) }, 0, 0);
}

/// 不等真的時間到。
fn retry(window: &HiddenWindow) {
    send(window, WM_TIMER, TRAY_TIMER, 0);
}

fn messages(calls: &[TrayCall]) -> Vec<u32> {
    calls.iter().map(|call| call.message).collect()
}

#[test]
fn 加入時先用名稱再換成目前的文字() {
    on_private_desktop(|| {
        let taskbar = FakeTaskbar::new(|_| true);
        let (window, events) = (hidden_window(), Recorder::default());
        let tray = tray(&window, &events);
        assert_eq!(tray.state(), TrayState::Added);

        let calls = taskbar.take();
        assert_eq!(messages(&calls), [NIM_ADD, NIM_SETVERSION]);
        let add = &calls[0];
        assert_eq!((add.window, add.id, add.callback), (window.handle().raw(), ICON_ID, TRAY_MESSAGE));
        assert_eq!(add.flags, NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP);
        assert_eq!(add.tooltip, NAME);
        assert_ne!(add.icon, 0);
        assert_eq!(calls[1].version, NOTIFYICON_VERSION_4);

        tray.set_tooltip("2 進行中");
        tray.set_tooltip("2 進行中");
        let calls = taskbar.take();
        assert_eq!(messages(&calls), [NIM_MODIFY], "內容沒變時不必再送");
        assert_eq!((calls[0].flags, calls[0].tooltip.as_str()), (NIF_TIP | NIF_SHOWTIP, "2 進行中"));

        // Explorer 重新啟動：重新加入時也先用名稱。
        taskbar_created(&window);
        let calls = taskbar.take();
        assert_eq!(messages(&calls), [NIM_ADD, NIM_SETVERSION, NIM_MODIFY]);
        assert_eq!((calls[0].tooltip.as_str(), calls[2].tooltip.as_str()), (NAME, "2 進行中"));

        drop(tray);
        assert_eq!(messages(&taskbar.take()), [NIM_DELETE]);
        // 移除之後不再處理。
        taskbar_created(&window);
        assert!(taskbar.take().is_empty());
        assert!(events.take().is_empty());
    });
}

#[test]
fn 換圖示時舊的等新的設好才釋放() {
    on_private_desktop(|| {
        let taskbar = FakeTaskbar::new(|_| true);
        let window = hidden_window();
        let tray = tray(&window, &Recorder::default());
        let first = taskbar.take()[0].icon;
        tray.set_icon(icon(true));
        let calls = taskbar.take();
        assert_eq!((messages(&calls), calls[0].flags), (vec![NIM_MODIFY], NIF_ICON));
        // 送出新圖示的當下舊的還在，所以控制代碼一定不同。
        assert_ne!(calls[0].icon, first);
    });
}

#[test]
fn 沒有工作列時重試到次數用完才回報() {
    on_private_desktop(|| {
        let (window, events) = (hidden_window(), Recorder::default());
        let tray = tray(&window, &events);
        assert_eq!(tray.state(), TrayState::Retrying);
        tray.set_tooltip("之後才加入");
        tray.set_icon(icon(true));
        for _ in 1..RETRIES {
            retry(&window);
        }
        assert_eq!((tray.state(), events.len()), (TrayState::Retrying, 0));
        retry(&window);
        assert_eq!((tray.state(), events.take()), (TrayState::Failed, vec!["AddFailed".to_owned()]));

        // 工作列後來才出現。
        let taskbar = FakeTaskbar::new(|_| true);
        taskbar_created(&window);
        assert_eq!((tray.state(), events.take()), (TrayState::Added, vec!["Added".to_owned()]));
        let calls = taskbar.take();
        assert_eq!(messages(&calls), [NIM_ADD, NIM_SETVERSION, NIM_MODIFY]);
        assert_eq!((calls[0].tooltip.as_str(), calls[2].tooltip.as_str()), (NAME, "之後才加入"));
    });
}

#[test]
fn 重試成功就停止計時() {
    on_private_desktop(|| {
        let (window, events) = (hidden_window(), Recorder::default());
        let tray = tray(&window, &events);
        let taskbar = FakeTaskbar::new(|_| true);
        // 真的等一次計時器，確認有開。
        crate::test_desktop::pump_until("重試", || !events.is_empty());
        assert_eq!((tray.state(), events.take()), (TrayState::Added, vec!["Added".to_owned()]));
        assert_eq!(messages(&taskbar.take()), [NIM_ADD, NIM_SETVERSION]);
        // SAFETY: 視窗屬於這個執行緒。計時器已經停了，所以沒有東西可以關。
        let running =
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(window.handle().hwnd(), TRAY_TIMER) };
        assert_eq!(running, 0);
    });
}

#[test]
fn 已經在系統匣裡時當成加入成功() {
    on_private_desktop(|| {
        let taskbar = FakeTaskbar::new(|message| message != NIM_ADD);
        let window = hidden_window();
        let tray = tray(&window, &Recorder::default());
        assert_eq!(tray.state(), TrayState::Added);
        assert_eq!(messages(&taskbar.take()), [NIM_ADD, NIM_MODIFY, NIM_SETVERSION]);
    });
}

#[test]
fn 切不到第四版時當成失敗並移除() {
    on_private_desktop(|| {
        let taskbar = FakeTaskbar::new(|message| message != NIM_SETVERSION);
        let window = hidden_window();
        let tray = tray(&window, &Recorder::default());
        assert_eq!(tray.state(), TrayState::Retrying);
        assert_eq!(messages(&taskbar.take()), [NIM_ADD, NIM_SETVERSION, NIM_DELETE]);
    });
}

#[test]
fn 更新失敗時重新加入() {
    on_private_desktop(|| {
        let (window, events) = (hidden_window(), Recorder::default());
        let taskbar = FakeTaskbar::new(|_| true);
        let tray = tray(&window, &events);
        drop(taskbar);
        // Explorer 剛結束。
        tray.set_tooltip("新的文字");
        assert_eq!((tray.state(), events.len()), (TrayState::Retrying, 0));
        let taskbar = FakeTaskbar::new(|_| true);
        retry(&window);
        assert_eq!((tray.state(), events.take()), (TrayState::Added, vec!["Added".to_owned()]));
        assert_eq!(taskbar.take().last().unwrap().tooltip, "新的文字");
    });
}

#[test]
fn 加進去過的圖示不見時等久一點才回報() {
    on_private_desktop(|| {
        let (window, events) = (hidden_window(), Recorder::default());
        let taskbar = FakeTaskbar::new(|_| true);
        let tray = tray(&window, &events);
        drop(taskbar);
        // Explorer 當掉了；重新啟動要一會兒，工作列還沒回來之前每次重試都會失敗。
        tray.set_tooltip("新的文字");
        for _ in 1..RETRIES_AFTER_LOSS {
            retry(&window);
        }
        assert_eq!((tray.state(), events.len()), (TrayState::Retrying, 0));
        retry(&window);
        assert_eq!((tray.state(), events.take()), (TrayState::Failed, vec!["AddFailed".to_owned()]));
    });
}

#[test]
fn 剛加入就更新失敗時還不算加入() {
    on_private_desktop(|| {
        let (window, events) = (hidden_window(), Recorder::default());
        let tray = tray(&window, &events);
        tray.set_tooltip("狀態");
        let taskbar = FakeTaskbar::new(|message| message != NIM_MODIFY);
        retry(&window);
        assert_eq!(messages(&taskbar.take()), [NIM_ADD, NIM_SETVERSION, NIM_MODIFY]);
        assert_eq!((tray.state(), events.len()), (TrayState::Retrying, 0));
    });
}

/// 座標是 `wParam` 的兩個 16 位元，通知種類是 `lParam` 的低 16 位元。
fn notification(window: &HiddenWindow, kind: u32, x: i16, y: i16) {
    let position = u32::from(x as u16) | (u32::from(y as u16) << COORDINATE_BITS);
    send(window, TRAY_MESSAGE, position as usize, (kind | (ICON_ID << COORDINATE_BITS)) as isize);
}

#[test]
fn 滑鼠與鍵盤的通知() {
    on_private_desktop(|| {
        let _taskbar = FakeTaskbar::new(|_| true);
        let (window, events) = (hidden_window(), Recorder::default());
        let _tray = tray(&window, &events);
        let click = |kinds: &[u32]| {
            for kind in kinds {
                notification(&window, *kind, 1900, 1060);
            }
            events.take()
        };
        const AT: &str = "anchor: Point { x: 1900, y: 1060 }";
        let activated = format!("Activated {{ {AT}, keyboard: false }}");
        let double_clicked = format!("DoubleClicked {{ {AT} }}");

        assert!(click(&[WM_MOUSEMOVE]).is_empty());
        assert_eq!(click(&[WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT]), [activated.as_str()]);
        // 按兩下：第二下放開不算另一次按一下。
        assert_eq!(
            click(&[WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT, WM_LBUTTONDBLCLK, WM_LBUTTONUP, NIN_SELECT]),
            [activated.as_str(), double_clicked.as_str()]
        );
        // 按兩下之後系統沒有送 NIN_SELECT 時，不影響下一次按一下。
        assert_eq!(click(&[WM_LBUTTONDBLCLK, WM_LBUTTONUP]), [double_clicked.as_str()]);
        assert_eq!(click(&[WM_LBUTTONDOWN, WM_LBUTTONUP, NIN_SELECT]), [activated.as_str()]);
        assert_eq!(click(&[NIN_KEYSELECT]), [format!("Activated {{ {AT}, keyboard: true }}")]);
        assert_eq!(click(&[WM_RBUTTONUP, WM_CONTEXTMENU]), [format!("MenuRequested {{ {AT} }}")]);

        // 主螢幕左邊與上面的螢幕。
        notification(&window, WM_CONTEXTMENU, -1200, -5);
        assert_eq!(events.take(), ["MenuRequested { anchor: Point { x: -1200, y: -5 } }"]);
    });
}

#[test]
fn 太長的文字切在完整的字元() {
    let fit = |text: &str| String::from_utf16(&fit_tooltip(text).collect::<Vec<_>>()).unwrap();
    let longest = "字".repeat(MAX_TOOLTIP_LENGTH);
    assert_eq!(fit(""), "");
    assert_eq!(fit(&longest), longest);
    assert_eq!(fit(&format!("{longest}多")), longest);
    // 最後一格放不下整個代理字組。
    let almost = "a".repeat(MAX_TOOLTIP_LENGTH - 1);
    assert_eq!(fit(&format!("{almost}😀")), almost);
    let exact = "a".repeat(MAX_TOOLTIP_LENGTH - 2);
    assert_eq!(fit(&format!("{exact}😀b")), format!("{exact}😀"));
}

/// 會在使用者的系統匣短暫出現一個圖示，Windows 也會在 HKCU\Control Panel\NotifyIconSettings 留一筆這個測試程式的紀錄。
#[test]
#[ignore = "會動到真的系統匣"]
fn 真的加進系統匣再移除() {
    let (window, events) = (hidden_window(), Recorder::default());
    let tray = tray(&window, &events);
    assert_eq!(tray.state(), TrayState::Added, "{:?}", events.take());
    tray.set_icon(icon(true));
    tray.set_tooltip("測試中，馬上就會消失");
    assert_eq!(tray.state(), TrayState::Added);
    let identifier = windows_sys::Win32::UI::Shell::NOTIFYICONIDENTIFIER {
        cbSize: size_of::<windows_sys::Win32::UI::Shell::NOTIFYICONIDENTIFIER>() as u32,
        hWnd: window.handle().hwnd(),
        uID: ICON_ID,
        ..Default::default()
    };
    let locate = || {
        let mut rect = windows_sys::Win32::Foundation::RECT::default();
        // SAFETY: 結構填好了大小，指標指向有效的區域變數。
        let result = unsafe { windows_sys::Win32::UI::Shell::Shell_NotifyIconGetRect(&identifier, &mut rect) };
        println!("Shell_NotifyIconGetRect：0x{result:08X} {:?}", crate::display::Rect::from(rect));
        result
    };
    assert!(locate() >= 0);
    drop(tray);
    assert!(locate() < 0, "移除之後找不到");
    // 把還沒處理的通知清掉，不留在佇列裡。
    let mut message = MSG::default();
    // SAFETY: 指標指向有效的區域變數。
    while unsafe { PeekMessageW(&mut message, window.handle().hwnd(), 0, 0, PM_REMOVE) } != 0 {}
}
