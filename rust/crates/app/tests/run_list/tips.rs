//! 滑鼠停留提示：每個地方顯示什麼、什麼時候出現與收起；以及只有看得見的圖示才轉。

use std::time::Duration;

use iigy_win::display;

use super::support::data;
use super::support::headless::{find, wait};
use super::*;

/// 比 `ToolTipService.InitialShowDelay` 的 1 秒久一點。
const DELAY: Duration = Duration::from_millis(1100);

fn tip(main: &MainStage) -> String {
    ui::Tips::get(main.ui()).get_text().into()
}

/// 滑到這個元件上時的提示文字（不等它出現）。
fn tip_over(main: &mut MainStage, element: &ElementHandle) -> String {
    hover_element(main, element);
    tip(main)
}

fn tip_of(main: &mut MainStage, id: &str, row: usize) -> String {
    let part = part(main, id, row);
    tip_over(main, &part)
}

#[test]
fn 每個地方的提示() {
    let mut main = sized(data::snapshot("docs"), 1200.0, 640.0);
    let [first, second] = [0, 1].map(|row| view(&main).rows[row].clone());
    let whole_line = first.meta_tooltip.clone().unwrap();
    assert_eq!(tip_of(&mut main, "title", 0), first.title);
    assert_eq!(tip_of(&mut main, "repo", 0), "octo-org/sample-app");
    assert_eq!(tip_of(&mut main, "trigger", 0), "Pull request #17、#18");
    assert_eq!(tip_of(&mut main, "middle", 0), whole_line);
    assert_eq!(tip_of(&mut main, "actor", 0), "重跑者：octocat");
    // 觸發者相同時沒有自己的提示，用整行的。
    assert_eq!(second.actor_tooltip, None);
    assert_eq!(tip_of(&mut main, "actor", 1), second.meta_tooltip.clone().unwrap());
    assert_eq!(tip_of(&mut main, "branch", 0), "feature/login");
    assert_eq!(tip_of(&mut main, "start", 0), first.start_tooltip);
    assert_eq!(tip_of(&mut main, "duration", 0), "", "正常的耗時沒有提示");
    assert_eq!(tip_of(&mut main, "more", 0), "更多動作");
    let icon = find(main.ui(), "失敗（啟動失敗）");
    assert_eq!(tip_over(&mut main, &icon), "失敗（啟動失敗）");
    assert_eq!(tip_of(&mut main, "attempt", 0), "", "小標沒有提示");

    // 鈴鐺：第 2 列，標題那一欄最右邊的 16 px 圖示，參考圖裡在第 41～57 px。
    let title = part(&main, "title", 1);
    let bell = LogicalPosition::new(right_edge(&title) - 8.0, title.absolute_position().y - 9.0 + 34.0 + 8.0);
    send(&mut main, WindowEvent::PointerMoved { position: bell });
    assert_eq!(tip(&main), "這筆完成時會通知你");

    // 列的空白處沒有提示。
    hover(&mut main, 20.0, 50.0);
    assert_eq!(tip(&main), "");
}

#[test]
fn 停一秒才出現_捲動_按下_離開時收起() {
    let shown = |main: &MainStage| ElementHandle::find_by_element_id(main.ui(), "TooltipLayer::label").next().is_some();
    let mut main = showing(many(100));
    tip_of(&mut main, "title", 0);
    wait(DELAY / 2);
    assert!(!shown(&main));
    wait(DELAY / 2);
    assert!(shown(&main));
    // 捲了一點點，滑鼠底下變成兩行中間的空白。
    scroll_to(&mut main, 12.0);
    assert!(!shown(&main));

    tip_of(&mut main, "title", 1);
    wait(DELAY);
    assert!(shown(&main));
    let (x, y) = center(&part(&main, "title", 1));
    let position = LogicalPosition::new(x, y);
    send(&mut main, WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    assert!(!shown(&main));
    send(&mut main, WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    send(&mut main, WindowEvent::PointerExited);
    wait(DELAY);
    assert!(!shown(&main) && tip(&main).is_empty());
}

/// 提示開著時上面多了一列、滑鼠底下換成空白處：提示要收起，不能留著上一列的。
#[test]
fn 列移走了提示就收起() {
    let mut main = showing(many(100));
    tip_of(&mut main, "title", 0);
    assert!(!tip(&main).is_empty());
    let inserted = with_rows(many(100), |rows| {
        let mut untitled = with_id(&rows[0], 300);
        change_run(&mut untitled, |run| run.display_title = String::new());
        rows.insert(0, untitled);
    });
    apply(&mut main, inserted);
    assert_eq!(tip(&main), "", "滑鼠底下變成沒有標題的列");
}

/// 沒有自己提示的幾段文字是同一塊：在裡面移動時提示不會一直重來。
#[test]
fn 同一行裡移動不會重新計時() {
    let mut main = sized(data::snapshot("docs"), 1200.0, 640.0);
    let serial = |main: &MainStage| ui::Tips::get(main.ui()).get_serial();
    // 第 3 列：手動觸發，沒有連結也沒有自己的提示。
    tip_of(&mut main, "middle", 2);
    let before = serial(&main);
    tip_of(&mut main, "plain-trigger", 2);
    tip_of(&mut main, "actor", 2);
    assert_eq!(serial(&main), before);
    tip_of(&mut main, "repo", 2);
    assert_ne!(serial(&main), before);
}

#[test]
fn 只有看得見的圖示才轉() {
    // 第 1 筆進行中，其他都完成了。
    let running = data::snapshot("docs").rows[1].clone();
    let mut main = showing(with_rows(many(100), |rows| rows[0] = with_id(&running, 1)));
    let spinning = |main: &MainStage| ui::Motion::get(main.ui()).get_spinning();
    assert!(main.window.list.has_spinning_row());
    assert_eq!(spinning(&main), display::animations_enabled());

    scroll_to(&mut main, ROW);
    assert!(!main.window.list.has_spinning_row() && !spinning(&main), "捲出去，只剩預先準備的那一列");
    scroll_to(&mut main, ROW - 1.0);
    assert!(main.window.list.has_spinning_row());
}
