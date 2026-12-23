//! 只建立看得見的列、捲動、選取與鍵盤，以及內容更新、視窗重建之後位置與焦點還在。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use iigy_app::windows::RunListState;
use iigy_core::time::TimeSpan;
use iigy_win::display;
use slint::Model;

use super::support::data;
use super::support::headless::wait;
use super::support::picture::Picture;
use super::*;

// ── 只建立看得見的列 ────────────────────────────────────────────────────

#[test]
fn 五百列只建立看得見的_報讀得到位置與總數() {
    let mut main = showing(many(500));
    // 看得到的高度約 580，一列 65，下面多準備一列。
    let shown = indexes(&main);
    assert!((9..=11).contains(&shown.len()) && shown[0] == 0, "{shown:?}");
    for row in rows(&main) {
        assert_eq!(row.accessible_item_count(), Some(500));
        assert!(row.accessible_label().is_some_and(|name| !name.is_empty()));
    }
    assert_eq!(list(&main).get_content_height(), 500.0 * ROW);

    // 一次捲到很遠的地方：馬上就有那裡的列，數量沒有變多。
    const FAR: f32 = 20_000.0;
    scroll_to(&mut main, FAR);
    let far = indexes(&main);
    assert!((9..=12).contains(&far.len()) && far.contains(&((FAR / ROW) as usize)), "{far:?}");
}

/// 記下模型通知的事：沒變的列不可以被通知，那一列上的焦點、提示與動畫才會留著。
struct Notes(Rc<RefCell<Vec<String>>>);

impl slint::private_unstable_api::re_exports::ModelChangeListener for Notes {
    fn row_changed(self: std::pin::Pin<&Self>, row: usize) {
        self.0.borrow_mut().push(format!("changed {row}"));
    }
    fn row_added(self: std::pin::Pin<&Self>, index: usize, count: usize) {
        self.0.borrow_mut().push(format!("added {index}+{count}"));
    }
    fn row_removed(self: std::pin::Pin<&Self>, index: usize, count: usize) {
        self.0.borrow_mut().push(format!("removed {index}+{count}"));
    }
    fn reset(self: std::pin::Pin<&Self>) {
        self.0.borrow_mut().push("reset".to_owned());
    }
}

#[test]
fn 同一份快照再來一次_一列都不動_變了的只動那一列() {
    let mut main = showing(data::snapshot("docs"));
    let notes: Rc<RefCell<Vec<String>>> = Rc::default();
    let listener = slint::private_unstable_api::re_exports::ModelChangeListenerContainer::new(Notes(notes.clone()));
    let listener = Box::pin(listener);
    list(&main).get_rows().model_tracker().attach_peer(listener.as_ref().model_peer());

    apply(&mut main, data::snapshot("docs"));
    assert_eq!(*notes.borrow(), [""; 0]);

    let renamed = with_rows(data::snapshot("docs"), |rows| {
        change_run(&mut rows[1], |run| run.display_title = "新的標題".to_owned());
    });
    apply(&mut main, renamed);
    assert_eq!(notes.take(), ["changed 1"]);

    // 過了一秒：只有進行中與排隊中的（第 2、7 列）。
    main.stage.clock.advance(TimeSpan::from_secs(1));
    assert!(main.logic.tick().is_empty());
    main.refresh();
    assert_eq!(notes.take(), ["changed 1", "changed 6"]);
}

// ── 捲動 ────────────────────────────────────────────────────────────────

#[test]
fn 滾輪一格捲的距離照系統的設定_不會超出範圍() {
    let mut main = showing(many(100));
    let page = list(&main).get_view_height();
    let notch = display::wheel_scroll_lines().map_or(page, |lines| lines as f32 * 16.0);
    wheel(&mut main, 300.0, 100.0, 1.0);
    assert_eq!(offset(&main), notch);
    wheel(&mut main, 300.0, 100.0, 2.0);
    assert_eq!(offset(&main), 3.0 * notch);
    // 觸控板送的是一格的幾分之一。
    wheel(&mut main, 300.0, 100.0, -0.5);
    assert_eq!(offset(&main), 2.5 * notch);
    wheel(&mut main, 300.0, 100.0, -50.0);
    assert_eq!(offset(&main), 0.0);

    // 滑鼠在捲軸上也一樣。
    let bar = list(&main).get_view_width() + 5.0;
    wheel(&mut main, bar, 300.0, 1.0);
    assert_eq!(offset(&main), notch);
    wheel(&mut main, bar, 300.0, 10_000.0);
    assert_eq!(offset(&main), 100.0 * ROW - page);
    assert_eq!(indexes(&main).last(), Some(&99));
}

