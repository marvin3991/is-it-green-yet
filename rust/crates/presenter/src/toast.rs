//! 提示視窗的內容、倒數與點擊（ToastWindow.xaml、ToastWindow.xaml.cs；spec §9.4）。
//!
//! 同一個視窗重複使用；提示還開著時收到新內容就換上新內容並重新計時。內容的合併（彙總、「還有 N 筆」）引擎已經做好，
//! 這裡整份換掉。App 的視窗要：不搶焦點（顯示時不啟用、點了也不啟用）、最上層、不出現在工作列、大小跟著內容，
//! 先量好大小、移到 [`toast_position`] 再顯示，不可以先顯示再移動（會在預設位置閃一下）。
//!
//! 用法：每次呼叫 `&mut self` 的方法之後執行回傳的 [`ToastEffect`]，再讀 [`ToastWindow::view`] 重畫、
//! 讀 [`ToastWindow::next_tick`] 重設計時器。只在 UI 執行緒使用。

use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::display::web_links;
use iigy_core::localization;
use iigy_core::logging::ErrorLog;
use iigy_core::notifications::{ToastContent, ToastTone};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_core::uri::Uri;

use crate::app_startup::APP_TITLE;
use crate::window_placement::PixelRect;

/// 停留時間的合理範圍：失敗與成功兩種可調範圍的聯集（spec §9.4：2–120 秒）。
const MIN_DURATION: TimeSpan = TimeSpan::from_secs(tuning::SUCCESS_TOAST_MIN_SECONDS as i64);
const MAX_DURATION: TimeSpan = TimeSpan::from_secs(tuning::FAILURE_TOAST_MAX_SECONDS as i64);

/// 離工作區右下角的距離（邏輯單位，同 SAM 的 16）。
const SCREEN_MARGIN: f64 = 16.0;

/// 顯示失敗時 error.log 的標題。通知可能接連進來，不跳對話框：App 用 `AppHost::report_background_error` 回報（spec §15）。
pub const SHOW_FAILED_CONTEXT: &str = "顯示通知提示";

/// 讀不到標頭的 App 圖示時 error.log 的標題；不顯示圖示，提示照常。
pub const ICON_FAILED_CONTEXT: &str = "讀取提示視窗的 App 圖示";

/// 提示上要顯示的東西。每一行是按鈕；「還有 N 筆」不是，點了算點空白處。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastView {
    /// 標頭：App 圖示旁邊的名稱。
    pub app_name: &'static str,
    /// App 圖示的報讀名稱，沒有的話報讀軟體會唸「沒有名稱的影像」。
    pub app_icon_name: &'static str,
    /// ✕ 的報讀名稱與 tooltip。
    pub close_text: &'static str,
    /// 最多兩行，超過的部分用省略號；tooltip 是同一份全文。
    pub title: String,
    /// 單筆時是內文一行；彙總時每行是一筆 run。
    pub lines: Vec<String>,
    pub more_text: Option<String>,
    /// 決定框線的顏色：失敗 Danger、成功 Accent、其他 Text Muted。
    pub tone: ToastTone,
}

/// 事件之後 App 要做的事。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastEffect {
    /// 用瀏覽器開啟（網址已經檢查過），做完把結果交給 [`ToastWindow::link_opened`]。
    OpenLink(Uri),
    /// 把主視窗叫到前景。提示已經關掉。
    OpenMainWindow,
}

/// 某個操作的結果：要做的事，以及提示是不是因此關掉了。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct ToastOutcome {
    pub effect: Option<ToastEffect>,
    /// 提示關掉了（時間到、✕、點了開啟）：App 隱藏視窗，並交給引擎 `EngineCommand::ToastDismissed`，
    /// 之後的通知另起一則，不再併入（spec §9.4）。先執行 `effect`。
    pub dismissed: bool,
}

impl ToastOutcome {
    const NOTHING: Self = Self { effect: None, dismissed: false };
}

