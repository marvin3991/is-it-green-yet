use std::cell::RefCell;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, HTCAPTION, SendMessageW, WM_NCLBUTTONDBLCLK, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

use super::*;
use crate::test_desktop::{Recorder, TestWindow, on_private_desktop, pump_one};
use crate::window_control::{self, ShowState};

const BUTTONS: CaptionButtons = CaptionButtons { count: 2, side: 36.0, right: 7.0, top: 1.0 };

fn main_window() -> FrameSpec {
    FrameSpec {
        caption_height: 45.0,
        caption_buttons: Some(BUTTONS),
        resize_border: 6.0,
        no_activate_tool_window: false,
    }
}

fn parts(spec: &FrameSpec, scale: f64, maximized: bool, points: &[(i32, i32)]) -> Vec<FramePart> {
    // 往上取整：一半的像素算在後面那一個，和畫面上「從第幾個像素開始」一致。
    let side = |length: f64| (length * scale).ceil() as i32;
    points
        .iter()
        .map(|(x, y)| Point { x: side(f64::from(*x)), y: side(f64::from(*y)) })
        .map(|point| spec.part_at(point, side(400.0), side(300.0), scale, maximized))
        .collect()
}

#[test]
fn 邊緣縮放_標題列拖曳_按鈕與內容給視窗自己() {
    use FramePart::{Bottom, BottomLeft, BottomRight, Caption, Client, Left, Right, Top, TopLeft, TopRight};
    let points = [
        (0, 0),
        (200, 5),
        (399, 5),
        (0, 150),
        (399, 150),
        (0, 299),
        (200, 294),
        (399, 299),
        (200, 6),
        (200, 44),
        (200, 45),
        // 兩顆按鈕：x 321～392，上下在 1～45 之間置中，y 5～40；上下各留幾個像素可以拖。
        (320, 20),
        (321, 20),
        (392, 40),
        (393, 20),
        (350, 41),
    ];
    let expected = [
        TopLeft,
        Top,
        TopRight,
        Left,
        Right,
        BottomLeft,
        Bottom,
        BottomRight,
        Caption,
        Caption,
        Client,
        Caption,
        Client,
        Client,
        Caption,
        Caption,
    ];
    for scale in [1.0, 1.5, 2.0] {
        assert_eq!(parts(&main_window(), scale, false, &points), expected, "{scale}");
    }
}

#[test]
fn 最大化時邊緣不縮放() {
    let spec = main_window();
    let points = [(0, 0), (200, 0), (0, 150), (399, 299)];
    let expected = [FramePart::Caption, FramePart::Caption, FramePart::Client, FramePart::Client];
    assert_eq!(parts(&spec, 1.0, true, &points), expected);
}

#[test]
fn 沒有標題列也不能縮放的視窗_整個都是內容() {
    let spec = FrameSpec::default();
    assert_eq!(parts(&spec, 1.0, false, &[(0, 0), (200, 10), (399, 299)]), [FramePart::Client; 3]);
}

struct Framed {
    // 先丟掉外框，再摧毀視窗。
    frame: Option<CustomFrame>,
    window: TestWindow,
    errors: Recorder,
}

fn framed(spec: FrameSpec) -> Framed {
    let window = TestWindow::new("iigy-test-frame", WS_OVERLAPPEDWINDOW | WS_VISIBLE);
    let errors = Recorder::default();
    let recorded = errors.clone();
    let frame = CustomFrame::install(window.0, spec, move |error| recorded.push(error.to_string())).unwrap();
    window_control::set_bounds(window.0, Rect { left: 100, top: 100, right: 700, bottom: 500 });
    Framed { frame: Some(frame), window, errors }
}

impl Framed {
    fn send(&self, message: u32, wparam: usize, lparam: isize) -> isize {
        // SAFETY: 視窗屬於這個執行緒；這裡送的訊息都不帶指標。
        unsafe { SendMessageW(self.window.0.hwnd(), message, wparam, lparam) }
    }

    fn hit(&self, x: i32, y: i32) -> u32 {
        let position = (y << COORDINATE_BITS) | (x & 0xFFFF);
        self.send(WM_NCHITTEST, 0, position as isize) as u32
    }

    fn client_size(&self) -> (i32, i32) {
        let mut rect = RECT::default();
        // SAFETY: 指標指向有效的區域變數。
        unsafe { GetClientRect(self.window.0.hwnd(), &mut rect) };
        (rect.right, rect.bottom)
    }

    fn extended_style(&self) -> u32 {
        // SAFETY: 視窗屬於這個執行緒。
        unsafe { GetWindowLongPtrW(self.window.0.hwnd(), GWL_EXSTYLE) as u32 }
    }
}