#[test]
fn 滑過的列跟著捲動換人() {
    let mut main = showing(many(100));
    let color = |main: &MainStage, y: f32| {
        let (x, y) = at(main, 480.0, y);
        Picture::of(main.ui()).at(x as u32, y as u32)
    };
    let [normal, hovered] = [[0x12, 0x17, 0x1C], [0x22, 0x2D, 0x36]];
    hover(&mut main, 480.0, 60.0);
    assert_eq!((color(&main, 5.0), color(&main, 70.0)), (hovered, normal));
    // 捲了 20：滑鼠底下變成第二列。
    scroll_to(&mut main, 20.0);
    assert_eq!((color(&main, 40.0), color(&main, 55.0)), (normal, hovered));
}

#[test]
fn 拖曳捲軸與點軌道_之後滾輪仍然帶著把手走() {
    let mut main = showing(many(100));
    let (page, bar) = (list(&main).get_view_height(), list(&main).get_view_width() + 8.0);
    // 點把手下面的軌道：一頁。
    click(&mut main, bar, page - 5.0, PointerEventButton::Left);
    assert_eq!(offset(&main), page);

    let grip = |main: &MainStage| {
        let thumb = ElementHandle::find_by_element_id(main.ui(), "ScrollBar::thumb").next().expect("a scroll bar");
        center(&thumb)
    };
    let ((x, y), button) = (grip(&main), PointerEventButton::Left);
    let (from, to) = (LogicalPosition::new(x, y), LogicalPosition::new(x, y + 100.0));
    send(&mut main, WindowEvent::PointerMoved { position: from });
    send(&mut main, WindowEvent::PointerPressed { position: from, button });
    send(&mut main, WindowEvent::PointerMoved { position: to });
    send(&mut main, WindowEvent::PointerReleased { position: to, button });
    assert!((grip(&main).1 - to.y).abs() < 1.0, "把手跟著滑鼠：{:?}", grip(&main));
    let dragged = offset(&main);
    assert!(dragged > page + 1000.0, "{dragged}");
    assert!(indexes(&main).contains(&((dragged / ROW) as usize)), "列也跟著");

    wheel(&mut main, 300.0, 100.0, -1000.0);
    assert!(grip(&main).1 < y, "滾輪之後把手回到上面");
}

#[test]
fn 上面多了列_看得到的列不動_停在最上面時新的列看得到() {
    let more = || {
        with_rows(many(100), |rows| {
            let new = [201, 202, 203].map(|id| with_id(&rows[0], id));
            rows.splice(0..0, new);
        })
    };
    let mut main = showing(many(100));
    apply(&mut main, more());
    assert_eq!((offset(&main), main.window.list.run_at(0)), (0.0, Some(201)));

    let mut main = showing(many(100));
    scroll_to(&mut main, 1000.0);
    let before = top_of(&main, 20);
    apply(&mut main, more());
    assert_eq!((offset(&main), top_of(&main, 20)), (1000.0 + 3.0 * ROW, before));

    // 看得到的其中一列重跑、跳到最上面：不跟著它跑，看得到的第一列留在原地。
    let rerun = |id: i64| {
        with_rows(more(), |rows| {
            let from = rows.iter().position(|row| row.run.id == id).unwrap();
            let row = rows.remove(from);
            rows.insert(0, row);
        })
    };
    let first = main.window.list.state(main.ui()).first.unwrap().run_id;
    let before = top_of(&main, first);
    apply(&mut main, rerun(first + 1));
    assert_eq!((main.window.list.run_at(0), top_of(&main, first)), (Some(first + 1), before));
    // 跳走的就是第一列：它下面的留在原地。
    apply(&mut main, more());
    let before = top_of(&main, first + 1);
    apply(&mut main, rerun(first));
    assert_eq!((main.window.list.run_at(0), top_of(&main, first + 1)), (Some(first), before));

    // 變少到不必捲。
    apply(&mut main, many(3));
    assert_eq!((offset(&main), indexes(&main)), (0.0, vec![0, 1, 2]));
    apply(&mut main, many(0));
    assert_eq!((indexes(&main), list(&main).get_content_height()), (vec![], 0.0));
}

