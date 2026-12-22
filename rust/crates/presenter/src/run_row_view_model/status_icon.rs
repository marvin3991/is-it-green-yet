//! 清單列的狀態圖示（Controls/StatusIcon.xaml.cs；spec §7.1、§16.2、§16.4）：哪一種狀態用哪些形狀、哪一種語氣、要不要旋轉。
//! 路徑資料、顏色與大小在 UI 那一層。

use iigy_core::models::{DisplayState, RunCategory, RunState};
use iigy_core::time::TimeSpan;

/// 設計選擇：一秒轉一圈，夠看得出在動，又不會像在閃。
pub const SPIN_PERIOD: TimeSpan = TimeSpan::from_secs(1);

/// 不設上限時，只轉這一個圖示也會一直重畫，主視窗開著時約 13% 單核；這個上限約 4%，每幀轉 12 度，看起來一樣順。
/// 數字是 2026-11-05 在 144 Hz 螢幕上量的，見驗收紀錄的 M38。
pub const SPIN_FRAMES_PER_SECOND: u32 = 30;

/// 外框。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusRing {
    /// 完整的圓（`Geometry.Status.Circle`）。
    Circle,
    /// 進行中：從正上方順時針畫 3/4 圈（`Geometry.Status.Arc`），旋轉的就是這段圓弧。
    Arc,
}

/// 圓裡的記號（`Geometry.Status.*`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusGlyph {
    Check,
    Cross,
    ClockHands,
    Slash,
    Dash,
    /// 問號連同下面的點（`Geometry.Status.Question` 與 `Geometry.Status.QuestionDot`）。
    Question,
    /// 排隊的中心點（`Geometry.Status.CenterDot`）。
    CenterDot,
}

/// 顏色的語氣（spec §16.2）；UI 決定實際的顏色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusTone {
    Success,
    Failure,
    /// 排隊、進行中、等待核准，以及還沒完成的未知狀態。
    Warning,
    /// 取消、略過與完成後的未知。
    Muted,
}

/// 圖示的名稱與 tooltip 是狀態的文字（`RunRowView::state` 的 `label`），不只靠顏色與形狀。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusIconView {
    pub ring: StatusRing,
    pub glyph: Option<StatusGlyph>,
    pub tone: StatusTone,
    /// 成功、失敗是實心圓，記號改用深色畫在上面（spec §7.1）。
    pub filled: bool,
    /// 只有「進行中」的圓弧會旋轉；實際轉不轉用 [`Self::should_spin`]。
    pub spins: bool,
}

impl StatusIconView {
    pub fn of(state: &RunState) -> Self {
        let in_progress = state.display == DisplayState::InProgress;
        Self {
            ring: if in_progress { StatusRing::Arc } else { StatusRing::Circle },
            glyph: match state.display {
                DisplayState::Queued => Some(StatusGlyph::CenterDot),
                DisplayState::InProgress => None,
                DisplayState::Waiting => Some(StatusGlyph::ClockHands),
                DisplayState::Success => Some(StatusGlyph::Check),
                DisplayState::Failure => Some(StatusGlyph::Cross),
                DisplayState::Cancelled => Some(StatusGlyph::Slash),
                DisplayState::Skipped => Some(StatusGlyph::Dash),
                DisplayState::Unknown => Some(StatusGlyph::Question),
            },
            tone: tone_of(state),
            filled: matches!(state.display, DisplayState::Success | DisplayState::Failure),
            spins: in_progress,
        }
    }

    /// 視窗收到系統匣、列被捲出畫面，或 Windows 關閉動畫效果（SPI_GETCLIENTAREAANIMATION）時停在靜態圓弧（角度 0），
    /// 不讓動畫在背景一直跑。
    pub fn should_spin(self, on_screen: bool, animations_enabled: bool) -> bool {
        self.spins && on_screen && animations_enabled
    }
}

fn tone_of(state: &RunState) -> StatusTone {
    match (state.display, state.category) {
        (DisplayState::Success, _) => StatusTone::Success,
        (DisplayState::Failure, _) => StatusTone::Failure,
        (_, RunCategory::Pending | RunCategory::Waiting) => StatusTone::Warning,
        _ => StatusTone::Muted,
    }
}
