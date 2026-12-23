//! 錯誤、確認與授權對話框的內容與按鍵（ErrorDialog、ConfirmDialog、NoticesDialog、DialogMessageKeys）。
//!
//! 三個對話框的訊息都是唯讀、可以選取複製的文字，不是 Tab 停駐點：Tab 只在按鈕之間移動，同系統 MessageBox。
//! 按鍵都先交給對話框的 `key_down`，照回傳的 [`DialogEffect`] 做事。

use iigy_core::NEW_LINE;
use iigy_core::embedded_notices;
use iigy_core::localization::write_text::ConfirmText;
use iigy_core::localization::{self, TextTable};

use crate::keyboard::{Key, KeyOutcome, Modifiers};

// ── 按鍵 ───────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollStep {
    LineUp,
    LineDown,
    PageUp,
    PageDown,
    ToTop,
    ToBottom,
}

/// 對話框要 UI 做的事。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogEffect {
    /// 捲動訊息。
    Scroll(ScrollStep),
    /// 把這段文字放進剪貼簿。剪貼簿被別的程式佔用時不顯示錯誤、也不重試：對話框裡不再疊另一個錯誤，稍後再按一次即可。
    Copy(String),
    /// 關閉對話框。確認對話框的 `true` 是執行、`false` 是「不要」；只有一顆按鈕的對話框一律是 `true`。
    Close(bool),
}

/// 按鍵當下訊息的樣子。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MessageState {
    /// 訊息超過看得見的高度，可以捲動。
    pub scrollable: bool,
    /// 鍵盤焦點在訊息上。
    pub focused: bool,
    /// 訊息裡有選取文字。
    pub has_selection: bool,
}

/// 三個對話框共用的按鍵；`None` 時按鍵照常交給焦點所在的元件。
///
/// - ↑／↓ 捲一行、PageUp／PageDown 捲一頁、Home／End（含 Ctrl）到頭尾，不論焦點在按鈕還是訊息。訊息不是 Tab 停駐點，
///   開啟時焦點也在按鈕，只用鍵盤的人原本捲不到超出最大高度的部分。加 Shift 的鍵（延伸選取）照常交給訊息。
/// - Ctrl+C 複製標題與整段訊息（同系統 MessageBox）；焦點在訊息、又有選取文字時，交給訊息複製選取的部分。
///   訊息失去焦點後選取範圍還在、但畫面上看不到，這時使用者以為沒有選取，所以也複製整段。
fn message_key(
    key: Key,
    modifiers: Modifiers,
    title: &str,
    message: &str,
    state: MessageState,
) -> Option<DialogEffect> {
    if state.scrollable
        && let Some(step) = scroll_step(key, modifiers)
    {
        return Some(DialogEffect::Scroll(step));
    }

    let copies_all = key == Key::C && modifiers == Modifiers::CONTROL && !(state.focused && state.has_selection);
    copies_all.then(|| DialogEffect::Copy([title, NEW_LINE, message].concat()))
}

/// 只有一顆按鈕的對話框：Enter 與 Esc 都關閉，不論焦點在哪裡（C# 的 IsDefault＋IsCancel）。
fn single_button_key(
    key: Key,
    modifiers: Modifiers,
    title: &str,
    message: &str,
    state: MessageState,
) -> KeyOutcome<DialogEffect> {
    let closes = || matches!(key, Key::Enter | Key::Escape).then_some(DialogEffect::Close(true));
    outcome(message_key(key, modifiers, title, message, state).or_else(closes))
}

fn outcome(effect: Option<DialogEffect>) -> KeyOutcome<DialogEffect> {
    KeyOutcome { handled: effect.is_some(), effect }
}

fn scroll_step(key: Key, modifiers: Modifiers) -> Option<ScrollStep> {
    match (key, modifiers) {
        (Key::Up, Modifiers::NONE) => Some(ScrollStep::LineUp),
        (Key::Down, Modifiers::NONE) => Some(ScrollStep::LineDown),
        (Key::PageUp, Modifiers::NONE) => Some(ScrollStep::PageUp),
        (Key::PageDown, Modifiers::NONE) => Some(ScrollStep::PageDown),
        (Key::Home, Modifiers::NONE | Modifiers::CONTROL) => Some(ScrollStep::ToTop),
        (Key::End, Modifiers::NONE | Modifiers::CONTROL) => Some(ScrollStep::ToBottom),
        _ => None,
    }
}

// ── 錯誤對話框 ───────────────────────────────────────────────────────

/// 錯誤對話框：取代系統 MessageBox，由 `ErrorBox::dialog_view` 建立；顯示失敗時 App 退回系統 MessageBox。
/// 只有一顆按鈕，開啟時焦點在它上面；Enter、Esc 與點按都關閉。第一次畫出來時播系統的錯誤音效（`MB_ICONERROR`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorDialogView {
    pub title: String,
    pub message: String,
    /// 訊息的報讀名稱。
    pub message_name: String,
    pub ok_label: String,
}

