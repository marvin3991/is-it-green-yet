//! 自己畫外框的視窗：拖曳、貼齊螢幕邊緣、按兩下最大化、從邊緣縮放、Alt+Space 的選單都交給 Windows 做。
//! 對應 C# 版的 `WindowChrome` 與 WindowPlacement.cs 的 `FilterMessage`。
//!
//! 做法是在 UI 套件的視窗程序前面加一層（`SetWindowSubclass`）：滑鼠在標題列時回答「這是標題列」，在邊緣時回答
//! 「這是邊緣」，剩下的是系統自己的行為。這樣也不會像自己搬視窗那樣少掉貼齊的預覽、多螢幕縮放或觸控。
//!
//! 只處理這幾則訊息，其他原樣往下傳。設定用 [`CustomFrame::update`] 改。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use iigy_core::error::attempt;
use iigy_core::{CoreError, Result};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_SPACE;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GWL_EXSTYLE, GetWindowLongPtrW, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT,
    HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IsZoomed, NCCALCSIZE_PARAMS, STYLESTRUCT, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WINDOW_EX_STYLE, WM_NCCALCSIZE,
    WM_NCDESTROY, WM_NCHITTEST, WM_STYLECHANGING, WM_SYSKEYDOWN, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use crate::display::{self, Point, Rect};
use crate::os_error;
use crate::window_control::{self, ShowState};
use crate::window_handle::WindowHandle;

/// 這個模組在視窗上的那一層的編號；只要和同一個程序位址的其他層不同就好。
const SUBCLASS_ID: usize = 1;

/// 座標放在 `lParam` 的低、高 16 位元，都有正負（主螢幕左邊或上面的螢幕是負的）。
const COORDINATE_BITS: u32 = 16;

/// 視窗哪裡能拖、哪裡能縮放。長度是 96 DPI 的邏輯像素，依視窗所在螢幕的縮放比例換算。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameSpec {
    /// 標題列的高度：在這個範圍裡拖曳移動、按兩下最大化或還原、按右鍵開系統選單。0 是沒有標題列。
    pub caption_height: f64,
    /// 標題列裡的按鈕，點它們不是拖曳。
    pub caption_buttons: Option<CaptionButtons>,
    /// 邊緣多寬可以縮放；0 是不能縮放（也不能最大化）。最大化時邊緣不縮放。
    pub resize_border: f64,
    /// 點它也不會取得焦點，也不出現在工作列與 Alt+Tab（提示視窗）。
    pub no_activate_tool_window: bool,
}

/// 靠右排成一列的按鈕，上下置中。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptionButtons {
    pub count: u32,
    /// 按鈕是正方形，彼此相連。
    pub side: f64,
    /// 最右邊那一顆離視窗右緣多遠。
    pub right: f64,
    /// 第一列像素離視窗上緣多遠（視窗自己畫的框線）。
    pub top: f64,
}

/// 滑鼠在視窗的哪一部分。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramePart {
    Client,
    Caption,
    Left,
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
}

impl FramePart {
    /// 每一種，給測試換回來用。
    #[cfg(any(test, feature = "test-desktop"))]
    pub(crate) const ALL: [Self; 10] = [
        Self::Client,
        Self::Caption,
        Self::Left,
        Self::TopLeft,
        Self::Top,
        Self::TopRight,
        Self::Right,
        Self::BottomRight,
        Self::Bottom,
        Self::BottomLeft,
    ];

    pub(crate) const fn hit_test(self) -> u32 {
        match self {
            Self::Client => HTCLIENT,
            Self::Caption => HTCAPTION,
            Self::Left => HTLEFT,
            Self::TopLeft => HTTOPLEFT,
            Self::Top => HTTOP,
            Self::TopRight => HTTOPRIGHT,
            Self::Right => HTRIGHT,
            Self::BottomRight => HTBOTTOMRIGHT,
            Self::Bottom => HTBOTTOM,
            Self::BottomLeft => HTBOTTOMLEFT,
        }
    }
}

