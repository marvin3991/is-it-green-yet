//! 每個視窗一個模組，各自管自己的 `.slint` 檔。
//!
//! 每個模組都是同樣的三段，照 [`main_list`]（最完整的例子）寫：
//!
//! 1. **畫**：一個結構握著視窗（或主視窗的一部分）與上一次畫的內容，`refresh(…)` 拿畫面邏輯的 `view()`，
//!    只把變了的屬性設進 `.slint` 檔的 global。
//! 2. **事件**：一個 `…Event` 列舉。`connect(…)` 把 `.slint` 檔的 callback 接成 `events.send(…)`，不做別的事。
//! 3. **處理**：`impl App` 裡的 `on_…`（事件）、`run_…`（畫面邏輯要的動作）與 `…_key_down`。
//!    `refresh` 由 [`crate::app::App::handle`] 在每件事之後統一呼叫，這裡不必自己叫。
//!
//! 清單另外多一塊：捲動時當場決定要建立哪些列，見 [`main_list`] 的說明。

mod confirm;
mod error;
mod main_header;
mod main_list;
mod main_window;
mod message;
mod notices;
mod repo_manager;
mod settings;
mod toast;

pub use confirm::Confirm;
pub use error::ErrorWindow;
pub use main_header::{Header, HeaderEvent, HeaderState};
pub use main_list::{MenuAnchor, RunList, RunListEvent, RunListState};
pub use main_window::{Main, MainUi};
pub use notices::{Notices, NoticesEvent};
pub use repo_manager::{RepoManager, RepoManagerEvent};
pub use settings::{Settings, SettingsEvent};
pub use toast::{Toast, ToastEvent, ToastUi};

use iigy_core::tuning;
use iigy_win::custom_frame::{CaptionButtons, FrameSpec};
use iigy_win::tray_image::Color;
use slint::SharedString;

/// 只有一行的地方用的文字：換行變成空白。workflow 的名稱是使用者寫在 YAML 裡的，`name: >` 的寫法結尾就有一個換行；
/// 照畫的話會變成兩行，擠在一行的高度裡。
pub(crate) fn on_one_line(text: &str) -> SharedString {
    text.replace("\r\n", " ").replace(['\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}'], " ").into()
}

/// `Brush.Border`：用中視窗的框線（ui/theme.slint 的 `Look.border`）。
pub(crate) const BORDER: Color = Color { red: 0x5A, green: 0x6F, blue: 0x7C };

/// 有標題列、可以縮放的視窗（主視窗、設定、repo 管理、授權）。`buttons` 是標題列右邊的按鈕有幾顆，含 ✕。
pub(crate) fn resizable_frame(buttons: u32) -> FrameSpec {
    /// ui/theme.slint 的 `Look.title-bar`、`Look.icon-button`、`Look.title-bar-right` 與 `Look.border-width`。
    const TITLE_BAR: f64 = 44.0;
    const BUTTON_SIDE: f64 = 36.0;
    const BUTTONS_RIGHT: f64 = 6.0;
    const EDGE: f64 = 1.0;
    FrameSpec {
        caption_height: TITLE_BAR + EDGE,
        caption_buttons: Some(CaptionButtons {
            count: buttons,
            side: BUTTON_SIDE,
            right: BUTTONS_RIGHT + EDGE,
            top: EDGE,
        }),
        resize_border: tuning::RESIZE_BORDER,
        no_activate_tool_window: false,
    }
}