pub struct ToastWindow {
    /// 連結不是 https://github.com/、或瀏覽器開不起來時寫一筆（spec §15）。
    error_log: Arc<ErrorLog>,
    /// 停留計時用單調時鐘。
    time: Arc<dyn TimeProvider>,
    /// 有內容就是正在顯示。
    content: Option<ToastContent>,
    /// 還剩多少停留時間；計時中時從 `countdown_started_at` 起算。
    remaining: TimeSpan,
    /// 計時中時是開始的單調時間戳；`None` 是暫停或沒有顯示。
    countdown_started_at: Option<i64>,
    pointer_over: bool,
    /// 滑鼠在框上按下（還沒放開）：放開時才算點了空白處。
    frame_pressed: bool,
    shutting_down: bool,
}

impl ToastWindow {
    pub fn new(error_log: Arc<ErrorLog>, time: Arc<dyn TimeProvider>) -> Self {
        Self {
            error_log,
            time,
            content: None,
            remaining: TimeSpan::ZERO,
            countdown_started_at: None,
            pointer_over: false,
            frame_pressed: false,
            shutting_down: false,
        }
    }

    /// 顯示提示，或把開著的提示換成新內容並重新計時。滑鼠正停在提示上時先不計時，移開才開始。
    pub fn present(&mut self, content: ToastContent) {
        if self.shutting_down {
            return;
        }

        let was_visible = self.is_visible();
        self.remaining = content.duration.clamp(MIN_DURATION, MAX_DURATION);
        self.countdown_started_at = None;
        self.content = Some(content);

        // 剛顯示時一律開始計時：游標剛好在那裡、還沒移動時不會有「移進」的事件。
        if !was_visible || !self.pointer_over {
            self.start_countdown();
        }
    }

    pub fn is_visible(&self) -> bool {
        self.content.is_some()
    }

    /// 要顯示的內容；`None` 時視窗是隱藏的。標頭與 ✕ 的文字用目前的語言，內容的語言由引擎決定。
    pub fn view(&self) -> Option<ToastView> {
        let content = self.content.as_ref()?;
        let text = localization::of(localization::current());
        Some(ToastView {
            app_name: APP_TITLE,
            app_icon_name: text.toast_app_icon,
            close_text: text.common_close,
            title: content.title.clone(),
            lines: content.lines.iter().map(|line| line.text.clone()).collect(),
            more_text: content.more_text.clone().filter(|text| !text.is_empty()),
            tone: content.tone,
        })
    }

    // ── 停留計時 ──────────────────────────────────────────────────

    /// 多久之後要呼叫 [`Self::on_tick`]；`None` 時不必開計時器。
    pub fn next_tick(&self) -> Option<TimeSpan> {
        self.countdown_started_at.map(|started| self.left_since(started))
    }

    /// 停留時間到了就關掉。計時器提早觸發時不做事，App 依 [`Self::next_tick`] 再設一次。
    pub fn on_tick(&mut self) -> ToastOutcome {
        match self.next_tick() {
            Some(left) if left <= TimeSpan::ZERO => self.dismiss(),
            _ => ToastOutcome::NOTHING,
        }
    }

    /// 滑鼠移進提示：停止計時，記下剩下的時間。
    pub fn pointer_entered(&mut self) {
        self.pointer_over = true;
        if let Some(started) = self.countdown_started_at.take() {
            self.remaining = self.left_since(started);
        }
    }

    /// 滑鼠移開：繼續剩下的時間（spec §9.4）。在框上按下、移出去才放開，不算點了空白處。
    pub fn pointer_left(&mut self) {
        self.pointer_over = false;
        self.frame_pressed = false;
        if self.is_visible() && self.countdown_started_at.is_none() {
            self.start_countdown();
        }
    }

    // ── 點擊（spec §9.4）──────────────────────────────────────────

    /// 按了 ✕，或別的程式要關掉這個視窗（`WM_CLOSE`）：一律只是隱藏，關掉的視窗不能再用，下一則提示就出不來。
    pub fn close_clicked(&mut self) -> ToastOutcome {
        self.dismiss()
    }

    /// 點了某一行（彙總的一筆，或單筆的內文）：開那筆 run。
    pub fn line_clicked(&mut self, index: usize) -> ToastOutcome {
        match self.content.as_ref().and_then(|content| content.lines.get(index)) {
            Some(line) => self.open_link(line.url.clone()),
            None => ToastOutcome::NOTHING,
        }
    }