#[test]
fn 沒有系統的邊框_標題列按兩下最大化而且不蓋住工作列() {
    on_private_desktop(|| {
        let framed = framed(main_window());
        let window = framed.window.0;
        assert_eq!(framed.client_size(), (600, 400), "整個視窗都是自己畫的");
        assert_eq!(framed.hit(400, 110), HTCAPTION);
        assert_eq!(framed.hit(101, 300), HTLEFT);
        assert_eq!(framed.hit(400, 300), HTCLIENT);

        framed.send(WM_NCLBUTTONDBLCLK, HTCAPTION as usize, 0);
        while pump_one() {}
        assert_eq!(window_control::show_state(window), ShowState::Maximized);
        let monitor = display::monitor_of_window(window).unwrap();
        assert_eq!(window_control::client_bounds(window), Some(display::maximized_area(&monitor)));
        // 標題列的位置照看得到的範圍算；最大化時最上面那幾個像素是拖曳，不是縮放。
        assert_eq!(framed.hit(monitor.work_area.left + 300, monitor.work_area.top), HTCAPTION);
        assert_eq!(framed.hit(monitor.work_area.left + 300, monitor.work_area.top + 45), HTCLIENT);

        framed.send(WM_NCLBUTTONDBLCLK, HTCAPTION as usize, 0);
        while pump_one() {}
        assert_eq!(window_control::show_state(window), ShowState::Normal);
        assert_eq!(window_control::bounds(window), Some(Rect { left: 100, top: 100, right: 700, bottom: 500 }));
        assert_eq!(framed.errors.take(), [""; 0]);
    });
}

#[test]
fn 主螢幕左邊的座標是負的() {
    on_private_desktop(|| {
        let framed = framed(main_window());
        window_control::set_bounds(framed.window.0, Rect { left: -500, top: -300, right: 100, bottom: 100 });
        assert_eq!(framed.hit(-200, -290), HTCAPTION);
        assert_eq!(framed.hit(-499, -299), HTTOPLEFT);
    });
}

/// winit 改任何一個旗標都會照自己的紀錄重寫整個樣式。
#[test]
fn 提示視窗的樣式被重寫時補回來() {
    on_private_desktop(|| {
        let framed = framed(FrameSpec { no_activate_tool_window: true, ..FrameSpec::default() });
        let required = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        assert_eq!(framed.extended_style() & (required | WS_EX_APPWINDOW), required);
        // SAFETY: 視窗屬於這個執行緒。
        unsafe { SetWindowLongPtrW(framed.window.0.hwnd(), GWL_EXSTYLE, WS_EX_APPWINDOW as isize) };
        assert_eq!(framed.extended_style() & (required | WS_EX_APPWINDOW), required);

        framed.frame.as_ref().unwrap().update(FrameSpec::default());
        // SAFETY: 同上。
        unsafe { SetWindowLongPtrW(framed.window.0.hwnd(), GWL_EXSTYLE, 0) };
        assert_eq!(framed.extended_style() & required, 0);
    });
}

/// UI 套件（winit）收下 Alt+空白鍵，不交給系統。
#[test]
fn alt空白鍵不經過下面的程序() {
    thread_local!(static SEEN: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) });
    unsafe extern "system" fn swallow_keys(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        if message == WM_SYSKEYDOWN {
            SEEN.with_borrow_mut(|seen| seen.push(wparam as u32));
            return 0;
        }
        // SAFETY: 原樣往下傳。
        unsafe { DefSubclassProc(window, message, wparam, lparam) }
    }
    on_private_desktop(|| {
        let window = TestWindow::new("iigy-test-frame", WS_OVERLAPPEDWINDOW | WS_VISIBLE);
        // SAFETY: 簽章正確，沒有資料。
        unsafe { SetWindowSubclass(window.0.hwnd(), Some(swallow_keys), 7, 0) };
        let _frame = CustomFrame::install(window.0, main_window(), |error| panic!("{error}")).unwrap();
        const VK_F: usize = 0x46;
        for key in [usize::from(VK_SPACE), VK_F] {
            // SAFETY: 視窗屬於這個執行緒。
            unsafe { SendMessageW(window.0.hwnd(), WM_SYSKEYDOWN, key, 0) };
        }
        SEEN.with_borrow(|seen| assert_eq!(*seen, [VK_F as u32]));
    });
}

#[test]
fn 視窗先摧毀或外框先丟掉都可以() {
    on_private_desktop(|| {
        let state_of = |framed: &Framed| Rc::downgrade(&framed.frame.as_ref().unwrap().state);

        let mut first = framed(main_window());
        let state = state_of(&first);
        drop(first.frame.take());
        assert_eq!(state.strong_count(), 0, "交給視窗的那一份也收回了");
        assert_eq!(first.hit(400, 300), HTCLIENT);

        let second = framed(main_window());
        let state = state_of(&second);
        let Framed { frame, window, .. } = second;
        drop(window);
        assert_eq!(state.strong_count(), 1, "只剩 `frame` 自己的");
        drop(frame);
        assert_eq!(state.strong_count(), 0);
    });
}
