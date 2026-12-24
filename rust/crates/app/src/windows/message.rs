//! 確認、錯誤與授權三個對話框共用的：訊息的狀態、鍵盤捲動與複製。

use iigy_presenter::dialogs::{DialogEffect, ScrollStep};

use crate::ui;

/// 按鍵當下訊息的樣子；三個對話框的 `.slint` 屬性相同。
macro_rules! state_of {
    ($ui:expr) => {
        iigy_presenter::dialogs::MessageState {
            scrollable: $ui.get_message_scrollable(),
            focused: $ui.get_message_focused(),
            has_selection: $ui.get_message_has_selection(),
        }
    };
}
pub(super) use state_of;

/// `.slint` 檔的捲動方式；不是捲動時是 `None`。
pub(super) fn scroll_of(effect: &DialogEffect) -> Option<ui::ScrollStep> {
    let DialogEffect::Scroll(step) = effect else { return None };
    Some(match step {
        ScrollStep::LineUp => ui::ScrollStep::LineUp,
        ScrollStep::LineDown => ui::ScrollStep::LineDown,
        ScrollStep::PageUp => ui::ScrollStep::PageUp,
        ScrollStep::PageDown => ui::ScrollStep::PageDown,
        ScrollStep::ToTop => ui::ScrollStep::ToTop,
        ScrollStep::ToBottom => ui::ScrollStep::ToBottom,
    })
}
