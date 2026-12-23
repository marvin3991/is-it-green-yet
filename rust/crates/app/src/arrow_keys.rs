//! 方向鍵把鍵盤焦點移到那個方向最近的控制項。
//!
//! WPF 的視窗預設就是這樣（`KeyboardNavigation`，視窗的 `DirectionalNavigation` 是 `Cycle`），C# 版沒有寫任何程式；
//! Slint 只有 Tab，所以在這裡照 WPF 的算法補上。測試的位置與結果是從 C# 版的主視窗量來的。
//!
//! 用到 Slint 產生的程式碼用的內部介面（走訪元件、設定焦點），版本鎖死所以不會變。

use std::cell::Cell;

use slint::private_unstable_api::re_exports::{FocusReason, FocusScope, TextInput, WindowInner};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// 控制項在視窗裡的範圍，邏輯像素。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// 連續按同一個方向（或反方向）時，對齊的是一開始那個控制項的位置，不是途中每一個的。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Baseline {
    horizontal: bool,
    position: f32,
}

/// 一個視窗一份：記著上一次用方向鍵移到哪裡。
#[derive(Default)]
pub struct ArrowKeys {
    last: Cell<Option<(Area, Baseline)>>,
}

impl ArrowKeys {
    /// 有焦點的元件不要的方向鍵。輸入框的插入點已經到底時也會來，這時不動（WPF 的輸入框每個方向都自己收下）。
    pub fn move_focus(&self, window: &slint::Window, direction: Direction) {
        /// 走訪元件的上限，只是保險：正常一定會繞回起點。主視窗大約幾百個。
        const MOST_ITEMS: usize = 100_000;
        let window = WindowInner::from_pub(window);
        let Some(focused) = window.focus_item.borrow().upgrade() else { return };
        if focused.downcast::<TextInput>().is_some() {
            return;
        }

        let mut targets = Vec::new();
        let mut item = focused.next_focus_item();
        for _ in 0..MOST_ITEMS {
            if item == focused {
                break;
            }
            let scope = item.downcast::<FocusScope>().is_some_and(|scope| {
                let scope = scope.as_pin_ref();
                scope.enabled() && scope.focus_on_tab_navigation()
            });
            let input = item.downcast::<TextInput>().is_some_and(|input| input.as_pin_ref().enabled());
            if (scope || input) && item.is_visible() {
                targets.push(item.clone());
            }
            item = item.next_focus_item();
        }

        // 用函式的話要寫出元件的型別，它沒有公開的名稱。
        macro_rules! area {
            ($item:expr) => {{
                let area = $item.geometry();
                let corner = $item.map_to_window(area.origin);
                Area { left: corner.x, top: corner.y, right: corner.x + area.width(), bottom: corner.y + area.height() }
            }};
        }
        let from = area!(focused);
        let areas: Vec<Area> = targets.iter().map(|item| area!(item)).collect();
        let size = window.window_adapter().size();
        let scale = window.scale_factor();
        let whole = Area { left: 0.0, top: 0.0, right: size.width as f32 / scale, bottom: size.height as f32 / scale };

        let remembered = self.last.get().filter(|(area, _)| *area == from).map(|(_, baseline)| baseline);
        let (next, baseline) = nearest(from, whole, &areas, direction, remembered);
        if let Some(next) = next {
            self.last.set(Some((areas[next], baseline)));
            window.set_focus_item(&targets[next], true, FocusReason::TabNavigation);
        }
    }
}

