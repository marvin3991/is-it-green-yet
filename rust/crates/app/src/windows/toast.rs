//! 提示視窗（ui/toast.slint）：不搶焦點、最上層、不在工作列。要顯示時才建立，隱藏就是丟掉。

use iigy_core::Result;
use iigy_core::notifications::ToastTone;
use iigy_presenter::app_host::AppHost;
use iigy_presenter::toast::{SHOW_FAILED_CONTEXT, ToastEffect, ToastView, ToastWindow};
use iigy_win::custom_frame::FrameSpec;
use iigy_win::tray_image::Color;
use iigy_win::{HiddenWindow, UiTimer};
use slint::Global;

use crate::app::App;
use crate::app_window::{AppWindow, Placement, WindowId, WindowNotice, WindowSpec};
use crate::events::{Event, Events, Opener};
use crate::outside::Outside;
use crate::ui;

/// 使用者在提示上做的事。
#[derive(Debug)]
pub enum ToastEvent {
    HoverChanged(bool),
    /// 在空白處按下、放開左鍵。
    FramePressed,
    FrameReleased,
}

/// 提示，不論有沒有顯示。
pub struct Toast {
    pub logic: ToastWindow,
    pub window: Option<ToastUi>,
    events: Events,
    timer: UiTimer,
}

impl Toast {
    pub fn new(host: &AppHost, hidden_window: &HiddenWindow, events: &Events) -> Self {
        let ticks = events.clone();
        Self {
            logic: ToastWindow::new(host.time().clone()),
            window: None,
            events: events.clone(),
            timer: UiTimer::new(hidden_window, move || ticks.send(Event::Tick(WindowId::Toast))),
        }
    }

    pub fn refresh(&mut self) -> Result<()> {
        match self.logic.view() {
            Some(view) => {
                let window = match &mut self.window {
                    Some(window) => window,
                    None => self.window.insert(ToastUi::new(&self.events)?),
                };
                window.refresh(&view);
            }
            None => self.window = None,
        }
        self.timer.set(self.logic.next_tick())
    }
}

pub struct ToastUi {
    pub window: AppWindow<ui::ToastWindow>,
    shown: Option<ToastView>,
}

impl ToastUi {
    pub fn new(events: &Events) -> Result<Self> {
        let spec = WindowSpec {
            id: WindowId::Toast,
            frame: FrameSpec { no_activate_tool_window: true, ..FrameSpec::default() },
            border: None,
            owner: None,
            placement: Placement::BottomRight,
            modal: false,
        };
        let window = AppWindow::new(events, spec, ui::ToastWindow::new)?;
        let data = ui::ToastData::get(window.ui());
        let send = |event: fn(bool) -> ToastEvent| {
            let events = events.clone();
            move |value| events.send(Event::Toast(event(value)))
        };
        data.on_hover_changed(send(ToastEvent::HoverChanged));
        let pressed = send(|_| ToastEvent::FramePressed);
        data.on_frame_pressed(move || pressed(true));
        let released = send(|_| ToastEvent::FrameReleased);
        data.on_frame_released(move || released(true));
        Ok(Self { window, shown: None })
    }

    pub fn refresh(&mut self, view: &ToastView) {
        if self.shown.as_ref() == Some(view) {
            return;
        }
        let ui = self.window.ui();
        let data = ui::ToastData::get(ui);
        ui.set_window_title(view.app_name.into());
        data.set_title((&view.title).into());
        // 視窗自己的方角框線與 Windows 的圓角框線同色。
        let border = border_of(view.tone);
        ui.set_border_color(slint::Color::from_rgb_u8(border.red, border.green, border.blue));
        self.window.set_border(border);
        self.shown = Some(view.clone());
    }
}

/// `Brush.Danger`、`Brush.Accent` 與 `Brush.Text.Muted`（ui/theme.slint）。
fn border_of(tone: ToastTone) -> Color {
    match tone {
        ToastTone::Failure => Color { red: 0xFF, green: 0x7B, blue: 0x79 },
        ToastTone::Success => Color { red: 0x4F, green: 0xC3, blue: 0xB6 },
        ToastTone::Neutral => Color { red: 0x94, green: 0xA2, blue: 0xAC },
    }
}

impl App {
    pub(crate) fn on_toast(&mut self, event: ToastEvent) {
        let Some(toast) = &mut self.ui.toast else { return };
        let effect = match event {
            ToastEvent::HoverChanged(true) => {
                toast.logic.pointer_entered();
                None
            }
            ToastEvent::HoverChanged(false) => {
                toast.logic.pointer_left();
                None
            }
            ToastEvent::FramePressed => {
                toast.logic.frame_pressed();
                None
            }
            ToastEvent::FrameReleased => toast.logic.frame_released(&self.host),
        };
        if let Err(error) = self.run_toast(effect) {
            self.report(error);
        }
    }

    fn run_toast(&mut self, effect: Option<ToastEffect>) -> Result<()> {
        match effect {
            Some(ToastEffect::OpenLink(uri)) => self.ui.outside.push(Outside::OpenLink(Opener::Toast, uri)),
            Some(ToastEffect::OpenMainWindow) => self.open_main_window()?,
            None => {}
        }
        Ok(())
    }

    pub(crate) fn on_toast_notice(&mut self, serial: u32, notice: &WindowNotice) {
        let Some(toast) = &mut self.ui.toast else { return };
        let Some(window) = toast.window.as_mut().filter(|window| window.window.is(serial)) else { return };
        if matches!(notice, WindowNotice::CloseRequested) {
            // 別的程式要關掉它：只是收起來。
            return toast.logic.close_clicked(&self.host);
        }
        let shown = window.window.on_notice(notice);
        if matches!(notice, WindowNotice::Resized) {
            // 內容換了、大小跟著變：重新對齊右下角。
            window.window.place();
        }
        if let Err(error) = shown {
            self.toast_failed(&error);
        }
    }

    /// 提示失敗不跳對話框：通知可能接連進來，寫 error.log 並用橫幅提示一次。
    pub(crate) fn toast_failed(&mut self, error: &iigy_core::CoreError) {
        self.host.report_background_error(SHOW_FAILED_CONTEXT, error);
        if let Some(toast) = &mut self.ui.toast {
            toast.window = None;
            toast.logic.close_clicked(&self.host);
        }
    }
}
