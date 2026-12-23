//! 主視窗的快速鍵（MainWindow.xaml.cs 的「鍵盤」；spec §10.12）。
//!
//! 只決定「這個鍵在這裡是什麼意思」。清單裡的方向鍵、Home／End、Tab 與輸入框自己的按鍵由 UI 套件處理。

/// 主視窗會處理的按鍵；其他的一律是 `Other`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    F5,
    F10,
    F,
    Enter,
    Escape,
    /// 鍵盤上的選單鍵（VK_APPS）。
    Menu,
    Other,
}

/// 按鍵當下按著的修飾鍵。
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

/// 鍵盤焦點在哪裡。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusTarget {
    SearchBox,
    /// 清單的一列本身（run id）。
    RunRow(i64),
    /// 某一列裡的按鈕或連結（run id）：Enter 是按下那顆按鈕，不是開啟 run。
    RowButton(i64),
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyIntent {
    /// 全量刷新。
    RefreshNow,
    /// 焦點移到搜尋框並選取全部文字。
    FocusSearch,
    ClearSearch,
    OpenRun(i64),
    /// 開啟這一列的右鍵選單。
    OpenRunMenu(i64),
}

/// 在焦點所在的元件之前處理；`None` 時按鍵照常交給它。選單或下拉開著時按鍵屬於它們，不要呼叫這裡。
pub fn key_intent(key: Key, modifiers: Modifiers, focus: FocusTarget) -> Option<KeyIntent> {
    match (key, modifiers, focus) {
        (Key::F5, Modifiers::NONE, _) => Some(KeyIntent::RefreshNow),
        (Key::F, Modifiers::CONTROL, _) => Some(KeyIntent::FocusSearch),
        // 搜尋框有焦點時清空；其他時候不做事（不收起視窗，避免誤觸）。
        (Key::Escape, _, FocusTarget::SearchBox) => Some(KeyIntent::ClearSearch),
        (Key::Enter, Modifiers::NONE, FocusTarget::RunRow(run_id)) => Some(KeyIntent::OpenRun(run_id)),
        (Key::F10, Modifiers::SHIFT, FocusTarget::RunRow(run_id) | FocusTarget::RowButton(run_id))
        | (Key::Menu, _, FocusTarget::RunRow(run_id) | FocusTarget::RowButton(run_id)) => {
            Some(KeyIntent::OpenRunMenu(run_id))
        }
        _ => None,
    }
}