    /// 在空白處（包括標頭與「還有 N 筆」）按下左鍵。行與 ✕ 是按鈕，不會走到這裡。
    pub fn frame_pressed(&mut self) {
        self.frame_pressed = true;
    }

    /// 在空白處放開左鍵：單筆開啟該 run；彙總（或單筆沒有可開的網址）開主視窗。
    pub fn frame_released(&mut self) -> ToastOutcome {
        if !self.frame_pressed {
            return ToastOutcome::NOTHING;
        }
        let Some(content) = &self.content else {
            return ToastOutcome::NOTHING;
        };

        self.frame_pressed = false;
        if let Some(url) = content.open_url.clone() {
            return self.open_link(Some(url));
        }

        ToastOutcome { effect: Some(ToastEffect::OpenMainWindow), ..self.dismiss() }
    }

    /// [`ToastEffect::OpenLink`] 的結果：開得起來才關掉提示，開不起來時寫 error.log、提示留著。
    pub fn link_opened(&mut self, result: Result<(), CoreError>) -> ToastOutcome {
        match result {
            Ok(()) => self.dismiss(),
            Err(error) => {
                self.error_log.write("開啟連結失敗", &error);
                ToastOutcome::NOTHING
            }
        }
    }

    /// 程式結束：App 接著真的關掉視窗。之後不再顯示任何提示，也不通知引擎。
    pub fn shut_down(&mut self) {
        self.shutting_down = true;
        self.countdown_started_at = None;
        self.content = None;
    }

    /// 只開 https://github.com/ 的網址（spec §10.7、§15）；不符合就不開、寫 error.log，提示留著。
    fn open_link(&self, url: Option<Uri>) -> ToastOutcome {
        match url {
            Some(url) if web_links::is_allowed(&url) => {
                ToastOutcome { effect: Some(ToastEffect::OpenLink(url)), dismissed: false }
            }
            refused => {
                // 網址不合法的 run 在 C# 版是 about:blank，這裡沒有網址（ARCHITECTURE.md），記錄寫成一樣的。
                let url = refused.map_or_else(|| "about:blank".to_owned(), |url| url.to_string());
                self.error_log.write_message("開啟連結", &format!("網址不是 https://github.com/，不開啟：{url}"));
                ToastOutcome::NOTHING
            }
        }
    }

    fn start_countdown(&mut self) {
        self.countdown_started_at = Some(self.time.timestamp());
    }

    fn left_since(&self, started: i64) -> TimeSpan {
        (self.remaining - self.time.elapsed_since(started)).max(TimeSpan::ZERO)
    }

    fn dismiss(&mut self) -> ToastOutcome {
        self.countdown_started_at = None;
        self.frame_pressed = false;
        self.pointer_over = false;
        ToastOutcome { effect: None, dismissed: self.content.take().is_some() }
    }
}

/// 提示視窗左上角的位置（實體像素）：主螢幕工作區右下角（spec §9.4）。顯示中大小變了時重新對齊。
/// `scale`：系統 DPI ÷ 96。
pub fn toast_position(work_area: PixelRect, width: i32, height: i32, scale: f64) -> (i32, i32) {
    let margin = SCREEN_MARGIN * scale;
    let place = |edge: i32, size: i32| (f64::from(edge) - f64::from(size) - margin).round() as i32;
    (place(work_area.right, width), place(work_area.bottom, height))
}

/// 標頭的 App 圖示要用 `app.ico` 的哪一格：寬度不小於實際顯示像素的最小一格（100% 縮放用 16、150% 用 24）；
/// 都比較小時用最大的。直接用第一格（16）的話，150% 時放大會糊。
pub fn header_icon_frame(frame_widths: &[u32], pixels: f64) -> Option<usize> {
    let indexes = || 0..frame_widths.len();
    indexes()
        .filter(|index| f64::from(frame_widths[*index]) >= pixels)
        .min_by_key(|index| frame_widths[*index])
        // 一樣大時取前面的；max_by_key 會取後面的。
        .or_else(|| indexes().rev().max_by_key(|index| frame_widths[*index]))
}