// ── 選取與鍵盤 ──────────────────────────────────────────────────────────

#[test]
fn 左鍵與右鍵按下就選取_報讀軟體也可以() {
    let mut main = showing(data::snapshot("docs"));
    assert_eq!(selected(&main), None);
    click(&mut main, 480.0, 2.0 * ROW + 5.0, PointerEventButton::Left);
    assert_eq!((selected(&main), focus(&main)), (Some(5008), Some(FocusTarget::RunRow(5008))));
    let flags: Vec<bool> = rows(&main).iter().map(|row| row.accessible_item_selected() == Some(true)).collect();
    assert_eq!(flags.iter().position(|selected| *selected), Some(2));
    assert_eq!(flags.iter().filter(|selected| **selected).count(), 1);

    // 按下的當下就選取，不等放開。
    let (position, button) = (position(&main, 480.0, 5.0), PointerEventButton::Right);
    send(&mut main, WindowEvent::PointerPressed { position, button });
    assert_eq!(selected(&main), Some(5010));
    send(&mut main, WindowEvent::PointerReleased { position, button });
    key(&mut main, Key::Escape);

    rows(&main)[3].invoke_accessible_default_action();
    assert!(main.pump().is_empty());
    assert_eq!(selected(&main), Some(5007));

    // 中鍵不選取。
    click(&mut main, 480.0, 5.0, PointerEventButton::Middle);
    assert_eq!(selected(&main), Some(5007));

    // 列下面的空白處：不選取。
    let mut few = showing(data::snapshot("few"));
    click(&mut few, 480.0, 400.0, PointerEventButton::Left);
    assert_eq!((selected(&few), focus(&few)), (None, None));
}

#[test]
fn 點只露出一部分的列會捲到整列看得見() {
    let mut main = showing(many(100));
    let page = list(&main).get_view_height();
    let last = (page / ROW) as usize;
    click(&mut main, 480.0, page - 3.0, PointerEventButton::Left);
    assert_eq!(selected(&main), main.window.list.run_at(last));
    assert_eq!(offset(&main), (last + 1) as f32 * ROW - page);
}

#[test]
fn 方向鍵與換頁_選取跟著焦點_捲到看得見() {
    let mut main = showing(many(100));
    let page = list(&main).get_view_height();
    click(&mut main, 480.0, 5.0, PointerEventButton::Left);
    key(&mut main, Key::DownArrow);
    key(&mut main, Key::DownArrow);
    key(&mut main, Key::UpArrow);
    assert_eq!((selected(&main), offset(&main)), (Some(2), 0.0));

    key(&mut main, Key::PageDown);
    assert_eq!((selected(&main), offset(&main)), (Some((page / ROW) as i64), 0.0), "先到這一頁最下面整列看得見的");
    key(&mut main, Key::PageDown);
    assert_eq!((selected(&main), offset(&main)), (Some((2.0 * page / ROW) as i64), page), "再捲一頁");

    let end = 100.0 * ROW - page;
    key(&mut main, Key::End);
    assert_eq!((selected(&main), offset(&main)), (Some(100), end));
    key(&mut main, Key::DownArrow);
    assert_eq!(selected(&main), Some(100));
    key(&mut main, Key::PageUp);
    key(&mut main, Key::PageUp);
    assert_eq!(offset(&main), end - page);
    key(&mut main, Key::Home);
    assert_eq!((selected(&main), offset(&main)), (Some(1), 0.0));
    key(&mut main, Key::UpArrow);
    assert_eq!(selected(&main), Some(1));

    // 滾輪捲走之後，方向鍵從原本那一列接著走，並捲回來。
    scroll_to(&mut main, 3000.0);
    let built: Vec<i32> = list(&main).get_rows().iter().map(|row| row.index).collect();
    assert_eq!(built[0], 0, "有焦點的列一直留著：{built:?}");
    key(&mut main, Key::DownArrow);
    assert_eq!((selected(&main), offset(&main)), (Some(2), ROW));
}

#[test]
fn 按_enter_開啟選取的_run() {
    let mut main = showing(data::snapshot("docs"));
    click(&mut main, 480.0, 5.0, PointerEventButton::Left);
    key(&mut main, Key::DownArrow);
    let expected = view(&main).rows[1].run_url_text.clone();
    assert_eq!(opened(&key(&mut main, Key::Return)), expected);
}