impl FrameSpec {
    /// `point` 相對於視窗左上角，和 `width`、`height` 一樣是實際像素；`scale` 100% 是 1.0。
    pub fn part_at(&self, point: Point, width: i32, height: i32, scale: f64, maximized: bool) -> FramePart {
        let (x, y) = (f64::from(point.x), f64::from(point.y));
        let (width, height) = (f64::from(width), f64::from(height));
        let border = if maximized { 0.0 } else { self.resize_border * scale };
        // 邊緣優先於標題列：標題列最上面那幾個像素是縮放，不是拖曳（同 WindowChrome）。
        let horizontal = (x < border, x >= width - border);
        let vertical = (y < border, y >= height - border);
        match (vertical, horizontal) {
            ((true, _), (true, _)) => FramePart::TopLeft,
            ((true, _), (_, true)) => FramePart::TopRight,
            ((_, true), (true, _)) => FramePart::BottomLeft,
            ((_, true), (_, true)) => FramePart::BottomRight,
            ((true, _), _) => FramePart::Top,
            ((_, true), _) => FramePart::Bottom,
            (_, (true, _)) => FramePart::Left,
            (_, (_, true)) => FramePart::Right,
            _ if self.is_over_button(x, y, width, scale) => FramePart::Client,
            _ if y < self.caption_height * scale => FramePart::Caption,
            _ => FramePart::Client,
        }
    }

    fn is_over_button(&self, x: f64, y: f64, width: f64, scale: f64) -> bool {
        /// 上下置中：上下各一半。
        const HALVES: f64 = 2.0;
        self.caption_buttons.is_some_and(|buttons| {
            let side = buttons.side * scale;
            let right = width - buttons.right * scale;
            let caption = (self.caption_height - buttons.top) * scale;
            let top = buttons.top * scale + (caption - side) / HALVES;
            (right - side * f64::from(buttons.count)..right).contains(&x) && (top..top + side).contains(&y)
        })
    }

    const fn required_extended_style(&self) -> WINDOW_EX_STYLE {
        if self.no_activate_tool_window { WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW } else { 0 }
    }
}

/// 裝在一個視窗上的外框；丟掉時移除，視窗先被摧毀也沒關係。
pub struct CustomFrame {
    window: WindowHandle,
    state: Rc<State>,
}

struct State {
    spec: RefCell<FrameSpec>,
    /// 視窗還在、這一層也還在。
    installed: Cell<bool>,
    on_error: Box<dyn Fn(CoreError)>,
}

impl CustomFrame {
    /// 在擁有視窗的執行緒上呼叫，最好在顯示之前。`on_error`：處理訊息時 panic，panic 不能穿過系統的回呼。
    pub fn install(window: WindowHandle, spec: FrameSpec, on_error: impl Fn(CoreError) + 'static) -> Result<Self> {
        let state =
            Rc::new(State { spec: RefCell::new(spec), installed: Cell::new(true), on_error: Box::new(on_error) });
        // SAFETY: 程序的簽章正確。這一份 `Rc` 交給視窗，由 WM_NCDESTROY 或 `drop` 收回。
        let installed = unsafe {
            SetWindowSubclass(
                window.hwnd(),
                Some(subclass_procedure),
                SUBCLASS_ID,
                Rc::into_raw(state.clone()) as usize,
            )
        };
        if installed == 0 {
            // SAFETY: 沒有交出去，收回剛剛那一份。
            unsafe { Rc::decrement_strong_count(Rc::as_ptr(&state)) };
            return Err(os_error::last());
        }
        let frame = Self { window, state };
        frame.apply();
        Ok(frame)
    }

    pub fn update(&self, spec: FrameSpec) {
        if *self.state.spec.borrow() != spec {
            self.state.spec.replace(spec);
            self.apply();
        }
    }

    /// 讓 Windows 重新問一次外框的大小與樣式。
    fn apply(&self) {
        let window = self.window.hwnd();
        // SAFETY: 視窗屬於這個執行緒；延伸樣式原樣寫回去，要加的旗標由 WM_STYLECHANGING 加上。
        unsafe {
            SetWindowLongPtrW(window, GWL_EXSTYLE, GetWindowLongPtrW(window, GWL_EXSTYLE));
            let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
            SetWindowPos(window, std::ptr::null_mut(), 0, 0, 0, 0, flags);
        }
    }
}

impl Drop for CustomFrame {
    fn drop(&mut self) {
        if self.state.installed.replace(false) {
            // SAFETY: 這一層還在，視窗屬於這個執行緒。移除之後不會再呼叫，收回視窗的那一份狀態。
            unsafe {
                RemoveWindowSubclass(self.window.hwnd(), Some(subclass_procedure), SUBCLASS_ID);
                Rc::decrement_strong_count(Rc::as_ptr(&self.state));
            }
        }
    }
}

