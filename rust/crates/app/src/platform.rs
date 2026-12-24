//! 選 Slint 的繪圖方式，並讓畫圖途中的 panic 不會結束整個程式。

use std::cell::Cell;

use iigy_core::Result;
use iigy_core::error::attempt;
use slint::winit_030::winit::event::{StartCause, WindowEvent};
use slint::winit_030::winit::event_loop::{ActiveEventLoop, ControlFlow, DeviceEvents};
use slint::winit_030::winit::window::{Window as WinitWindow, WindowId as WinitWindowId};
use slint::winit_030::{CustomApplicationHandler, EventResult, WinitWindowAccessor};

use crate::app_window::{platform_error, window_attributes};
use crate::events::{Event, Events};
use crate::fonts;

/// 建立第一個視窗之前呼叫，之後再呼叫不做事。只用 CPU 畫：顯示卡的驅動程式會多占很多記憶體。
pub fn select(events: &Events) -> Result<()> {
    thread_local!(static SELECTED: Cell<bool> = const { Cell::new(false) });
    if SELECTED.get() {
        return Ok(());
    }
    slint::BackendSelector::new()
        .backend_name("winit".to_owned())
        .renderer_name("software".to_owned())
        .with_winit_window_attributes_hook(window_attributes)
        .with_winit_custom_application_handler(Guard { events: events.clone() })
        .select()
        .map_err(platform_error)?;
    SELECTED.set(true);
    fonts::install();
    Ok(())
}

/// 捲動直接到位（同 WPF）。Slint 預設用一段動畫捲過去，每一格都要用 CPU 重畫整頁；只有 Windows 的「動畫效果」關著時不做。
///
/// Slint 啟動時與每次視窗變成用中時會重讀那個設定，所以這兩個時候都要呼叫。
pub(crate) fn scroll_at_once(window: &slint::Window) {
    let context = slint::private_unstable_api::re_exports::WindowInner::from_pub(window).context();
    context.set_motion_preference(i_slint_core::MotionPreference::Reduced);
}

/// Slint 處理視窗訊息時（包括畫圖）如果 panic，winit 會結束訊息迴圈，而且同一個行程不能再開一個。
/// 所以每一則都自己交給 Slint 處理、自己攔，錯誤排進佇列。
struct Guard {
    events: Events,
}

impl Guard {
    fn attempt(&self, work: impl FnOnce() -> Result<()>) {
        if let Err(error) = attempt(work) {
            drawing_failed();
            self.events.send(Event::DrawingFailed(error));
        }
    }
}

thread_local! {
    static DRAWING_FAILURES: Cell<u32> = const { Cell::new(0) };
}

/// 到目前為止失敗過幾次：變了的話，視窗的點陣圖可能沒有建成。
pub(crate) fn drawing_failures() -> u32 {
    DRAWING_FAILURES.get()
}

pub(crate) fn drawing_failed() {
    DRAWING_FAILURES.set(DRAWING_FAILURES.get().wrapping_add(1));
}

impl CustomApplicationHandler for Guard {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) -> EventResult {
        // 用不到原始的滑鼠與鍵盤輸入：預設會收，滑鼠在別的地方動也會叫醒這個執行緒。
        event_loop.listen_device_events(DeviceEvents::Never);
        EventResult::Propagate
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _: WinitWindowId,
        _: Option<&WinitWindow>,
        window: Option<&slint::Window>,
        event: &WindowEvent,
    ) -> EventResult {
        let Some(window) = window else {
            // 已經關掉的視窗。
            return EventResult::Propagate;
        };
        self.attempt(|| window.dispatch_winit_window_event(event_loop, event).map_err(platform_error));
        EventResult::PreventDefault
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, _: StartCause) -> EventResult {
        // 同 Slint 原本做的事，只是多一層攔截：計時器與動畫的 panic 也不能結束訊息迴圈。
        event_loop.set_control_flow(ControlFlow::Wait);
        self.attempt(|| {
            slint::platform::update_timers_and_animations();
            Ok(())
        });
        EventResult::PreventDefault
    }
}