#[test]
fn 有焦點的列不見了_選取取消_方向鍵從原本的位置接著走() {
    let without_fourth = || {
        with_rows(data::snapshot("docs"), |rows| {
            rows.remove(3);
        })
    };
    let mut main = showing(data::snapshot("docs"));
    click(&mut main, 480.0, 3.0 * ROW + 5.0, PointerEventButton::Left);
    assert_eq!(selected(&main), Some(5007));
    apply(&mut main, without_fourth());
    assert_eq!((selected(&main), focus(&main)), (None, None));
    assert!(key(&mut main, Key::Return).is_empty(), "沒有選取的列，Enter 不開任何東西");
    key(&mut main, Key::DownArrow);
    assert_eq!(selected(&main), Some(5006), "接手那個位置的列");

    let mut main = showing(data::snapshot("docs"));
    click(&mut main, 480.0, 3.0 * ROW + 5.0, PointerEventButton::Left);
    apply(&mut main, without_fourth());
    key(&mut main, Key::UpArrow);
    assert_eq!(selected(&main), Some(5008));
}

#[test]
fn 按住左鍵拖過去_選取跟著滑鼠_拖出去時繼續捲() {
    let mut main = showing(many(100));
    let (page, button) = (list(&main).get_view_height(), PointerEventButton::Left);
    let down = position(&main, 480.0, 5.0);
    send(&mut main, WindowEvent::PointerPressed { position: down, button });
    let fourth = position(&main, 480.0, 3.0 * ROW + 5.0);
    send(&mut main, WindowEvent::PointerMoved { position: fourth });
    assert_eq!(selected(&main), Some(4));

    let outside = position(&main, 480.0, page + 8.0);
    send(&mut main, WindowEvent::PointerMoved { position: outside });
    for _ in 0..20 {
        wait(Duration::from_millis(50));
        main.pump();
    }
    let far = selected(&main).unwrap();
    assert!(far > 15 && offset(&main) > 0.0, "停在外面不動也繼續：{far}");
    send(&mut main, WindowEvent::PointerReleased { position: outside, button });
    wait(Duration::from_millis(200));
    main.pump();
    assert_eq!(selected(&main), Some(far), "放開就停");

    // 往上拖出去。
    let inside = position(&main, 480.0, 200.0);
    send(&mut main, WindowEvent::PointerPressed { position: inside, button });
    let above = position(&main, 480.0, -20.0);
    send(&mut main, WindowEvent::PointerMoved { position: above });
    let before = selected(&main).unwrap();
    wait(Duration::from_millis(60));
    main.pump();
    assert_eq!(selected(&main), Some(before - 1));
    send(&mut main, WindowEvent::PointerReleased { position: above, button });

    // 從空白處按下：不是拖曳列。
    let mut few = showing(data::snapshot("few"));
    let empty = position(&few, 480.0, 400.0);
    send(&mut few, WindowEvent::PointerPressed { position: empty, button });
    let row = position(&few, 480.0, 5.0);
    send(&mut few, WindowEvent::PointerMoved { position: row });
    assert_eq!(selected(&few), None);
}

// ── 焦點在更新、捲動與重建之後 ──────────────────────────────────────────

/// 內容更新、換順序、捲出去：按鈕上的焦點都還在。
#[test]
fn 按鈕上的焦點在更新與捲動之後還在() {
    let actions = "https://github.com/octo-org/sample-app/actions";
    let mut main = showing(many(100));
    click(&mut main, 480.0, 2.0 * ROW + 5.0, PointerEventButton::Left);
    key(&mut main, Key::Tab);
    let button = Some(FocusTarget::RowButton(3));
    assert_eq!(focus(&main), button);

    let updated = with_rows(many(100), |rows| {
        change_run(&mut rows[2], |run| run.display_title = "新的標題".to_owned());
        let new = with_id(&rows[0], 300);
        rows.insert(0, new);
    });
    apply(&mut main, updated);
    assert_eq!(focus(&main), button);
    // 重跑，跳到最上面：那一列的元件是重新建立的。
    let moved = with_rows(many(100), |rows| {
        let row = rows.remove(2);
        rows.insert(0, row);
    });
    apply(&mut main, moved);
    assert_eq!((focus(&main), main.window.list.run_at(0)), (button, Some(3)));
    assert_eq!(opened(&key(&mut main, Key::Return)), actions);

    scroll_to(&mut main, 4000.0);
    assert_eq!(opened(&key(&mut main, Key::Return)), actions);

    // 那一列不見了：焦點留在清單上，按鍵才有人收。
    let without = with_rows(many(100), |rows| {
        rows.remove(2);
    });
    apply(&mut main, without);
    assert_eq!(focus(&main), None);
    key(&mut main, Key::DownArrow);
    assert_eq!(selected(&main), Some(1));
}

