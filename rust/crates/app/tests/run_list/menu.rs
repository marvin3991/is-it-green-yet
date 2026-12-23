//! run 選單：怎麼打開、開在哪裡、每一項做什麼、停用的原因、關掉後焦點回到哪裡。

use slint::Model;

use super::support::data;
use super::support::headless::{exists, find};
use super::*;

/// 開著的選單的每一項；分隔線是 `-`。沒開時是空的。
fn menu(main: &MainStage) -> Vec<String> {
    let list = list(main);
    if !list.get_menu_open() {
        return Vec::new();
    }
    let text = |entry: ui::MenuEntry| if entry.separator { "-".to_owned() } else { entry.text.into() };
    list.get_menu().iter().map(text).collect()
}

/// 選單的外框：左、上、寬、高。
fn bounds(main: &MainStage) -> (f32, f32, f32, f32) {
    let surface = ElementHandle::find_by_element_id(main.ui(), "MenuLayer::surface").next().expect("an open menu");
    let (position, size) = (surface.absolute_position(), surface.size());
    (position.x, position.y, size.width, size.height)
}

fn open(main: &mut MainStage, row: usize) {
    assert!(click_part(main, "more", row).is_empty());
    assert!(!menu(main).is_empty());
}

#[test]
fn 更多按鈕開的選單在按鈕下面_選取那一列_關掉後焦點回到按鈕() {
    let mut main = sized(data::snapshot("writes"), 1300.0, 700.0);
    let more = part(&main, "more", 0);
    open(&mut main, 0);
    assert_eq!(selected(&main), Some(5010));
    let expected = [
        "開啟 run",
        "開啟 PR",
        "開啟 commit",
        "複製 run 網址",
        "複製失敗 log",
        "靜音此 repo",
        "-",
        "重跑失敗的 job",
        "整個 run 重跑",
        "取消這次執行",
    ];
    assert_eq!(menu(&main), expected);
    let (x, y, width, height) = bounds(&main);
    assert_eq!(y, more.absolute_position().y + more.size().height);
    // 太靠右時往內移，不超出視窗（框線以內）。
    assert_eq!(x + width, 1300.0 - 1.0);
    // 9 項各 33、分隔線 9、框線與內距 10（參考圖 menu-run-failed-writes）。
    assert_eq!(height, 316.0);

    key(&mut main, Key::Escape);
    assert!(menu(&main).is_empty());
    assert_eq!(focus(&main), Some(FocusTarget::RowButton(5010)));
    // 再按 Enter 是再打開選單，不是開啟 run。
    assert!(key(&mut main, Key::Return).is_empty());
    assert!(!menu(&main).is_empty());
}

#[test]
fn 右鍵選單開在滑鼠的位置_點外面關掉_焦點在那一列() {
    let mut main = showing(data::snapshot("docs"));
    click(&mut main, 480.0, ROW + 40.0, PointerEventButton::Right);
    assert_eq!(selected(&main), Some(5009));
    let (left, top, ..) = bounds(&main);
    assert_eq!((left, top), at(&main, 480.0, ROW + 40.0));

    click(&mut main, 100.0, 4.0 * ROW + 5.0, PointerEventButton::Left);
    assert!(menu(&main).is_empty());
    assert_eq!(selected(&main), Some(5009), "點外面只關掉選單，不會點到下面的列");
    assert_eq!(focus(&main), Some(FocusTarget::RunRow(5009)));

    // 在連結與按鈕上按右鍵也是那一列的選單。
    for (id, row, run_id) in [("repo", 3, 5007), ("branch", 0, 5010), ("more", 2, 5008), ("trigger", 1, 5009)] {
        let part = part(&main, id, row);
        assert!(click_element(&mut main, &part, PointerEventButton::Right).is_empty());
        assert_eq!((selected(&main), menu(&main).is_empty()), (Some(run_id), false), "{id}");
        key(&mut main, Key::Escape);
        assert_eq!(focus(&main), Some(FocusTarget::RunRow(run_id)), "{id}");
    }

    // 列下面的空白處沒有選單。
    let mut few = showing(data::snapshot("few"));
    click(&mut few, 480.0, 400.0, PointerEventButton::Right);
    assert!(menu(&few).is_empty());
}

/// 按鈕有焦點時在別列按右鍵：選單拿得到鍵盤焦點，關掉後是右鍵那一列。
#[test]
fn 焦點在別列的按鈕上時按右鍵() {
    let mut main = showing(data::snapshot("docs"));
    click_part(&mut main, "repo", 3);
    click(&mut main, 480.0, 5.0, PointerEventButton::Right);
    key(&mut main, Key::DownArrow);
    let url = view(&main).rows[0].run_url_text.clone();
    assert_eq!(opened(&key(&mut main, Key::Return)), url);
    assert_eq!(focus(&main), Some(FocusTarget::RunRow(5010)));
}

