//! 主視窗的位置、大小與最大化（WindowPlacement.cs，以及 MainWindow.xaml.cs 的「視窗位置」；spec §10.1）。
//!
//! 只有計算，螢幕與視窗的資料由 App 問系統後傳進來：
//! - 螢幕與視窗的座標是實體像素（[`PixelRect`]）。
//! - 設定檔存的是系統 DPI 的邏輯單位（DIP，1/96 英吋；[`DipRect`]），和 C# 版相同，兩個版本看得懂對方存的位置。
//!   `scale` 是系統 DPI ÷ 96。C# 版是 system-DPI-aware：它看到的像素一律以系統 DPI 計算。App 宣告成 per-monitor、
//!   而且視窗在縮放比例不同的螢幕上時，像素和 C# 版看到的不同；存下來的值自己還原得回去，換回 C# 版時位置與大小會有出入。

use iigy_core::models::WindowPlacement;
use iigy_core::tuning;

/// 實體像素的矩形，右與下不含。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PixelRect {
    pub const fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub const fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    pub const fn intersects(self, other: Self) -> bool {
        other.left < self.right && self.left < other.right && other.top < self.bottom && self.top < other.bottom
    }

    /// 換成邏輯單位。
    pub fn to_dips(self, scale: f64) -> DipRect {
        let factor = 1.0 / usable_scale(scale);
        DipRect {
            left: f64::from(self.left) * factor,
            top: f64::from(self.top) * factor,
            width: f64::from(self.width()) * factor,
            height: f64::from(self.height()) * factor,
        }
    }
}

/// 邏輯單位的矩形。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DipRect {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

impl DipRect {
    /// 建立或移動視窗用的像素。位置與大小各自四捨五入（同 WPF），所以右下角可能和換算右下角差 1 像素。
    pub fn to_pixels(self, scale: f64) -> PixelRect {
        let scale = usable_scale(scale);
        // f64::round 是「五入時遠離 0」，同 WPF 的 DoubleToInt；`as` 超出範圍時停在上下限。
        let pixels = |dips: f64| (dips * scale).round() as i32;
        let (left, top) = (pixels(self.left), pixels(self.top));
        PixelRect {
            left,
            top,
            right: left.saturating_add(pixels(self.width)),
            bottom: top.saturating_add(pixels(self.height)),
        }
    }

    fn is_finite(self) -> bool {
        [self.left, self.top, self.width, self.height].iter().all(|value| value.is_finite())
    }
}

/// 系統 DPI 問不到（0）時當成 100%。
fn usable_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 { scale } else { 1.0 }
}

/// 每個螢幕的工作區（扣掉工作列）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screens {
    /// 主螢幕的工作區。
    pub primary: PixelRect,
    /// 所有螢幕的工作區，含主螢幕。
    pub all: Vec<PixelRect>,
}

/// 矩形換成像素後，是否和任何一個螢幕的工作區相交。
pub fn intersects_any_work_area(bounds: DipRect, screens: &Screens, scale: f64) -> bool {
    if !bounds.is_finite() {
        return false;
    }

    let scale = usable_scale(scale);
    let (left, top) = (bounds.left * scale, bounds.top * scale);
    // 往外取整；`as` 超出範圍時停在上下限，同 .NET。
    let device = PixelRect {
        left: left.floor() as i32,
        top: top.floor() as i32,
        right: (left + bounds.width * scale).ceil() as i32,
        bottom: (top + bounds.height * scale).ceil() as i32,
    };
    screens.all.iter().any(|work_area| work_area.intersects(device))
}

