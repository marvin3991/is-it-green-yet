//! 每一列高度不同的清單：哪一列在哪裡、看得到哪幾列、怎麼捲。只有計算，不碰畫面。
//!
//! 不用 Slint 內建的清單，因為它只知道看得見的列有多高，其他的用平均值估：列高不一樣時（主視窗變窄之後），
//! 捲軸的長度會一直變，從系統匣再打開時也回不到原本的那一列。這裡每一列的高度都先算好，位置是準的。

use std::ops::Range;

/// 往上或往下。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

/// 單位是邏輯像素。
#[derive(Clone, Debug, PartialEq)]
pub struct RowGeometry {
    /// 每一列的上緣，最後再加一個：最後一列的下緣。
    edges: Vec<f32>,
}

impl Default for RowGeometry {
    fn default() -> Self {
        Self::new([])
    }
}

impl RowGeometry {
    pub fn new(heights: impl IntoIterator<Item = f32>) -> Self {
        let mut bottom = 0.0;
        let mut edges = vec![bottom];
        edges.extend(heights.into_iter().map(|height| {
            bottom += height;
            bottom
        }));
        Self { edges }
    }

    pub fn len(&self) -> usize {
        self.edges.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 全部的列有多高。
    pub fn total(&self) -> f32 {
        self.edges[self.len()]
    }

    pub fn top(&self, row: usize) -> f32 {
        self.edges[row]
    }

    pub fn bottom(&self, row: usize) -> f32 {
        self.edges[row + 1]
    }

    /// 捲過頭時拉回來。
    pub fn clamp(&self, offset: f32, viewport: f32) -> f32 {
        offset.min(self.total() - viewport).max(0.0)
    }

    /// 離最上面 `y` 的地方是哪一列；超出範圍時沒有。
    pub fn row_at(&self, y: f32) -> Option<usize> {
        (0.0..self.total()).contains(&y).then(|| self.edges.partition_point(|edge| *edge <= y) - 1)
    }

    /// 捲到 `offset` 時看得到的列，包括只露出一部分的。
    pub fn visible(&self, offset: f32, viewport: f32) -> Range<usize> {
        let first = self.edges[1..].partition_point(|bottom| *bottom <= offset);
        let end = self.edges[..self.len()].partition_point(|top| *top < offset + viewport);
        first..end.max(first)
    }

    /// 捲最少的距離讓這一列整列看得到；已經看得到時不動。
    pub fn reveal(&self, row: usize, offset: f32, viewport: f32) -> f32 {
        // 比看得到的範圍還高的列對齊上緣，所以上緣後比。
        offset.max(self.bottom(row) - viewport).min(self.top(row))
    }

    /// Page Up／Page Down（WPF 的 `ItemsControl.NavigateByPage`）：先到這一頁最邊緣、整列看得到的那一列；
    /// 已經在那一列時捲一頁，再到新的一頁最邊緣的那一列。回傳那一列與捲到哪裡。
    pub fn page(&self, row: usize, direction: Direction, offset: f32, viewport: f32) -> (usize, f32) {
        let offset = self.reveal(row, offset, viewport);
        let edge = self.edge(direction, offset, viewport);
        if edge != row {
            return (edge, offset);
        }
        let turned = match direction {
            Direction::Up => offset - viewport,
            Direction::Down => offset + viewport,
        };
        let offset = self.clamp(turned, viewport);
        (self.edge(direction, offset, viewport), offset)
    }

    /// 這一頁最上面（或最下面）、整列看得到的那一列；都沒有整列看得到時，露出一部分的也算。
    pub fn edge(&self, direction: Direction, offset: f32, viewport: f32) -> usize {
        let visible = self.visible(offset, viewport);
        let whole = |row: &usize| self.top(*row) >= offset && self.bottom(*row) <= offset + viewport;
        match direction {
            Direction::Up => visible.clone().find(whole).unwrap_or(visible.start),
            Direction::Down => visible.clone().rev().find(whole).unwrap_or(visible.end.saturating_sub(1)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 上緣是 0、65、116、175、240，共 305。
    fn rows() -> RowGeometry {
        RowGeometry::new([65.0, 51.0, 59.0, 65.0, 65.0])
    }

    #[test]
    fn 位置照每一列自己的高度() {
        let rows = rows();
        assert_eq!((rows.len(), rows.total(), rows.top(2), rows.bottom(2)), (5, 305.0, 116.0, 175.0));
        let at = [-1.0, 0.0, 64.9, 65.0, 304.9, 305.0].map(|y| rows.row_at(y));
        assert_eq!(at, [None, Some(0), Some(0), Some(1), Some(4), None]);
    }

    #[test]
    fn 看得到的列包括露出一部分的() {
        let rows = rows();
        assert_eq!(rows.visible(0.0, 116.0), 0..2, "剛好放得下，第三列在界線外");
        assert_eq!(rows.visible(1.0, 116.0), 0..3);
        assert_eq!(rows.visible(65.0, 100.0), 1..3);
        assert_eq!(rows.visible(0.0, 1000.0), 0..5);
        assert_eq!(rows.visible(400.0, 100.0), 5..5, "還沒拉回來的位置");
    }

    #[test]
    fn 空的清單() {
        let rows = RowGeometry::default();
        assert_eq!((rows.len(), rows.total(), rows.row_at(0.0)), (0, 0.0, None));
        assert_eq!((rows.visible(0.0, 100.0), rows.clamp(50.0, 100.0)), (0..0, 0.0));
    }

    #[test]
    fn 捲到看得到為止_不多捲() {
        let rows = rows();
        assert_eq!(rows.reveal(1, 0.0, 150.0), 0.0, "已經看得到");
        assert_eq!(rows.reveal(3, 0.0, 150.0), 90.0, "往下：對齊下緣");
        assert_eq!(rows.reveal(1, 100.0, 150.0), 65.0, "往上：對齊上緣");
        assert_eq!(rows.reveal(3, 0.0, 30.0), 175.0, "比看得到的範圍高：看得到上緣");
        assert_eq!((rows.clamp(200.0, 150.0), rows.clamp(-5.0, 150.0), rows.clamp(9.0, 999.0)), (155.0, 0.0, 0.0));
    }

    #[test]
    fn 換頁先到這一頁的邊緣再捲() {
        let rows = rows();
        // 150 高：第 0、1 列整列看得到，第 2 列只露出一部分。
        assert_eq!(rows.page(0, Direction::Down, 0.0, 150.0), (1, 0.0));
        assert_eq!(rows.page(1, Direction::Down, 0.0, 150.0), (3, 150.0), "捲一頁，第 3 列整列看得到");
        assert_eq!(rows.page(3, Direction::Down, 150.0, 150.0), (4, 155.0), "到底");
        assert_eq!(rows.page(4, Direction::Down, 155.0, 150.0), (4, 155.0));
        assert_eq!(rows.page(4, Direction::Up, 155.0, 150.0), (3, 155.0));
        assert_eq!(rows.page(3, Direction::Up, 155.0, 150.0), (1, 5.0));
        // 焦點被捲到看不見的地方：先回到那一列。
        assert_eq!(rows.page(0, Direction::Down, 155.0, 150.0), (1, 0.0));
        // 沒有任何一列整列看得到。
        assert_eq!(rows.page(2, Direction::Down, 116.0, 20.0), (2, 136.0));
    }
}
