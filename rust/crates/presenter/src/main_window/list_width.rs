//! 清單的寬度斷點要比的寬度（MainWindow.xaml.cs 的 `UpdateListWidth`；spec §10.10）。

/// 清單現在的尺寸，單位同 `tuning` 的斷點（96 DPI 的邏輯像素）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListMetrics {
    /// 捲動區看得到的寬度；捲軸出現時已經扣掉捲軸。還沒排版過時是 0。
    pub viewport_width: f64,
    /// 直向捲軸現在有沒有出現。
    pub scroll_bar_visible: bool,
    /// 直向捲軸出現時占的寬度（含它的左右邊距），不管現在有沒有出現。
    pub scroll_bar_width: f64,
    /// 整個清單的寬度，還沒排版過時用。
    pub list_width: f64,
    /// 每一列的內距與外框，左右合計。
    pub row_insets: f64,
}

impl ListMetrics {
    /// 列內容實際能用的寬度：清單的可用寬度扣掉捲軸，再扣掉每一列的內距與外框。
    ///
    /// 捲軸寬度一律扣掉、不看捲軸當下有沒有出現：否則在斷點附近會「隱藏欄位 → 列變矮 → 捲軸消失 → 變寬 →
    /// 顯示欄位 → 列變高 → 捲軸出現」不停來回切換。
    pub fn content_width(&self) -> f64 {
        let available = if self.viewport_width <= 0.0 {
            self.list_width - self.scroll_bar_width
        } else if self.scroll_bar_visible {
            self.viewport_width
        } else {
            self.viewport_width - self.scroll_bar_width
        };
        available - self.row_insets
    }
}
