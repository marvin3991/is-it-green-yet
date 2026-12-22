//! 視窗、圖示、選單與系統通知的訂閱反覆建立與丟掉時不外洩。
//! 數量是整個行程共用的，所以這裡只有一個測試，不和其他測試放在同一個檔。

use iigy_win::session_monitor::SessionMonitor;
use iigy_win::tray_image::{BadgePalette, Color, create};
use iigy_win::{HiddenWindow, display, window_frame};
use windows_sys::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources, GetProcessHandleCount,
};

const ICO: &[u8] = include_bytes!("../../../../src/IsItGreenYet.App/Assets/app.ico");
const PALETTE: BadgePalette = BadgePalette {
    background: Color { red: 0x12, green: 0x17, blue: 0x1C },
    mark: Color { red: 0xF3, green: 0xC9, blue: 0x69 },
};

/// 漏掉一次就會多出這麼多。
const ROUNDS: u32 = 200;

/// 不是外洩的變動（系統的執行緒池）；遠小於 [`ROUNDS`]。GDI 與 USER 物件不允許任何增加。
const HANDLE_TOLERANCE: u32 = 20;

/// GDI 物件、USER 物件、核心物件的控制代碼。
fn resources() -> (u32, u32, u32) {
    let mut handles = 0;
    // SAFETY: 目前行程的虛擬控制代碼一直有效；指標指向有效的區域變數。
    unsafe {
        let process = GetCurrentProcess();
        assert_ne!(GetProcessHandleCount(process, &mut handles), 0);
        (GetGuiResources(process, GR_GDIOBJECTS), GetGuiResources(process, GR_USEROBJECTS), handles)
    }
}

fn icons(round: u32) {
    // 有剛好的大小、要縮放的都做；失敗的路徑也不能漏。
    for size in [16, 18] {
        create(ICO, round.is_multiple_of(2), &PALETTE, size).unwrap();
    }
    assert!(create(&ICO[..ICO.len() / 100], true, &PALETTE, 16).is_err());
}

fn windows(round: u32) {
    let window = HiddenWindow::new(|error| panic!("{error}")).unwrap();
    let monitor = SessionMonitor::start(&window, |_| {});
    window.poster().post(|| {});
    window_frame::set_topmost(window.handle(), true);
    assert!(display::monitor_of_window(window.handle()).is_some());
    // 先丟哪一個都可以。
    if round.is_multiple_of(2) {
        drop(window);
        drop(monitor);
    } else {
        drop(monitor);
        drop(window);
    }
}

#[test]
fn 反覆建立與丟掉都不外洩() {
    // 第一次讓系統載入需要的 DLL、登記視窗類別、開好執行緒池。
    icons(0);
    windows(0);
    windows(1);
    let before = resources();
    for round in 0..ROUNDS {
        icons(round);
        windows(round);
    }
    let after = resources();
    println!("GDI、USER、控制代碼：{before:?} -> {after:?}");
    assert!(after.0 <= before.0, "GDI {before:?} -> {after:?}");
    assert!(after.1 <= before.1, "USER {before:?} -> {after:?}");
    assert!(after.2 <= before.2 + HANDLE_TOLERANCE, "控制代碼 {before:?} -> {after:?}");
}