impl ErrorDialogView {
    pub fn new(title: impl Into<String>, message: impl Into<String>) -> Self {
        let text = texts();
        Self {
            title: title.into(),
            message: message.into(),
            message_name: text.dialog_error_message.to_owned(),
            ok_label: text.common_ok.to_owned(),
        }
    }

    /// 開著的時候換了語言：按鈕與報讀名稱換成新的語言，標題與訊息是當時的內容。
    pub fn refresh_language(&mut self) {
        *self = Self::new(std::mem::take(&mut self.title), std::mem::take(&mut self.message));
    }

    pub fn key_down(&self, key: Key, modifiers: Modifiers, state: MessageState) -> KeyOutcome<DialogEffect> {
        single_button_key(key, modifiers, &self.title, &self.message, state)
    }
}

// ── 確認對話框 ───────────────────────────────────────────────────────

/// 執行按鈕的樣式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmTone {
    /// 取消類。
    Danger,
    /// 重跑類。
    Accent,
}

/// 確認對話框的兩顆按鈕。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConfirmButton {
    /// 左邊的「不要」；開啟時焦點在這裡，按 Enter 才不會誤觸執行。
    #[default]
    Cancel,
    Confirm,
}

/// 寫入的確認對話框（第二階段 spec §9.2）。不放錯誤圖示、不播音效。
/// 文字在按下選單項目的當下組好，開著時切換語言不更新。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmDialogView {
    pub title: String,
    pub message: String,
    /// 訊息的報讀名稱：錯誤對話框用「錯誤訊息」，這裡用對話框的問題本身。
    pub message_name: String,
    pub cancel_label: String,
    pub confirm_label: String,
    pub confirm_tone: ConfirmTone,
}

impl ConfirmDialogView {
    pub fn new(text: &ConfirmText) -> Self {
        /// 訊息裡「是哪一筆」與說明之間空一行（同錯誤訊息的分段）。
        const PARAGRAPH_BREAK: &str = "\n\n";
        Self {
            title: text.title.to_owned(),
            message: [&text.target, PARAGRAPH_BREAK, &text.body].concat(),
            message_name: text.title.to_owned(),
            cancel_label: text.cancel_label.to_owned(),
            confirm_label: text.confirm_label.to_owned(),
            confirm_tone: if text.danger { ConfirmTone::Danger } else { ConfirmTone::Accent },
        }
    }

    /// `focused` 是焦點所在的按鈕；焦點在訊息上時是 `None`，這時按 Enter 沒有作用（執行按鈕不是預設按鈕）。
    /// Esc 一律是「不要」。
    pub fn key_down(
        &self,
        key: Key,
        modifiers: Modifiers,
        focused: Option<ConfirmButton>,
        state: MessageState,
    ) -> KeyOutcome<DialogEffect> {
        let answer = || match (key, focused) {
            (Key::Escape, _) | (Key::Enter, Some(ConfirmButton::Cancel)) => Some(DialogEffect::Close(false)),
            (Key::Enter, Some(ConfirmButton::Confirm)) => Some(DialogEffect::Close(true)),
            _ => None,
        };
        outcome(message_key(key, modifiers, &self.title, &self.message, state).or_else(answer))
    }
}

// ── 授權與第三方聲明 ─────────────────────────────────────────────────

/// 授權與第三方聲明（設定頁最下方的入口）：LICENSE 與第三方聲明的全文，不翻譯。
/// 可以縮放（大小同設定頁）；開啟時焦點在「關閉」，Enter、Esc、點按與 ✕ 都關閉，回到設定頁，不影響尚未儲存的變更。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticesDialogView {
    pub title: String,
    pub message: String,
    /// 內文的報讀名稱。
    pub message_name: String,
    /// 右下角的按鈕，也是 ✕ 的報讀名稱與 tooltip。
    pub close_label: String,
}

impl NoticesDialogView {
    pub fn new() -> Self {
        Self::with_message(embedded_notices::read_all())
    }

    /// 開著的時候換了語言。
    pub fn refresh_language(&mut self) {
        *self = Self::with_message(std::mem::take(&mut self.message));
    }

    pub fn key_down(&self, key: Key, modifiers: Modifiers, state: MessageState) -> KeyOutcome<DialogEffect> {
        single_button_key(key, modifiers, &self.title, &self.message, state)
    }

    fn with_message(message: String) -> Self {
        let text = texts();
        Self {
            title: text.settings_notices.to_owned(),
            message,
            message_name: text.settings_notices_full_text.to_owned(),
            close_label: text.common_close.to_owned(),
        }
    }
}

impl Default for NoticesDialogView {
    fn default() -> Self {
        Self::new()
    }
}

/// 目前語言的字串表（C# 的 `Loc.Texts`）。
fn texts() -> &'static TextTable {
    localization::of(localization::current())
}