/// `targets` 裡最近的是第幾個。同一排（或同一欄）的優先，看的是離多遠；其他看左上角（依方向換一角）的直線距離。
/// 那個方向沒有東西時，從視窗的另一邊重新找。
fn nearest(
    from: Area,
    window: Area,
    targets: &[Area],
    direction: Direction,
    remembered: Option<Baseline>,
) -> (Option<usize>, Baseline) {
    let horizontal = matches!(direction, Direction::Left | Direction::Right);
    let start = if horizontal { from.top } else { from.left };
    let baseline = remembered
        .filter(|baseline| baseline.horizontal == horizontal)
        .unwrap_or(Baseline { horizontal, position: start });
    let end = if horizontal { from.bottom } else { from.right };
    let range = (start.min(baseline.position), end.max(baseline.position));

    let ahead = |target: &Area| match direction {
        Direction::Left => target.right <= from.left,
        Direction::Right => target.left >= from.right,
        Direction::Up => target.bottom <= from.top,
        Direction::Down => target.top >= from.bottom,
    };
    let further = |target: &Area| match direction {
        Direction::Left => target.right < from.right,
        Direction::Right => target.left > from.left,
        Direction::Up => target.bottom < from.bottom,
        Direction::Down => target.top > from.top,
    };
    let in_line = |target: &Area| {
        let (low, high) = if horizontal { (target.top, target.bottom) } else { (target.left, target.right) };
        high > range.0 && low < range.1
    };
    let best = |from: &Area, candidates: &dyn Fn(&Area) -> bool, aligned: &dyn Fn(&Area) -> bool| {
        let score = |target: &Area| {
            let straight = distance(from, target, direction, baseline.position);
            (if aligned(target) { along(from, target, direction) } else { straight }, straight)
        };
        let candidates = targets.iter().enumerate().filter(|(_, target)| candidates(target));
        // 一樣近時留先出現的。
        candidates
            .map(|(index, target)| (index, score(target)))
            .min_by(|(_, a), (_, b)| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)))
            .map(|(index, _)| index)
    };

    let aligned = |target: &Area| in_line(target) && further(target);
    let next = best(&from, &|target| ahead(target) || aligned(target), &aligned)
        .or_else(|| best(&window, &|_| true, &in_line));
    (next, baseline)
}

/// 沿著方向差多少。
fn along(from: &Area, target: &Area, direction: Direction) -> f32 {
    match direction {
        Direction::Left => from.right - target.right,
        Direction::Right => target.left - from.left,
        Direction::Up => from.bottom - target.bottom,
        Direction::Down => target.top - from.top,
    }
}

