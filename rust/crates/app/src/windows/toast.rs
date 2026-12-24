//! 提示視窗（ui/toast.slint）：不搶焦點、最上層、不在工作列。要顯示時才建立，隱藏就是丟掉。

use iigy_core::Result;
use iigy_core::notifications::ToastTone;
use iigy_presenter::app_host::AppHost;
use iigy_presenter::toast::{
    ICON_FAILED_CONTEXT, SHOW_FAILED_CONTEXT, ToastEffect, ToastView, ToastWindow, header_icon_frame,
};
use iigy_presenter::window_host::WindowHost;
use iigy_win::custom_frame::FrameSpec;
use iigy_win::tray_image::{self, Color};
use iigy_win::{HiddenWindow, UiTimer};
use slint::{ComponentHandle, Global, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

use super::on_one_line;
use crate::app::App;
use crate::app_window::{AppWindow, Placement, WindowId, WindowNotice, WindowSpec, platform_error};
use crate::events::{Event, Events, Opener};
use crate::outside::Outside;
use crate::shell::APP_ICON;
use crate::ui;

/// 使用者在提示上做的事。
#[derive(Debug, PartialEq, Eq)]
pub enum ToastEvent {
    HoverChanged(bool),
    /// 在空白處按下、放開左鍵。
    FramePressed,
    FrameReleased,
    /// 點了第幾行。
    LineClicked(usize),
    CloseClicked,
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

    pub fn refresh(&mut self, host: &AppHost) -> Result<()> {
        match self.logic.view() {
            Some(view) => {
                let window = match &mut self.window {
                    Some(window) => window,
                    None => self.window.insert(ToastUi::new(&self.events)?),
                };
                // 讀不到圖示時不顯示圖示，提示照常。
                if let Err(error) = window.refresh_icon() {
                    host.error_log().write(ICON_FAILED_CONTEXT, &error);
                }
                window.refresh(&view)?;
            }
            None => self.window = None,
        }
        self.timer.set(self.logic.next_tick())
    }
}

pub struct ToastUi {
    pub window: AppWindow<ui::ToastWindow>,
    shown: Option<ToastView>,
    /// 上一次量標題、挑圖示時的縮放比例；移到比例不同的螢幕時要重來。
    title_scale: f32,
    icon_scale: Option<f32>,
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
        connect(window.ui(), events);
        Ok(Self { window, shown: None, title_scale: 0.0, icon_scale: None })
    }

    /// 標頭的 App 圖示：照現在的縮放比例挑 app.ico 裡夠大的那一格，畫成剛好的大小，不會糊。失敗也只試一次。
    pub fn refresh_icon(&mut self) -> Result<()> {
        let scale = self.window.ui().window().scale_factor();
        if self.icon_scale.replace(scale) == Some(scale) {
            return Ok(());
        }
        let pixels = f64::from(ICON_SIDE * scale);
        let Some(frame) = header_icon_frame(&tray_image::frame_sizes(APP_ICON)?, pixels) else { return Ok(()) };
        let image = tray_image::render_frame(APP_ICON, frame, pixels.round() as i32)?;
        let side = image.size() as u32;
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(side, side);
        for (target, [blue, green, red, alpha]) in buffer.make_mut_slice().iter_mut().zip(image.pixels()) {
            *target = Rgba8Pixel { r: *red, g: *green, b: *blue, a: *alpha };
        }
        ui::ToastData::get(self.window.ui()).set_icon(slint::Image::from_rgba8_premultiplied(buffer));
        Ok(())
    }

    pub fn refresh(&mut self, view: &ToastView) -> Result<()> {
        let ui = self.window.ui();
        let data = ui::ToastData::get(ui);
        let scale = ui.window().scale_factor();
        let old = self.shown.as_ref();
        if old.is_none_or(|old| old.title != view.title) || self.title_scale != scale {
            self.title_scale = scale;
            data.set_title_width(title_width(ui, &view.title)?);
        }
        if old == Some(view) {
            return Ok(());
        }
        ui.set_window_title(view.app_name.into());
        data.set_app_name(view.app_name.into());
        data.set_icon_name(view.app_icon_name.into());
        data.set_close_label(view.close_text.into());
        data.set_title((&view.title).into());
        if old.is_none_or(|old| old.lines != view.lines) {
            let lines = view.lines.iter().map(|line| on_one_line(line));
            data.set_lines(ModelRc::new(VecModel::from_iter(lines)));
        }
        data.set_more_text(view.more_text.as_deref().unwrap_or_default().into());
        // 視窗自己的方角框線與 Windows 的圓角框線同色。
        let border = border_of(view.tone);
        ui.set_border_color(slint::Color::from_rgb_u8(border.red, border.green, border.blue));
        self.window.set_border(border);
        self.shown = Some(view.clone());
        Ok(())
    }
}