/// 主螢幕工作區內置中的位置；視窗比工作區大時縮到工作區大小，但不小於最小尺寸。
pub fn center_on_primary_work_area(width: f64, height: f64, screens: &Screens, scale: f64) -> DipRect {
    let work = screens.primary.to_dips(scale);
    let width = width.min(work.width).max(tuning::WINDOW_MIN_WIDTH);
    let height = height.min(work.height).max(tuning::WINDOW_MIN_HEIGHT);
    DipRect {
        left: work.left + (work.width - width) / 2.0,
        top: work.top + (work.height - height) / 2.0,
        width,
        height,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowState {
    Normal,
    Maximized,
    Minimized,
}

/// 主視窗的位置與最大化狀態。
#[derive(Debug)]
pub struct MainWindowPlacement {
    /// 最小化之前是不是最大化：最小化中結束時，還原時要回到最大化。
    restore_to_maximized: bool,
    /// 儲存的狀態是最大化、還沒套用。
    maximize_when_created: bool,
}

impl MainWindowPlacement {
    /// 還原儲存的位置與大小；和任何一個螢幕的工作區都不相交（或從沒存過）時，改到主螢幕置中。
    /// 回傳建立視窗用的一般位置（用 [`DipRect::to_pixels`] 換成像素）。
    ///
    /// 儲存的是最大化時也先在一般位置建立，建好之後才切成最大化（[`Self::window_created`]）：
    /// 最大化要發生在那個位置所在的螢幕，而不是主螢幕。
    pub fn restore(saved: &WindowPlacement, screens: &Screens, scale: f64) -> (Self, DipRect) {
        let width = saved.width.max(tuning::WINDOW_MIN_WIDTH);
        let height = saved.height.max(tuning::WINDOW_MIN_HEIGHT);
        let bounds = saved
            .left
            .zip(saved.top)
            .map(|(left, top)| DipRect { left, top, width, height })
            .filter(|bounds| intersects_any_work_area(*bounds, screens, scale))
            .unwrap_or_else(|| center_on_primary_work_area(width, height, screens, scale));
        (Self { restore_to_maximized: saved.maximized, maximize_when_created: saved.maximized }, bounds)
    }

    /// 視窗在一般位置建好了，還沒顯示。回 `true` 時切成最大化；之後顯示時（含 `--tray` 之後叫出來）才以最大化出現。
    #[must_use]
    pub fn window_created(&mut self) -> bool {
        std::mem::take(&mut self.maximize_when_created)
    }

    pub fn state_changed(&mut self, state: WindowState) {
        if state != WindowState::Minimized {
            self.restore_to_maximized = state == WindowState::Maximized;
        }
    }

    /// 最小化時叫回前景要還原成的狀態。
    pub fn state_before_minimized(&self) -> WindowState {
        if self.restore_to_maximized { WindowState::Maximized } else { WindowState::Normal }
    }

    /// 要存進設定檔的位置、大小與是否最大化；`None` 時不覆蓋舊值。
    ///
    /// `normal_bounds`：一般狀態的位置（目前是一般狀態時就是現在的位置，最大化或最小化時是還原後的位置）。
    /// 視窗從沒顯示過（例如開機只在系統匣）時傳 `None`。
    #[must_use]
    pub fn save(&self, state: WindowState, normal_bounds: Option<DipRect>) -> Option<WindowPlacement> {
        let bounds = normal_bounds.filter(|bounds| bounds.is_finite())?;
        Some(WindowPlacement {
            left: Some(bounds.left),
            top: Some(bounds.top),
            width: bounds.width.max(tuning::WINDOW_MIN_WIDTH),
            height: bounds.height.max(tuning::WINDOW_MIN_HEIGHT),
            maximized: match state {
                WindowState::Maximized => true,
                WindowState::Minimized => self.restore_to_maximized,
                WindowState::Normal => false,
            },
        })
    }
}

// ── 無邊框視窗的最大化 ────────────────────────────────────────────

/// 設計選擇：自動隱藏的工作列那一邊留 2 個像素（至少要 1）。工作列自動隱藏時工作區等於整個螢幕，
/// 無邊框視窗最大化會蓋滿螢幕，shell 會把它當成全螢幕視窗，自動隱藏的工作列就叫不出來（spec §10.1「不蓋住工作列」）。
const AUTO_HIDE_TASKBAR_RESERVE: i32 = 2;

/// 螢幕的一邊；值是 `SHAppBarMessage` 的 `ABE_*`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenEdge {
    Left = 0,
    Top = 1,
    Right = 2,
    Bottom = 3,
}

/// 沒有系統框線的視窗最大化時的範圍（`WM_GETMINMAXINFO` 的 `ptMaxPosition` 與 `ptMaxSize`），相對於所在螢幕的左上角：
/// 不限制的話會蓋住工作列。保留系統框線的視窗由 Windows 處理，不必呼叫。
///
/// 工作區貼齊螢幕邊緣、而那一邊有自動隱藏的工作列（或其他自動隱藏的 appbar，`has_auto_hide_bar`）時，那一邊內縮
/// [`AUTO_HIDE_TASKBAR_RESERVE`]。一般的工作列已經從工作區扣掉，不必處理。
pub fn maximized_bounds(
    monitor: PixelRect,
    work_area: PixelRect,
    has_auto_hide_bar: impl Fn(ScreenEdge) -> bool,
) -> PixelRect {
    let mut work = work_area;
    if work.left == monitor.left && has_auto_hide_bar(ScreenEdge::Left) {
        work.left += AUTO_HIDE_TASKBAR_RESERVE;
    }
    if work.top == monitor.top && has_auto_hide_bar(ScreenEdge::Top) {
        work.top += AUTO_HIDE_TASKBAR_RESERVE;
    }
    if work.right == monitor.right && has_auto_hide_bar(ScreenEdge::Right) {
        work.right -= AUTO_HIDE_TASKBAR_RESERVE;
    }
    if work.bottom == monitor.bottom && has_auto_hide_bar(ScreenEdge::Bottom) {
        work.bottom -= AUTO_HIDE_TASKBAR_RESERVE;
    }

    PixelRect {
        left: work.left - monitor.left,
        top: work.top - monitor.top,
        right: work.right - monitor.left,
        bottom: work.bottom - monitor.top,
    }
}
