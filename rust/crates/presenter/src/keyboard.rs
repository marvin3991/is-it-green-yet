//! 各視窗共用的按鍵型別。
//!
//! 每個視窗與對話框都有一個 `key_down`：UI 在交給焦點所在的元件之前先呼叫它。輸入法組字期間的按鍵（`VK_PROCESSKEY`）屬於輸入法，
//! 不要送進來，否則組字時按 Esc、Enter 會變成關閉視窗或按下預設按鈕。

/// 畫面邏輯會處理的按鍵；其他的一律是 `Other`，交給焦點所在的元件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Escape,
    /// 鍵盤上的選單鍵（`VK_APPS`）。
    Menu,
    F5,
    F10,
    C,
    F,
    Other,
}

/// 按鍵當下按著的修飾鍵（WPF 的 `ModifierKeys`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
    pub windows: bool,
}

impl Modifiers {
    pub const NONE: Self = Self { control: false, shift: false, alt: false, windows: false };
    pub const CONTROL: Self = Self { control: true, ..Self::NONE };
    pub const SHIFT: Self = Self { shift: true, ..Self::NONE };
}

/// 按鍵處理的結果；`E` 是那個視窗的動作。
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct KeyOutcome<E> {
    /// 已經處理，不要再交給焦點所在的元件。
    pub handled: bool,
    pub effect: Option<E>,
}

impl<E> KeyOutcome<E> {
    /// 不是這裡要的按鍵，照常交給焦點所在的元件。
    pub(crate) const IGNORED: Self = Self { handled: false, effect: None };

    pub(crate) fn handled(effect: impl Into<Option<E>>) -> Self {
        Self { handled: true, effect: effect.into() }
    }
}
