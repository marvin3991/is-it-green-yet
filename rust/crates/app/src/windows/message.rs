//! 確認、錯誤與授權三個對話框共用的：訊息的狀態、鍵盤捲動與複製。

use iigy_presenter::dialogs::{DialogEffect, MessageState, ScrollStep};
use slint::StyledText;

use crate::ui;

/// 訊息原文照寫，不解讀 Markdown 的記號。
pub(super) fn text_of(message: &str) -> StyledText {
    StyledText::from_plain_text(message)
}

/// Slint 的訊息失去焦點時會清掉選取範圍，所以有選取就是焦點在訊息上。
pub(super) fn state_of(scrollable: bool, has_selection: bool) -> MessageState {
    MessageState { scrollable, focused: has_selection, has_selection }
}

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