/// 兩個角的直線距離；起點的另一軸用 `baseline`。
fn distance(from: &Area, target: &Area, direction: Direction, baseline: f32) -> f32 {
    let (from, target) = match direction {
        Direction::Left => ((from.right, baseline), (target.right, target.top)),
        Direction::Right => ((from.left, baseline), (target.left, target.top)),
        Direction::Up => ((baseline, from.bottom), (target.left, target.bottom)),
        Direction::Down => ((baseline, from.top), (target.left, target.top)),
    };
    (target.0 - from.0).hypot(target.1 - from.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 名稱與位置（x、y、寬、高），量自 C# 版的主視窗。
    type Places = &'static [(&'static str, [f32; 4])];

    /// 1000x640，清單裡有東西。
    const DOCS: Places = &[
        ("pin", [849.0, 5.0, 36.0, 36.0]),
        ("repos", [885.0, 5.0, 36.0, 36.0]),
        ("settings", [921.0, 5.0, 36.0, 36.0]),
        ("close", [957.0, 5.0, 36.0, 36.0]),
        ("refresh", [863.0, 45.0, 124.0, 28.0]),
        ("Repo", [13.0, 79.0, 68.0, 28.0]),
        ("Workflow", [87.0, 79.0, 96.0, 28.0]),
        ("Event", [189.0, 79.0, 75.0, 28.0]),
        ("Status", [270.0, 79.0, 82.0, 28.0]),
        ("Branch", [358.0, 79.0, 82.0, 28.0]),
        ("Actor", [446.0, 79.0, 75.0, 28.0]),
        ("search", [527.0, 79.0, 200.0, 28.0]),
        ("attention", [733.0, 83.0, 114.0, 20.0]),
        ("list", [13.0, 119.0, 974.0, 508.0]),
    ];

    /// 600x400，有橫幅、篩選中：篩選列兩排。
    const NARROW: Places = &[
        ("pin", [449.0, 5.0, 36.0, 36.0]),
        ("repos", [485.0, 5.0, 36.0, 36.0]),
        ("settings", [521.0, 5.0, 36.0, 36.0]),
        ("close", [557.0, 5.0, 36.0, 36.0]),
        ("open repos", [398.0, 74.0, 134.0, 36.0]),
        ("dismiss", [538.0, 74.0, 36.0, 36.0]),
        ("refresh", [463.0, 145.0, 124.0, 28.0]),
        ("Repo", [13.0, 179.0, 68.0, 28.0]),
        ("Workflow", [87.0, 179.0, 96.0, 28.0]),
        ("Event", [189.0, 179.0, 75.0, 28.0]),
        ("Status", [270.0, 179.0, 82.0, 28.0]),
        ("Branch", [358.0, 179.0, 82.0, 28.0]),
        ("Actor", [446.0, 179.0, 75.0, 28.0]),
        ("search", [13.0, 213.0, 200.0, 28.0]),
        ("attention", [219.0, 217.0, 114.0, 20.0]),
        ("clear", [339.0, 213.0, 72.0, 28.0]),
        ("list", [13.0, 253.0, 574.0, 134.0]),
    ];

    /// 控制項，以及按左、右、上、下之後焦點在哪裡（C# 版實際按出來的）。
    type Moves = &'static [(&'static str, [&'static str; 4])];

    const DOCS_MOVES: Moves = &[
        ("pin", ["attention", "repos", "list", "refresh"]),
        ("repos", ["pin", "settings", "list", "refresh"]),
        ("settings", ["repos", "close", "list", "refresh"]),
        ("close", ["settings", "Repo", "list", "refresh"]),
        ("refresh", ["attention", "Repo", "pin", "list"]),
        ("Repo", ["refresh", "Workflow", "pin", "list"]),
        ("Workflow", ["Repo", "Event", "pin", "list"]),
        ("Event", ["Workflow", "Status", "pin", "list"]),
        ("Status", ["Event", "Branch", "pin", "list"]),
        ("Branch", ["Status", "Actor", "pin", "list"]),
        ("Actor", ["Branch", "search", "pin", "list"]),
        ("attention", ["search", "refresh", "pin", "list"]),
    ];

    const NARROW_MOVES: Moves = &[
        ("pin", ["Branch", "repos", "list", "open repos"]),
        ("repos", ["pin", "settings", "list", "open repos"]),
        ("settings", ["repos", "close", "list", "dismiss"]),
        ("close", ["settings", "Repo", "list", "dismiss"]),
        ("open repos", ["Status", "dismiss", "pin", "refresh"]),
        ("dismiss", ["open repos", "Repo", "settings", "refresh"]),
        ("refresh", ["Branch", "Repo", "open repos", "Actor"]),
        ("Repo", ["refresh", "Workflow", "open repos", "search"]),
        ("Workflow", ["Repo", "Event", "open repos", "search"]),
        ("Event", ["Workflow", "Status", "open repos", "search"]),
        ("Status", ["Event", "Branch", "open repos", "clear"]),
        ("Branch", ["Status", "Actor", "open repos", "clear"]),
        ("Actor", ["Branch", "dismiss", "refresh", "list"]),
        ("attention", ["search", "clear", "Event", "list"]),
        ("clear", ["attention", "Actor", "Branch", "list"]),
    ];

    fn area([x, y, width, height]: [f32; 4]) -> Area {
        Area { left: x, top: y, right: x + width, bottom: y + height }
    }

    fn check(places: Places, moves: Moves, window: Area) {
        for (name, expected) in moves {
            let from = area(places.iter().find(|(known, _)| known == name).unwrap().1);
            let others: Vec<_> = places.iter().filter(|(other, _)| other != name).collect();
            let areas: Vec<Area> = others.iter().map(|(_, place)| area(*place)).collect();
            let directions = [Direction::Left, Direction::Right, Direction::Up, Direction::Down];
            let found = directions.map(|direction| {
                let (next, _) = nearest(from, window, &areas, direction, None);
                next.map_or("nothing", |next| others[next].0)
            });
            assert_eq!(found, *expected, "從 {name}");
        }
    }

    #[test]
    fn 和csharp版按出來的一樣() {
        check(DOCS, DOCS_MOVES, area([0.0, 0.0, 1000.0, 640.0]));
        check(NARROW, NARROW_MOVES, area([0.0, 0.0, 600.0, 400.0]));
    }

    #[test]
    fn 連續往下時對齊的是一開始的位置() {
        let window = area([0.0, 0.0, 300.0, 300.0]);
        // 從右邊的小按鈕往下，經過一個很寬的，再往下回到右邊，不是左邊。
        let [start, wide, left, right] =
            [[200.0, 0.0, 20.0, 20.0], [0.0, 30.0, 300.0, 20.0], [0.0, 60.0, 20.0, 20.0], [200.0, 60.0, 20.0, 20.0]]
                .map(area);
        let (next, baseline) = nearest(start, window, &[wide, left, right], Direction::Down, None);
        assert_eq!(next, Some(0));
        let below = |remembered| nearest(wide, window, &[start, left, right], Direction::Down, remembered).0;
        assert_eq!((below(Some(baseline)), below(None)), (Some(2), Some(1)));
        // 換成左右之後，上下的位置不算。
        assert_eq!(below(Some(Baseline { horizontal: true, ..baseline })), Some(1));
    }
}
