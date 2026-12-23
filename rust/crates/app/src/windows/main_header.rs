//! 主視窗清單以外的部分：標題列、橫幅、摘要與自動更新、篩選列、空狀態、訊息條，以及它們的下拉（ui/main/header.slint）。

use iigy_presenter::main_window::keyboard::FocusTarget;
use iigy_presenter::main_window::view::{MainView, TitleBarView};
use slint::Global;

use crate::app::App;
use crate::events::{Event, Events};
use crate::ui;

/// 使用者在這一區做的事。
#[derive(Debug)]
pub enum HeaderEvent {
    CloseClicked,
}

/// 主視窗收到系統匣之後還要記得的（篩選與搜尋文字在畫面邏輯裡，不必記）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeaderState {}

/// 上一次畫的內容。
#[derive(Default)]
pub struct Header {
    title_bar: Option<TitleBarView>,
}

impl Header {
    /// `title` 是視窗的標題（試用版會標出來）。
    pub fn connect(ui: &ui::MainWindow, events: &Events, title: &str) -> Self {
        let data = ui::HeaderData::get(ui);
        data.set_title(title.into());
        let events = events.clone();
        data.on_close_clicked(move || events.send(Event::Header(HeaderEvent::CloseClicked)));
        Self::default()
    }

    pub fn refresh(&mut self, ui: &ui::MainWindow, view: &MainView) {
        let data = ui::HeaderData::get(ui);
        if self.title_bar.as_ref() != Some(&view.title_bar) {
            data.set_close_label(view.title_bar.close_label.into());
            self.title_bar = Some(view.title_bar.clone());
        }
    }

    /// 焦點在這一區需要特別處理的地方（搜尋框）時回傳，其他是 `None`。
    pub fn focus_target(&self, _: &ui::MainWindow) -> Option<FocusTarget> {
        None
    }

    /// 焦點移到搜尋框並選取全部文字。
    pub fn focus_search(&self, _: &ui::MainWindow) {}

    pub fn state(&self, _: &ui::MainWindow) -> HeaderState {
        HeaderState {}
    }

    pub fn restore(&self, _: &ui::MainWindow, _: &HeaderState) {}
}

impl App {
    pub(crate) fn on_header(&mut self, event: HeaderEvent) {
        match event {
            HeaderEvent::CloseClicked => self.close_main_window(),
        }
    }
}