fn connect(ui: &ui::ToastWindow, events: &Events) {
    let data = ui::ToastData::get(ui);
    let send = || {
        let events = events.clone();
        move |event| events.send(Event::Toast(event))
    };
    let hover = send();
    data.on_hover_changed(move |over| hover(ToastEvent::HoverChanged(over)));
    let pressed = send();
    data.on_frame_pressed(move || pressed(ToastEvent::FramePressed));
    let released = send();
    data.on_frame_released(move || released(ToastEvent::FrameReleased));
    let line = send();
    data.on_line_clicked(move |index| line(ToastEvent::LineClicked(usize::try_from(index).unwrap_or_default())));
    let close = send();
    data.on_close_clicked(move || close(ToastEvent::CloseClicked));
}

/// 標頭圖示的邊長（ui/theme.slint 的 `Look.icon`）。
const ICON_SIDE: f32 = 16.0;

/// 標題要多寬：放得下一行時是那一行；放不下時照最大寬度換行，取最長的那一行，提示才會和 WPF 的 `SizeToContent` 一樣
/// 貼著文字，右邊不多留。`.slint` 檔只問得到不換行的寬度，所以先找出第二行從哪裡開始，再分別量。
fn title_width(ui: &ui::ToastWindow, title: &str) -> Result<f32> {
    let single = ui.invoke_measure_title(title.into());
    if single <= ui.get_max_content() {
        return Ok(single);
    }
    let breaker = ui::TitleBreaker::new().map_err(platform_error)?;
    let scale_factor = ui.window().scale_factor();
    breaker.window().dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor });
    breaker.set_text_width(ui.get_max_content());
    breaker.set_text(title.into());
    let on_first_line =
        |offset: usize| i32::try_from(offset).is_ok_and(|offset| breaker.invoke_measure_line(offset) <= 0.0);
    let starts: Vec<usize> = title.char_indices().map(|(offset, _)| offset).collect();
    let Some(second) = starts.get(starts.partition_point(|offset| on_first_line(*offset))) else { return Ok(single) };
    let (first, second) = title.split_at(*second);
    Ok([first.trim_end(), second].map(|line| ui.invoke_measure_title(line.into())).into_iter().fold(0.0, f32::max))
}

/// `Brush.Danger`、`Brush.Accent` 與 `Brush.Text.Muted`（ui/theme.slint）。
fn border_of(tone: ToastTone) -> Color {
    match tone {
        ToastTone::Failure => Color { red: 0xFF, green: 0x7B, blue: 0x79 },
        ToastTone::Success => Color { red: 0x4F, green: 0xC3, blue: 0xB6 },
        ToastTone::Neutral => Color { red: 0x94, green: 0xA2, blue: 0xAC },
    }
}

impl ToastEvent {
    /// 交給畫面邏輯；回傳還要 App 做的。
    pub fn apply(self, logic: &mut ToastWindow, host: &dyn WindowHost) -> Option<ToastEffect> {
        match self {
            Self::HoverChanged(true) => logic.pointer_entered(),
            Self::HoverChanged(false) => logic.pointer_left(),
            Self::FramePressed => logic.frame_pressed(),
            Self::FrameReleased => return logic.frame_released(host),
            Self::LineClicked(index) => return logic.line_clicked(host, index),
            Self::CloseClicked => logic.close_clicked(host),
        }
        None
    }
}

impl App {
    pub(crate) fn on_toast(&mut self, event: ToastEvent) {
        let Some(toast) = &mut self.ui.toast else { return };
        let effect = event.apply(&mut toast.logic, &self.host);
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