unsafe extern "system" fn subclass_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    state: usize,
) -> LRESULT {
    let state = state as *const State;
    if message == WM_NCDESTROY {
        // SAFETY: 指標來自 `install` 的 `Rc::into_raw`；`installed` 還是 true 時這一份還沒收回。
        unsafe {
            RemoveWindowSubclass(window, Some(subclass_procedure), SUBCLASS_ID);
            if (*state).installed.replace(false) {
                Rc::decrement_strong_count(state);
            }
            return DefSubclassProc(window, message, wparam, lparam);
        }
    }
    // 處理途中 `CustomFrame` 可能被丟掉，所以自己也握一份。
    // SAFETY: 同上，計數至少是 1。
    let state = unsafe {
        Rc::increment_strong_count(state);
        Rc::from_raw(state)
    };
    let mut answer = None;
    let outcome = attempt(|| {
        // SAFETY: 訊息原樣傳進去，由系統保證 `lparam` 指向的結構在處理期間有效。
        answer = unsafe { state.handle(window, message, wparam, lparam) };
        Ok(())
    });
    if let Err(error) = outcome {
        let _ = attempt(|| {
            (state.on_error)(error);
            Ok(())
        });
    }
    // SAFETY: 不處理的訊息原樣交給下一層。
    answer.unwrap_or_else(|| unsafe { DefSubclassProc(window, message, wparam, lparam) })
}

impl State {
    /// # Safety
    /// 參數要是系統送來的那一則訊息。
    unsafe fn handle(&self, window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match message {
            WM_NCCALCSIZE if wparam != 0 => {
                // SAFETY: `wparam` 不是 0 時 `lparam` 一定指向 NCCALCSIZE_PARAMS，這時沒有別人在用。
                self.client_area(window, unsafe { &mut *(lparam as *mut NCCALCSIZE_PARAMS) });
                Some(0)
            }
            WM_NCHITTEST => self.hit_test(window, lparam),
            // UI 套件改樣式時會照自己的旗標整個重寫，沒有這兩個旗標；在這裡補上，就不會被洗掉。
            WM_STYLECHANGING if wparam as i32 == GWL_EXSTYLE => {
                let required = self.spec.borrow().required_extended_style();
                if required != 0 {
                    // SAFETY: 這則訊息的 `lparam` 一定指向 STYLESTRUCT，處理期間可以改 `styleNew`。
                    let style = unsafe { &mut *(lparam as *mut STYLESTRUCT) };
                    style.styleNew = (style.styleNew | required) & !WS_EX_APPWINDOW;
                }
                None
            }
            // Alt+空白鍵開系統選單：winit 收下這個鍵就不往下傳，直接交給系統。
            // SAFETY: 原樣交給系統的預設處理。
            WM_SYSKEYDOWN if wparam == usize::from(VK_SPACE) => {
                Some(unsafe { DefWindowProcW(window, message, wparam, lparam) })
            }
            _ => None,
        }
    }

    fn hit_test(&self, window: HWND, lparam: LPARAM) -> Option<LRESULT> {
        let handle = WindowHandle::from_hwnd(window)?;
        // 看得到的範圍，不是視窗的範圍：最大化時視窗的邊框在螢幕外面。
        let area = window_control::client_bounds(handle)?;
        // 低 16 位元是 x、高 16 位元是 y。
        let coordinate = |shift: u32| i32::from((lparam >> shift) as u16 as i16);
        let point = Point { x: coordinate(0) - area.left, y: coordinate(COORDINATE_BITS) - area.top };
        let maximized = window_control::show_state(handle) == ShowState::Maximized;
        let scale = display::window_scale(handle);
        let part = self.spec.borrow().part_at(point, area.width(), area.height(), scale, maximized);
        Some(part.hit_test() as LRESULT)
    }

    /// 自己畫的範圍：平常是整個視窗，沒有系統的標題列與邊框。
    ///
    /// 最大化時 Windows 一律讓視窗比工作區大一圈（邊框推到螢幕外；就算在 WM_GETMINMAXINFO 填剛好的大小也一樣，
    /// 2026-12-24 在 Windows 11 實測），所以在這裡縮回工作區，才不會蓋住工作列（同 C# 版）。
    fn client_area(&self, window: HWND, area: &mut NCCALCSIZE_PARAMS) {
        // SAFETY: 只查詢；處理這則訊息時最大化的旗標已經設好了。
        if unsafe { IsZoomed(window) } == 0 {
            return;
        }
        let proposed = Rect::from(area.rgrc[0]);
        // 用新的位置找螢幕：視窗自己的位置還是舊的。
        let middle = Point { x: proposed.left + proposed.width() / 2, y: proposed.top + proposed.height() / 2 };
        if let Some(monitor) = display::monitor_at(middle) {
            area.rgrc[0] = display::maximized_area(&monitor).into();
        }
    }
}

#[cfg(test)]
mod tests;
