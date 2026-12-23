//! 主視窗的 run 清單（ui/main/list.slint）。也是其他視窗模組的範本：`view()` 怎麼變成畫面、沒變的列怎麼不動、
//! 事件怎麼回來。

use iigy_presenter::main_window::keyboard::FocusTarget;
use iigy_presenter::main_window::list_width::ListMetrics;
use iigy_presenter::main_window::view::MainView;
use iigy_presenter::run_row_view_model::RunRowView;
use iigy_presenter::run_row_view_model::status_icon::{StatusGlyph, StatusIconView, StatusRing, StatusTone};
use slint::Global;

use crate::app::App;
use crate::events::{Event, Events};
use crate::rows::KeyedRows;
use crate::ui;

/// 使用者在清單裡做的事。列一律用「第幾列」：run id 是 64 位元，放不進 `.slint` 檔的整數。
#[derive(Debug)]
pub enum RunListEvent {
    Clicked {
        row: i32,
    },
    /// 清單的尺寸變了（第一次排版、調整視窗、捲軸出現或消失）。
    MetricsChanged(ListMetrics),
}

/// 主視窗收到系統匣之後還要記得的。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RunListState {
    /// 已經捲過的距離（邏輯像素，`.slint` 檔裡是負的）。
    pub content_y: f32,
}

/// 上一次畫的內容。
pub struct RunList {
    rows: KeyedRows<i64, RunRowView, ui::RunRow>,
    accessible_name: &'static str,
}

impl RunList {
    /// 接上模型與 callback；`.slint` 檔的 global 每個視窗一份，只要設一次。
    pub fn connect(ui: &ui::MainWindow, events: &Events) -> Self {
        let rows = KeyedRows::new();
        let data = ui::RunListData::get(ui);
        data.set_rows(rows.model());

        // callback 只排事件：這時可能正在處理別的事，見 `events`。
        let clicked = events.clone();
        data.on_row_clicked(move |row| clicked.send(Event::RunList(RunListEvent::Clicked { row })));
        let resized = events.clone();
        data.on_metrics_changed(move |viewport, list, bar_visible, bar, insets| {
            resized.send(Event::RunList(RunListEvent::MetricsChanged(ListMetrics {
                viewport_width: viewport.into(),
                scroll_bar_visible: bar_visible,
                scroll_bar_width: bar.into(),
                list_width: list.into(),
                row_insets: insets.into(),
            })));
        });
        Self { rows, accessible_name: "" }
    }

    pub fn refresh(&mut self, ui: &ui::MainWindow, view: &MainView) {
        let data = ui::RunListData::get(ui);
        let list = &view.run_list;
        // 固定的文字只在換語言時變。
        if self.accessible_name != list.accessible_name {
            self.accessible_name = list.accessible_name;
            data.set_accessible_name(list.accessible_name.into());
        }
        // 同一個 `Rc` 就是沒變：不重算、不通知，那一列上的焦點與提示都留著。
        self.rows.update(&list.rows, |row| row.run_id, row_of);
        // 選取的列在畫面邏輯裡用 run id 記，列的位置會變，所以每次都換算。
        data.set_selected(self.rows.position(list.selected_run_id));
    }

    /// 有沒有會轉的圖示。
    pub fn has_spinning_row(&self) -> bool {
        self.rows.iter().any(|row| row.icon.spins)
    }

    /// 第 `row` 列的 run id。
    pub fn run_at(&self, row: i32) -> Option<i64> {
        self.rows.at(row).map(|(run_id, _)| run_id)
    }

    /// 焦點在哪一列（或它的按鈕上）；不在清單裡時是 `None`。
    pub fn focus_target(&self, ui: &ui::MainWindow) -> Option<FocusTarget> {
        let data = ui::RunListData::get(ui);
        let run_id = self.run_at(data.get_focused_row())?;
        Some(if data.get_button_focused() { FocusTarget::RowButton(run_id) } else { FocusTarget::RunRow(run_id) })
    }

    pub fn state(&self, ui: &ui::MainWindow) -> RunListState {
        RunListState { content_y: ui::RunListData::get(ui).get_content_y() }
    }

    pub fn restore(&self, ui: &ui::MainWindow, state: &RunListState) {
        ui::RunListData::get(ui).set_content_y(state.content_y);
    }
}

fn row_of(row: &RunRowView) -> ui::RunRow {
    let icon = icon_of(row.icon);
    ui::RunRow {
        name: (&row.automation_name).into(),
        title: (&row.title).into(),
        meta: format!("{}{}{}{}", row.repo_name, row.workflow_segment, row.trigger_separator, row.trigger_text).into(),
        time: (&row.start_text).into(),
        duration: (&row.duration_text).into(),
        glyph: icon.glyph,
        tone: icon.tone,
        filled: icon.filled,
        arc: icon.arc,
        spins: icon.spins,
        state_label: row.state.label.as_ref().into(),
    }
}

/// 狀態圖示的 `.slint` 屬性。
struct Icon {
    glyph: ui::StatusGlyph,
    tone: ui::StatusTone,
    filled: bool,
    arc: bool,
    spins: bool,
}

fn icon_of(icon: StatusIconView) -> Icon {
    Icon {
        glyph: match icon.glyph {
            None => ui::StatusGlyph::None,
            Some(StatusGlyph::Check) => ui::StatusGlyph::Check,
            Some(StatusGlyph::Cross) => ui::StatusGlyph::Cross,
            Some(StatusGlyph::ClockHands) => ui::StatusGlyph::ClockHands,
            Some(StatusGlyph::Slash) => ui::StatusGlyph::Slash,
            Some(StatusGlyph::Dash) => ui::StatusGlyph::Dash,
            Some(StatusGlyph::Question) => ui::StatusGlyph::Question,
            Some(StatusGlyph::CenterDot) => ui::StatusGlyph::CenterDot,
        },
        tone: match icon.tone {
            StatusTone::Success => ui::StatusTone::Success,
            StatusTone::Failure => ui::StatusTone::Failure,
            StatusTone::Warning => ui::StatusTone::Warning,
            StatusTone::Muted => ui::StatusTone::Muted,
        },
        filled: icon.filled,
        arc: icon.ring == StatusRing::Arc,
        spins: icon.spins,
    }
}

impl App {
    pub(crate) fn on_run_list(&mut self, event: RunListEvent) {
        let Some(main) = &mut self.ui.main else { return };
        let Some(window) = &main.window else { return };
        match event {
            RunListEvent::Clicked { row } => {
                // 事件排隊期間清單可能變短了：找不到那一列就算了。
                if let Some(run_id) = window.list.run_at(row) {
                    main.logic.select_run(run_id);
                }
            }
            RunListEvent::MetricsChanged(metrics) => main.logic.set_list_metrics(&metrics),
        }
    }
}