#[test]
fn 用鍵盤打開的選單在那一列中間_方向鍵與_enter() {
    let mut main = showing(data::snapshot("docs"));
    click(&mut main, 480.0, 3.0 * ROW + 5.0, PointerEventButton::Left);
    key(&mut main, Key::UpArrow);
    main.press(&[Key::Shift], Key::F10);
    let (x, y, width, height) = bounds(&main);
    let (middle_x, middle_y) = center(&rows(&main)[2]);
    assert!((x + width / 2.0 - middle_x).abs() < 1.0 && (y + height / 2.0 - middle_y).abs() < 1.0);

    // 一開始沒有醒目的項目（同 WPF）：往下一次是第一項，往上一次是最後一項。
    key(&mut main, Key::DownArrow);
    key(&mut main, Key::DownArrow);
    let commit = opened(&key(&mut main, Key::Return));
    assert!(commit.starts_with("https://github.com/octo-org/sample-app/commit/"), "{commit}");
    assert!(menu(&main).is_empty());
    assert_eq!(focus(&main), Some(FocusTarget::RunRow(5008)));

    key(&mut main, Key::Menu);
    assert!(!menu(&main).is_empty(), "選單鍵");
    key(&mut main, Key::F5);
    assert!(!menu(&main).is_empty(), "開著時按鍵都是選單的");
}

/// 有焦點的列靠近上緣時，置中的選單不會超出視窗。
#[test]
fn 用鍵盤打開的選單不超出視窗() {
    let mut main = sized(data::snapshot("writes"), 600.0, 400.0);
    click(&mut main, 300.0, 5.0, PointerEventButton::Left);
    key(&mut main, Key::Menu);
    let (x, y, width, height) = bounds(&main);
    assert!(x >= 1.0 && y >= 1.0 && x + width <= 599.0 && y + height <= 399.0, "{x} {y} {width} {height}");
}

#[test]
fn 選單的每一項做什麼() {
    let mut main = showing(data::snapshot("writes"));
    let choose = |main: &mut MainStage, text: &str| {
        open(main, 0);
        let entry = find(main.ui(), text);
        let effects = click_element(main, &entry, PointerEventButton::Left);
        assert!(menu(main).is_empty(), "{text}：點了就關掉");
        effects
    };
    let url = view(&main).rows[0].run_url_text.clone();
    assert_eq!(opened(&choose(&mut main, "開啟 run")), url);
    assert_eq!(opened(&choose(&mut main, "開啟 PR")), "https://github.com/octo-org/sample-app/pull/17");
    let commit = opened(&choose(&mut main, "開啟 commit"));
    assert!(commit.starts_with("https://github.com/octo-org/sample-app/commit/"), "{commit}");
    let copy = choose(&mut main, "複製 run 網址");
    assert!(matches!(&copy[..], [MainEffect::SetClipboard(write)] if write.text == url), "{copy:?}");
    let log = choose(&mut main, "複製失敗 log");
    assert!(matches!(&log[..], [MainEffect::CopyFailedLog(request)] if request.run_id == 5010), "{log:?}");
    let write = choose(&mut main, "重跑失敗的 job");
    assert!(matches!(&write[..], [MainEffect::ShowConfirm(_)]), "{write:?}");
    // 靜音只告訴引擎，不要 App 做事；訊息條說靜音了。
    assert!(choose(&mut main, "靜音此 repo").is_empty());
    assert!(main.logic.view(main.stage.host.settings()).snackbar.is_some());
}

#[test]
fn 停用的項目點了不動作_提示說明原因_內容跟著快照() {
    let mut main = showing(data::snapshot("writes"));
    open(&mut main, 0);
    let cancel = find(main.ui(), "取消這次執行");
    assert_eq!(cancel.accessible_enabled(), Some(false));
    assert_eq!(cancel.accessible_description().as_deref(), Some("已完成"));
    hover_element(&mut main, &cancel);
    assert_eq!(ui::Tips::get(main.ui()).get_text(), "已完成");
    assert!(click_element(&mut main, &cancel, PointerEventButton::Left).is_empty());
    assert!(!menu(&main).is_empty(), "還開著");

    // 寫入功能被關掉了：開著的選單馬上少掉那幾項，位置不變。
    let (_, top, ..) = bounds(&main);
    let mut without_writes = data::snapshot("writes");
    without_writes.writes_enabled = false;
    apply(&mut main, without_writes);
    assert_eq!(menu(&main).len(), 6);
    assert_eq!(bounds(&main).1, top);
}

/// 開著選單的那一筆不見了：選單照樣能用，作用在原本那一筆。
#[test]
fn 選單開著時那一列不見了也能用() {
    let mut main = showing(data::snapshot("docs"));
    let url = view(&main).rows[1].run_url_text.clone();
    open(&mut main, 1);
    let without = with_rows(data::snapshot("docs"), |rows| {
        rows.remove(1);
    });
    apply(&mut main, without);
    assert_eq!(view(&main).rows[1].run_id, 5009, "開著時延後移除");
    let entry = find(main.ui(), "開啟 run");
    assert_eq!(opened(&click_element(&mut main, &entry, PointerEventButton::Left)), url);
    assert_eq!(view(&main).rows[1].run_id, 5008, "關掉就套用");
}

#[test]
fn 已標記的項目打勾_報讀名稱說已標記() {
    let mut main = showing(data::snapshot("docs"));
    open(&mut main, 1);
    let entries: Vec<ui::MenuEntry> = list(&main).get_menu().iter().collect();
    let watch = entries.iter().find(|entry| entry.checked).expect("a tick");
    assert_eq!(watch.text, "這筆完成時通知我");
    assert_ne!(watch.accessible_name, watch.text);
    assert!(exists(main.ui(), &watch.accessible_name));
    assert!(list(&main).get_menu_has_check_column());
    // 已完成的 run 沒有可以勾的項目，左邊不留空。
    key(&mut main, Key::Escape);
    open(&mut main, 0);
    assert!(!list(&main).get_menu_has_check_column());
}