/// 有焦點的分支因為視窗變窄藏起來：焦點回到那一列，按鍵還有人收。
#[test]
fn 有焦點的按鈕藏起來時焦點回到那一列() {
    let mut main = showing(many(100));
    click(&mut main, 480.0, ROW + 5.0, PointerEventButton::Left);
    // 這些列的觸發說明不是連結：repo 的下一個就是分支。
    key(&mut main, Key::Tab);
    key(&mut main, Key::Tab);
    assert!(opened(&key(&mut main, Key::Return)).contains("/tree/"), "焦點在分支上");
    main.ui().window().set_size(slint::LogicalSize::new(800.0, 640.0));
    assert!(main.pump().is_empty());
    assert_eq!(focus(&main), Some(FocusTarget::RunRow(2)));
    key(&mut main, Key::DownArrow);
    assert_eq!(selected(&main), Some(3));
}

/// 收到系統匣時視窗整個丟掉；再打開時回到原本的地方，期間多了幾列也一樣。
#[test]
fn 視窗重建之後位置_選取與焦點都還在() {
    // 窄的視窗：有「第 2 次嘗試」的 65 高，其他 56。
    let mixed = || {
        with_rows(many(200), |rows| {
            for row in rows.iter_mut().step_by(3) {
                change_run(row, |run| run.run_attempt = 1);
            }
        })
    };
    let reopened = |snapshot, state: &RunListState| MainStage::reopened(LANGUAGE, state, snapshot, 776.0, 640.0);

    let mut main = sized(mixed(), 776.0, 640.0);
    scroll_to(&mut main, 5000.0);
    click(&mut main, 300.0, 200.0, PointerEventButton::Left);
    key(&mut main, Key::Tab);
    let (run_id, focused) = (selected(&main).unwrap(), focus(&main));
    assert_eq!(focused, Some(FocusTarget::RowButton(run_id)));
    let top = top_of(&main, run_id);
    let state = main.window.list.state(main.ui());
    drop(main);

    let more = with_rows(mixed(), |rows| {
        let new = with_id(&rows[1], 900);
        rows.insert(0, new);
    });
    let mut main = reopened(more, &state);
    assert_eq!((top_of(&main, run_id), focus(&main)), (top, focused));
    key(&mut main, Key::DownArrow);
    assert_eq!(selected(&main), Some(run_id + 1));
    drop(main);

    // 原本看得到的第一列不見了：接手的是它下一列。
    let first = state.first.expect("some rows").run_id;
    let main = reopened(with_rows(mixed(), |rows| rows.retain(|row| row.run.id != first)), &state);
    assert_eq!(main.window.list.state(main.ui()).first.unwrap().run_id, first + 1);
    drop(main);

    // 焦點本來就不在清單裡：不搶。
    let main = reopened(mixed(), &RunListState { target: None, ..state });
    assert_eq!((focus(&main), top_of(&main, run_id)), (None, top));
}

/// 停在最上面收起來的：再打開時看得到期間的新的列。
#[test]
fn 停在最上面的視窗重建之後還是在最上面() {
    let main = showing(many(100));
    let state = main.window.list.state(main.ui());
    drop(main);
    let more = with_rows(many(100), |rows| {
        let new = with_id(&rows[0], 900);
        rows.insert(0, new);
    });
    let main = MainStage::reopened(LANGUAGE, &state, more, 1000.0, 640.0);
    assert_eq!((offset(&main), main.window.list.run_at(0)), (0.0, Some(900)));
}

/// 還沒有快照時就打開：等有列了才捲到原本的地方。
#[test]
fn 重建時還沒有列_等有了再回到原本的地方() {
    let mut main = showing(many(100));
    scroll_to(&mut main, 1234.0);
    let state = main.window.list.state(main.ui());
    drop(main);
    let mut main = MainStage::reopened(LANGUAGE, &state, data::empty(), 1000.0, 640.0);
    assert_eq!(offset(&main), 0.0);
    apply(&mut main, many(100));
    assert_eq!(offset(&main), 1234.0);
}
