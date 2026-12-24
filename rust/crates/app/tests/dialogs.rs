//! repo 管理頁、確認與錯誤與授權對話框、提示：每一件使用者做的事怎麼到畫面邏輯，邏輯的結果怎麼回到畫面。
//! 接上真的畫面邏輯，沒有引擎在跑，也沒有真的視窗；整個 App 一起跑的在 `tests/real_dialogs.rs`，英文與換語言在
//! `tests/dialogs_english.rs`。
//!
//! 鍵盤的順序是用 C# 版的視窗實測的（2026-12-24，送按鍵給 WPF 的視窗，記下焦點、選取與捲動的位置）。

#[path = "support/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Duration;

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use iigy_app::ui;
use iigy_core::engine::EngineCommand;
use iigy_core::github::WriteAction;
use iigy_core::localization::AppLanguage;
use iigy_core::models::RepoOverride;
use iigy_core::time::TimeSpan;
use iigy_presenter::toast::ToastEffect;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Global, LogicalPosition};
use support::dialogs::{self, DialogStage, RepoStage, ToastStage};
use support::gallery::Gallery;
use support::headless::{
    self, center, click, click_on, dead_areas, exists, find, focused, hover, hover_on, press, press_with, settle, wait,
};
use support::picture::Picture;

const ZH: AppLanguage = AppLanguage::TraditionalChinese;

/// 少了參考圖用的字型時，量出來的位置會不同：說明並跳過。
fn fonts_are_missing() -> bool {
    headless::install();
    let missing = !(headless::has_font("Consolas") && headless::has_font("Microsoft JhengHei UI"));
    if missing {
        println!("這台電腦沒有 Consolas 或微軟正黑體，跳過");
    }
    missing
}

/// 左上角與大小。
fn area(element: &ElementHandle) -> (f32, f32, f32, f32) {
    let (position, size) = (element.absolute_position(), element.size());
    (position.x, position.y, size.width, size.height)
}

fn drag(window: &impl ComponentHandle, from: (f32, f32), to: (f32, f32)) {
    let position = |(x, y): (f32, f32)| LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    hover(window, from.0, from.1);
    let window = window.window();
    window.dispatch_event(WindowEvent::PointerPressed { position: position(from), button });
    window.dispatch_event(WindowEvent::PointerMoved { position: position(((from.0 + to.0) / 2.0, to.1)) });
    window.dispatch_event(WindowEvent::PointerMoved { position: position(to) });
    window.dispatch_event(WindowEvent::PointerReleased { position: position(to), button });
    settle();
}

/// 剪貼簿的內容：貼進別的視窗的輸入框（同一個執行緒的視窗共用剪貼簿）。
fn clipboard() -> String {
    let gallery = Gallery::shown(820.0, 860.0);
    click_on(&gallery, "搜尋");
    press_with(&gallery, &[Key::Control], 'v');
    gallery.get_search().into()
}

// ── repo 管理頁：內容 ────────────────────────────────────────────────────

fn repos(width: f32, height: f32) -> RepoStage {
    let stage = RepoStage::new(ZH, || Some(dialogs::repos()), width, height);
    assert_eq!(stage.host.posted(), [EngineCommand::RepoManagerOpened], "打開時請引擎抓一次");
    stage
}

fn rows(stage: &RepoStage) -> Vec<ElementHandle> {
    let mut rows = ElementQuery::from_root(&stage.ui)
        .match_descendants()
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all();
    rows.sort_by_key(ElementHandle::accessible_item_index);
    // 同一個元件會被找到好幾次（它裡面每一層各一次）。
    rows.dedup_by_key(|row| row.accessible_item_index());
    rows
}

/// 選取的是第幾列（從 1 開始），沒有時是 0。
fn selected(stage: &RepoStage) -> usize {
    let row = rows(stage).into_iter().find(|row| row.accessible_item_selected() == Some(true));
    row.and_then(|row| row.accessible_item_index()).map_or(0, |index| index + 1)
}

fn names(stage: &RepoStage) -> Vec<String> {
    let name = |row: ElementHandle| row.accessible_label().unwrap().split('，').next().unwrap().to_owned();
    rows(stage).into_iter().map(name).collect()
}

#[test]
fn 管理頁_報讀得到名稱_狀態_位置與停用的原因() {
    let stage = repos(720.0, 900.0);
    assert_eq!(dead_areas(&stage.ui), [""; 0]);
    let rows = rows(&stage);
    assert_eq!(rows.len(), 9);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row.accessible_item_index(), Some(index));
        assert_eq!(row.accessible_item_selectable(), Some(true));
    }
    assert_eq!(rows[3].accessible_label().as_deref(), Some("someone/collab-tool，協作，略過，協作 repo"));

    // 每一列都有同名的按鈕，報讀名稱要分得出是哪一列的。
    let mute = find(&stage.ui, "取消靜音 octocat/muted-repo");
    assert_eq!((mute.accessible_role(), mute.accessible_enabled()), (Some(AccessibleRole::Button), Some(true)));
    let force = find(&stage.ui, "強制納入 octo-org/legacy");
    assert_eq!(force.accessible_enabled(), Some(false));
    assert_eq!(force.accessible_description().as_deref(), Some("已封存，不能強制納入"));

    let list = find(&stage.ui, "repo 清單");
    assert_eq!((list.accessible_role(), list.accessible_item_count()), (Some(AccessibleRole::List), Some(9)));
    assert_eq!(find(&stage.ui, "搜尋").accessible_role(), Some(AccessibleRole::TextInput));
    assert_eq!(find(&stage.ui, "只看略過").accessible_checked(), Some(false));
    assert!(exists(&stage.ui, "共 9 個 repo · 監看中 4 · 略過 5"));
    assert!(exists(&stage.ui, "關閉"));
}

/// 座標取自 C# 版畫的 repos 與 repos-tall-480。
#[test]
fn 管理頁_寬版與窄版的位置和csharp版相同() {
    if fonts_are_missing() {
        return;
    }
    let mut stage = repos(720.0, 900.0);
    let heights = |stage: &RepoStage| -> Vec<f32> { rows(stage).iter().map(|row| row.size().height).collect() };
    let wide = [79.0, 49.0, 51.0, 51.0, 49.0, 51.0, 51.0, 51.0, 51.0];
    assert_eq!(heights(&stage), wide);
    assert_eq!(area(&find(&stage.ui, "搜尋")).1, 45.0);
    assert_eq!(area(&find(&stage.ui, "只看略過")), (219.0, 49.0, 86.0, 20.0));
    // 每一列的四欄對齊；上下置中，差奇數時捨入到偶數（105、170、219）。
    let button = |stage: &RepoStage, label: &str| area(&find(&stage.ui, label));
    assert_eq!(button(&stage, "靜音 octo-org/sample-app"), (521.0, 170.0, 72.0, 28.0));
    assert_eq!(button(&stage, "強制納入 octo-org/sample-app"), (599.0, 170.0, 96.0, 28.0));
    assert_eq!(button(&stage, "靜音 octocat/api-server"), (521.0, 219.0, 72.0, 28.0));
    assert_eq!(button(&stage, "靜音 octo-org/a-very-long-repository-name-for-layout-testing").1, 105.0);

    // 出現捲軸時整列往左讓 17。
    stage.show(720.0, 560.0);
    assert_eq!(button(&stage, "靜音 octo-org/sample-app").0, 504.0);

    stage.show(480.0, 1000.0);
    // 第 1 列在 C# 版是 113：英文字比較窄，這個寬度的原因少換一行（14）。
    let compact = [99.0, 69.0, 85.0, 85.0, 69.0, 85.0, 85.0, 85.0, 85.0];
    assert_eq!(heights(&stage), compact);
    assert_eq!(button(&stage, "靜音 octo-org/sample-app"), (281.0, 225.0 - 14.0, 72.0, 28.0));

    // 中文的四欄都是漢字，寬度和 WPF 相同，門檻也一樣：538 以下是窄版。
    let is_compact = |stage: &RepoStage| ui::RepoManagerData::get(&stage.ui).get_compact();
    stage.show(539.0, 560.0);
    assert!(!is_compact(&stage));
    stage.show(538.0, 560.0);
    assert!(is_compact(&stage));
}

#[test]
fn 管理頁_空的時候說明原因() {
    let empty_text = |stage: &RepoStage| String::from(ui::RepoManagerData::get(&stage.ui).get_empty_text());
    let mut stage = RepoStage::new(ZH, || None, 720.0, 560.0);
    assert_eq!(empty_text(&stage), "正在載入");
    assert!(exists(&stage.ui, "正在載入"));
    stage.apply(support::data::empty());
    let none = empty_text(&stage);
    assert!(exists(&stage.ui, &none) && none != "正在載入", "{none}");
    stage.apply(dialogs::repos());
    assert_eq!((empty_text(&stage).as_str(), rows(&stage).len() > 5), ("", true));
    assert!(!exists(&stage.ui, &none));
}

// ── repo 管理頁：滑鼠 ────────────────────────────────────────────────────

fn posted(repo_id: i64, muted: bool, force_included: bool) -> EngineCommand {
    EngineCommand::SetOverride { repo_id, value: RepoOverride { muted, force_included } }
}

#[test]
fn 管理頁_靜音與強制納入送給引擎_按鈕的字先換() {
    let mut stage = repos(720.0, 900.0);
    click_on(&stage.ui, "靜音 octo-org/sample-app");
    stage.pump();
    assert_eq!(stage.host.posted(), [posted(1, true, false)]);
    assert!(exists(&stage.ui, "取消靜音 octo-org/sample-app"), "快照還沒回來，字先換");
    assert_eq!(focused(&stage.ui), "取消靜音 octo-org/sample-app", "焦點留在按鈕上");
    assert_eq!(selected(&stage), 0, "按按鈕不會選取那一列");

    click_on(&stage.ui, "強制納入 someone/collab-tool");
    stage.pump();
    // 報讀軟體按下去，和滑鼠一樣。
    find(&stage.ui, "取消強制納入 octocat/forked-lib").invoke_accessible_default_action();
    stage.pump();
    let [first, second] = &stage.host.posted()[..] else { panic!("各送一次") };
    assert!(matches!(first, EngineCommand::SetOverride { value: RepoOverride { force_included: true, .. }, .. }));
    assert!(matches!(second, EngineCommand::SetOverride { value: RepoOverride { force_included: false, .. }, .. }));

    // 停用的：點到的是底下的列。
    click_on(&stage.ui, "強制納入 octo-org/legacy");
    stage.pump();
    assert_eq!(stage.host.posted(), []);
    assert_eq!(selected(&stage), 7);
}

/// 事件還在排隊時列的順序變了：要改的仍然是使用者按的那一個 repo。
#[test]
fn 管理頁_按鈕認的是repo_不是第幾列() {
    let mut stage = repos(720.0, 900.0);
    click_on(&stage.ui, "靜音 octo-org/sample-app");
    let mut changed = dialogs::repos();
    Arc::make_mut(&mut changed.repos).reverse();
    stage.apply(changed);
    assert_eq!(stage.host.posted(), [posted(1, true, false)]);
}

#[test]
fn 管理頁_點一列就選取_左右鍵都算() {
    let mut stage = repos(720.0, 900.0);
    let blank = |stage: &RepoStage, row: usize| {
        let (x, y, ..) = area(&rows(stage)[row]);
        (x + 250.0, y + 8.0)
    };
    let (x, y) = blank(&stage, 2);
    click(&stage.ui, x, y, PointerEventButton::Left);
    assert_eq!(selected(&stage), 3);
    // 點名稱、小標也算。
    click_on(&stage.ui, "octocat/forked-lib");
    assert_eq!(selected(&stage), 5);
    let (x, y) = blank(&stage, 0);
    click(&stage.ui, x, y, PointerEventButton::Right);
    assert_eq!(selected(&stage), 1);
    assert_eq!(focused(&stage.ui), rows(&stage)[0].accessible_label().unwrap().as_str());
    rows(&stage)[5].invoke_accessible_default_action();
    settle();
    assert_eq!(selected(&stage), 6);

    // 選取的那一列被篩掉：不再選取，清掉搜尋之後也不會回來（同 WPF）。
    click_on(&stage.ui, "搜尋");
    for letter in "octocat".chars() {
        press(&stage.ui, letter);
    }
    stage.pump();
    assert_eq!(selected(&stage), 0);
    press(&stage.ui, Key::Escape);
    stage.pump();
    assert_eq!((rows(&stage).len(), selected(&stage)), (9, 0));
}

#[test]
fn 管理頁_滑過一列換底色_按鈕上也算() {
    const HOVER: [u8; 3] = [0x22, 0x2D, 0x36];
    let stage = repos(720.0, 900.0);
    let (x, y, ..) = area(&rows(&stage)[1]);
    let corner = ((x + 20.0) as u32, (y + 3.0) as u32);
    let color = |stage: &RepoStage| Picture::of(&stage.ui).at(corner.0, corner.1);
    // 底色在框線的裡面：相鄰的兩列不會連在一起。
    let edge = |stage: &RepoStage| Picture::of(&stage.ui).at(corner.0, y as u32);
    assert_ne!(color(&stage), HOVER);
    hover(&stage.ui, x + 250.0, y + 20.0);
    assert_eq!(color(&stage), HOVER);
    assert_ne!(edge(&stage), HOVER);
    hover_on(&stage.ui, "靜音 octo-org/sample-app");
    assert_eq!(color(&stage), HOVER, "滑鼠在按鈕上，列也還是滑過");
    hover_on(&stage.ui, "靜音 octocat/api-server");
    assert_ne!(color(&stage), HOVER);
}

#[test]
fn 管理頁_提示_名稱與停用的原因() {
    let stage = repos(720.0, 900.0);
    let tip = |stage: &RepoStage| String::from(ui::Tips::get(&stage.ui).get_text());
    hover_on(&stage.ui, "octo-org/sample-app");
    assert_eq!(tip(&stage), "octo-org/sample-app");
    hover_on(&stage.ui, "強制納入 octo-org/sample-app");
    assert_eq!(tip(&stage), "已在監看中，不需要強制納入");
    hover_on(&stage.ui, "共 9 個 repo · 監看中 4 · 略過 5");
    assert_eq!(tip(&stage), "共 9 個 repo · 監看中 4 · 略過 5");
    hover_on(&stage.ui, "靜音 octo-org/sample-app");
    assert_eq!(tip(&stage), "");
}

// ── repo 管理頁：搜尋與篩選 ───────────────────────────────────────────────

#[test]
fn 管理頁_搜尋與只看略過() {
    let mut stage = repos(720.0, 900.0);
    press_with(&stage.ui, &[Key::Control], 'f');
    stage.pump();
    assert_eq!(focused(&stage.ui), "搜尋");
    for letter in "OCTOCAT".chars() {
        press(&stage.ui, letter);
    }
    stage.pump();
    assert_eq!(
        names(&stage),
        ["octocat/api-server", "octocat/forked-lib", "octocat/old-project", "octocat/muted-repo"]
    );
    assert!(exists(&stage.ui, "共 9 個 repo · 監看中 4 · 略過 5"), "數量不受篩選影響");

    click_on(&stage.ui, "只看略過");
    stage.pump();
    assert_eq!(find(&stage.ui, "只看略過").accessible_checked(), Some(true));
    assert_eq!(names(&stage), ["octocat/old-project", "octocat/muted-repo"]);

    // Ctrl+F 又回到搜尋框，全部選取：直接打就蓋掉。
    press_with(&stage.ui, &[Key::Control], 'f');
    stage.pump();
    press(&stage.ui, 'z');
    stage.pump();
    assert_eq!(find(&stage.ui, "搜尋").accessible_value().as_deref(), Some("z"));
    assert_eq!(names(&stage), [""; 0]);
    assert!(exists(&stage.ui, "沒有符合條件的 repo。"));

    // Esc：搜尋框有字時清空，沒有字時關掉視窗。
    press(&stage.ui, Key::Escape);
    stage.pump();
    assert_eq!((names(&stage).len(), stage.closed), (5, false));
    assert_eq!(find(&stage.ui, "搜尋").accessible_value().as_deref(), Some(""));
    press(&stage.ui, Key::Escape);
    stage.pump();
    assert!(stage.closed);
}

/// 打得快時，前一個字的事件處理到的時候，框裡已經有下一個字了：不能把舊的內容寫回去。
#[test]
fn 管理頁_打字比處理快時不會掉字() {
    let mut stage = repos(720.0, 900.0);
    click_on(&stage.ui, "搜尋");
    stage.pump();
    press(&stage.ui, 'a');
    press(&stage.ui, 'p');
    let mut waiting = stage.host.events().take().into_iter();
    stage.handle(waiting.next().expect("第一個字"));
    press(&stage.ui, 'i');
    waiting.for_each(|event| stage.handle(event));
    stage.pump();
    assert_eq!(find(&stage.ui, "搜尋").accessible_value().as_deref(), Some("api"));
    assert_eq!(names(&stage), ["octocat/api-server"]);
}

#[test]
fn 管理頁_esc_焦點不在搜尋框時直接關掉() {
    let mut stage = repos(720.0, 560.0);
    click_on(&stage.ui, "搜尋");
    press(&stage.ui, 'o');
    click_on(&stage.ui, "只看略過");
    press(&stage.ui, Key::Escape);
    stage.pump();
    assert!(stage.closed);

    let mut stage = repos(720.0, 560.0);
    click_on(&stage.ui, "關閉");
    stage.pump();
    assert!(stage.closed);
}

// ── repo 管理頁：鍵盤 ────────────────────────────────────────────────────

/// 現在焦點在哪裡，寫成短的：`3` 是第 3 列，`3 靜音` 是它的按鈕。
fn place(stage: &RepoStage) -> String {
    let focused = focused(&stage.ui);
    let data = ui::RepoManagerData::get(&stage.ui);
    for (index, row) in slint::Model::iter(&data.get_rows()).enumerate() {
        let number = index + 1;
        if focused == row.name.as_str() {
            return format!("{number}");
        }
        if focused == row.mute_name.as_str() {
            return format!("{number} 靜音");
        }
        if focused == row.force_name.as_str() {
            return format!("{number} 強制");
        }
    }
    focused
}

/// 目前的焦點、選取的列、捲了多遠。
fn state(stage: &RepoStage) -> (String, usize, i32) {
    let list = find(&stage.ui, "repo 清單");
    let first = rows(stage).into_iter().next().unwrap();
    // 第一個建立的列之上可能還有沒建立的：從它的位置與高度往回加。
    let index = first.accessible_item_index().unwrap();
    let above: f32 = HEIGHTS_480[..index].iter().sum();
    let offset = above - (first.absolute_position().y - list.absolute_position().y);
    (place(stage), selected(stage), offset.round() as i32)
}

/// 窄版每一列的高度（見 `寬版與窄版的位置`）。
const HEIGHTS_480: [f32; 9] = [113.0, 69.0, 85.0, 85.0, 69.0, 85.0, 85.0, 85.0, 85.0];

fn press_keys(stage: &mut RepoStage, key: Key, times: usize) -> Vec<String> {
    let mut places = Vec::new();
    for _ in 0..times {
        press(&stage.ui, key);
        stage.pump();
        places.push(place(stage));
    }
    places
}

/// C# 版在 480x360（清單只看得到 3 列）的順序：每一列、它的「靜音」、能按的「強制納入」，然後繞回 ✕。
/// 清單只建立看得見的列，所以這裡也確認走得到還沒建立的列。
#[test]
fn 管理頁_tab_經過每一列與它的按鈕() {
    let mut stage = repos(480.0, 360.0);
    assert_eq!(place(&stage), "", "一開始在視窗上");
    let expected = [
        "關閉",
        "搜尋",
        "只看略過",
        "1",
        "1 靜音",
        "2",
        "2 靜音",
        "3",
        "3 靜音",
        "4",
        "4 靜音",
        "4 強制",
        "5",
        "5 靜音",
        "5 強制",
        "6",
        "6 靜音",
        "7",
        "7 靜音",
        "8",
        "8 靜音",
        "8 強制",
        "9",
        "9 靜音",
        "關閉",
    ];
    assert_eq!(press_keys(&mut stage, Key::Tab, expected.len()), expected);

    // 反過來走。
    let mut stage = repos(480.0, 360.0);
    press_keys(&mut stage, Key::Tab, 13);
    assert_eq!(place(&stage), "5");
    let mut back = Vec::new();
    for _ in 0..10 {
        press_with(&stage.ui, &[Key::Shift], Key::Backtab);
        stage.pump();
        back.push(place(&stage));
    }
    assert_eq!(back, ["4 強制", "4 靜音", "4", "3 靜音", "3", "2 靜音", "2", "1 靜音", "1", "只看略過"]);

    // 方向鍵移到第 3 列時，它的下緣剛好對齊看得見的範圍，第 4 列還沒建立。
    press_keys(&mut stage, Key::Tab, 1);
    assert_eq!(press_keys(&mut stage, Key::DownArrow, 2), ["2", "3"]);
    assert_eq!(rows(&stage).len(), 3);
    assert_eq!(press_keys(&mut stage, Key::Tab, 2), ["3 靜音", "4"]);
}

/// 很多 repo、各種高度的視窗：不管看得見的範圍剛好切在哪裡，Tab 都不會漏掉或跳出清單。
#[test]
fn 管理頁_tab_走得完很長的清單() {
    let many = || {
        let mut snapshot = dialogs::repos();
        let repos = Arc::make_mut(&mut snapshot.repos);
        for copy in 1..4 {
            for index in 0..9 {
                let mut row = repos[index].clone();
                let mut repo = (*row.repo).clone();
                repo.id += 1000 * copy;
                repo.full_name = format!("{}-{copy}", repo.full_name);
                row.repo = Arc::new(repo);
                repos.push(row);
            }
        }
        snapshot
    };
    for height in [360.0, 361.0, 400.0, 447.0, 560.0] {
        let mut stage = RepoStage::new(ZH, || Some(many()), 480.0, height);
        press_keys(&mut stage, Key::Tab, 3);
        let mut seen: Vec<String> = Vec::new();
        for _ in 0..200 {
            let place = press_keys(&mut stage, Key::Tab, 1).remove(0);
            if place == "關閉" {
                break;
            }
            seen.push(place);
        }
        let rows: Vec<&String> = seen.iter().filter(|place| !place.contains(' ')).collect();
        let expected: Vec<String> = (1..=36).map(|row| row.to_string()).collect();
        assert_eq!(rows, expected.iter().collect::<Vec<_>>(), "高 {height}");
        // 每一列都有「靜音」，9 個裡有 3 個能強制納入。
        assert_eq!(seen.len(), 36 + 36 + 12, "高 {height}");

        let mut back = Vec::new();
        for _ in 0..200 {
            press_with(&stage.ui, &[Key::Shift], Key::Backtab);
            stage.pump();
            let place = place(&stage);
            if place == "只看略過" {
                break;
            }
            back.push(place);
        }
        back.reverse();
        assert_eq!(back, seen, "往回走，高 {height}");
    }
}

/// 每一步的焦點、選取與捲動的位置都和 C# 版相同。
#[test]
fn 管理頁_方向鍵_home_end_與翻頁() {
    if fonts_are_missing() {
        return;
    }
    let mut stage = repos(480.0, 360.0);
    press_keys(&mut stage, Key::Tab, 4);
    let steps = [
        (Key::DownArrow, 2, 0),
        (Key::DownArrow, 3, 1),
        (Key::LeftArrow, 3, 1),
        (Key::RightArrow, 3, 1),
        (Key::UpArrow, 2, 1),
        (Key::Space, 2, 1),
        (Key::Return, 2, 1),
        // 先到這一頁最後一個完整的列，再按才翻頁。
        (Key::PageDown, 3, 1),
        (Key::PageDown, 6, 267),
        (Key::PageDown, 9, 495),
        (Key::PageUp, 7, 495),
        (Key::PageUp, 4, 229),
        (Key::End, 9, 495),
        (Key::DownArrow, 9, 495),
        (Key::Home, 1, 0),
        (Key::UpArrow, 1, 0),
    ];
    for (step, (key, row, offset)) in steps.into_iter().enumerate() {
        press(&stage.ui, key);
        stage.pump();
        assert_eq!(state(&stage), (row.to_string(), row, offset), "第 {} 步 {key:?}", step + 1);
    }

    // 焦點在按鈕上時，方向鍵一樣移到別的列；左右鍵不動。
    for (key, expected) in [
        (Key::DownArrow, "5"),
        (Key::UpArrow, "3"),
        (Key::LeftArrow, "4 靜音"),
        (Key::RightArrow, "4 靜音"),
        (Key::Home, "1"),
        (Key::End, "9"),
    ] {
        press(&stage.ui, Key::Home);
        press_keys(&mut stage, Key::Tab, 7);
        assert_eq!(place(&stage), "4 靜音");
        press(&stage.ui, key);
        stage.pump();
        assert_eq!(place(&stage), expected, "{key:?}");
    }
}

#[test]
fn 管理頁_標題列與核取方塊的方向鍵() {
    let mut stage = repos(720.0, 560.0);
    for (from, key, expected) in [
        (3, Key::DownArrow, "1"),
        (3, Key::UpArrow, "關閉"),
        (3, Key::LeftArrow, "搜尋"),
        (3, Key::RightArrow, "關閉"),
        (1, Key::DownArrow, "1"),
        (1, Key::UpArrow, "9"),
        (1, Key::LeftArrow, "只看略過"),
        (1, Key::RightArrow, "搜尋"),
        // 搜尋框自己用方向鍵。
        (2, Key::DownArrow, "搜尋"),
    ] {
        let mut stage = repos(720.0, 560.0);
        press_keys(&mut stage, Key::Tab, from);
        press(&stage.ui, key);
        stage.pump();
        assert_eq!(place(&stage), expected, "{from} {key:?}");
    }
    // 空的清單：沒有地方可以去。
    stage.apply(support::data::empty());
    press_keys(&mut stage, Key::Tab, 3);
    press(&stage.ui, Key::DownArrow);
    assert_eq!(place(&stage), "只看略過");
}

#[test]
fn 管理頁_鍵盤按得到按鈕與核取方塊() {
    let mut stage = repos(720.0, 900.0);
    press_keys(&mut stage, Key::Tab, 3);
    press(&stage.ui, " ");
    stage.pump();
    assert_eq!(find(&stage.ui, "只看略過").accessible_checked(), Some(true));
    assert_eq!(names(&stage)[0], "someone/collab-tool");
    press_keys(&mut stage, Key::Tab, 2);
    press(&stage.ui, Key::Return);
    stage.pump();
    press_keys(&mut stage, Key::Tab, 1);
    let ids: Vec<bool> = stage
        .host
        .posted()
        .iter()
        .map(|command| matches!(command, EngineCommand::SetOverride { value: RepoOverride { muted: true, .. }, .. }))
        .collect();
    assert_eq!(ids, [true]);
    // 靜音之後「強制納入」停用了，Tab 直接到下一列。
    assert_eq!(place(&stage), "2");
}

/// 按下的當下如果把整列捲進來，按鈕會從滑鼠底下跑掉，放開時就不算按到。用鍵盤移過去的才捲整列。
#[test]
fn 管理頁_只露出一部分的按鈕也按得到() {
    let mut stage = repos(720.0, 560.0);
    let list = area(&find(&stage.ui, "repo 清單"));
    let (x, y, _, height) = area(&find(&stage.ui, "取消靜音 octocat/muted-repo"));
    let bottom = list.1 + list.3;
    assert!(y < bottom - 4.0 && y + height > bottom, "露出一部分：{y} {height} {bottom}");
    // 露出來的那一部分的最下面。
    click(&stage.ui, x + 20.0, bottom - 2.0, PointerEventButton::Left);
    stage.pump();
    assert_eq!(stage.host.posted().len(), 1);
    // 鍵盤移過去就整列捲進來。
    press_with(&stage.ui, &[Key::Shift], Key::Backtab);
    press(&stage.ui, Key::Tab);
    settle();
    let (_, y, _, height) = area(&find(&stage.ui, "靜音 octocat/muted-repo"));
    assert!(y + height <= bottom);
}

/// 滑鼠在列的空白處、在按鈕上、在捲軸上都一樣：一格捲的距離照系統的設定。
#[test]
fn 管理頁_滾輪() {
    const LABEL: &str = "靜音 octocat/api-server";
    let stage = repos(720.0, 360.0);
    let (left, top, width, height) = area(&find(&stage.ui, "repo 清單"));
    let before = area(&find(&stage.ui, LABEL));
    let step = headless::wheel_step(height);
    for x in [left + 60.0, before.0 + 10.0, left + width - 5.0] {
        // 半格：移動之後那一列還看得見。
        headless::wheel(&stage.ui, x, before.1 + 5.0, 0.5);
        let moved = before.1 - area(&find(&stage.ui, LABEL)).1;
        assert!((moved - step / 2.0).abs() < 1.0, "{x}：{moved}，一格 {step}");
        headless::wheel(&stage.ui, x, top + 5.0, -100.0);
        assert_eq!(area(&find(&stage.ui, LABEL)).1, before.1);
    }
}

/// 引擎每一步都會發布快照：焦點、選取與捲動的位置跟著那個 repo，不是跟著第幾列。
#[test]
fn 管理頁_快照更新時焦點與選取留在同一個repo() {
    let mut stage = repos(720.0, 560.0);
    press_keys(&mut stage, Key::Tab, 6);
    assert_eq!((place(&stage).as_str(), selected(&stage)), ("2", 2));
    press_keys(&mut stage, Key::Tab, 1);

    let mut snapshot = dialogs::repos();
    let repos = Arc::make_mut(&mut snapshot.repos);
    let mut added = repos[4].clone();
    let mut repo = (*added.repo).clone();
    repo.id = 4_000_000_000_000;
    repo.full_name = "aaa/first".to_owned();
    added.repo = Arc::new(repo);
    repos.insert(0, added);
    stage.apply(snapshot);
    assert_eq!((names(&stage)[0].as_str(), place(&stage).as_str(), selected(&stage)), ("aaa/first", "3 靜音", 3));

    // 有焦點的那一列不見了：快速鍵照樣有用（真的視窗會把焦點還給視窗，見 app_window）。
    let mut snapshot = dialogs::repos();
    Arc::make_mut(&mut snapshot.repos).remove(1);
    stage.apply(snapshot);
    assert_eq!((selected(&stage), rows(&stage).len() > 5), (0, true));
    // 64 位元的 repo id 也送得回去。
    let mut snapshot = dialogs::repos();
    let repos = Arc::make_mut(&mut snapshot.repos);
    let mut repo = (*repos[1].repo).clone();
    repo.id = 4_000_000_000_000;
    repos[1].repo = Arc::new(repo);
    stage.apply(snapshot);
    click_on(&stage.ui, "靜音 octo-org/sample-app");
    stage.pump();
    assert_eq!(stage.host.posted(), [posted(4_000_000_000_000, true, false)]);
}

// ── 對話框的按鈕與按鍵 ───────────────────────────────────────────────────

fn confirm(action: WriteAction) -> DialogStage<ui::ConfirmDialog> {
    dialogs::confirm(ZH, action, &dialogs::target())
}

/// 按一個鍵，回傳到目前為止的答案。
fn answer<C: ComponentHandle + 'static>(stage: &mut DialogStage<C>, key: Key) -> Vec<bool> {
    press(&stage.ui, key);
    stage.pump();
    std::mem::take(&mut stage.answers)
}

#[test]
fn 確認_一開始在不要_enter是不要_esc也是() {
    let mut stage = confirm(WriteAction::Cancel);
    assert_eq!(dead_areas(&stage.ui), [""; 0]);
    let (no, yes) = (stage.ui.get_cancel_label(), stage.ui.get_confirm_label());
    assert_eq!(focused(&stage.ui), no.as_str());
    assert_eq!(answer(&mut stage, Key::Return), [false]);
    assert_eq!(answer(&mut stage, Key::Escape), [false]);
    assert_eq!(answer(&mut stage, Key::Tab), [false; 0]);
    assert_eq!(focused(&stage.ui), yes.as_str());
    assert_eq!(answer(&mut stage, Key::Escape), [false], "焦點在執行按鈕上，Esc 還是「不要」");
    assert_eq!(answer(&mut stage, Key::Return), [true]);
    assert_eq!(answer(&mut stage, Key::Space), [true]);
    press(&stage.ui, Key::Tab);
    assert_eq!(focused(&stage.ui), no.as_str(), "只在兩顆按鈕之間");

    click_on(&stage.ui, &yes);
    click_on(&stage.ui, &no);
    stage.pump();
    assert_eq!(stage.answers, [true, false]);
}

#[test]
fn 確認_左右鍵在兩顆按鈕之間移動_畫得出焦點框() {
    // 重跑的執行按鈕是強調色的：焦點框是另外疊的，只有鍵盤移過去時才畫。
    let stage = confirm(WriteAction::RerunAll);
    let (no, yes) = (stage.ui.get_cancel_label(), stage.ui.get_confirm_label());
    let ring = |stage: &DialogStage<ui::ConfirmDialog>| {
        let (x, y, _, height) = area(&find(&stage.ui, &yes));
        Picture::of(&stage.ui).at((x + 1.0) as u32, (y + height / 2.0) as u32) == [0xF2, 0xF5, 0xF7]
    };
    assert!(!ring(&stage));
    press(&stage.ui, Key::RightArrow);
    assert_eq!(focused(&stage.ui), yes.as_str());
    assert!(ring(&stage));
    for (key, expected) in [(Key::RightArrow, &no), (Key::LeftArrow, &yes), (Key::LeftArrow, &no), (Key::UpArrow, &no)]
    {
        press(&stage.ui, key);
        assert_eq!(focused(&stage.ui), expected.as_str());
    }
}

#[test]
fn 錯誤與授權_enter與esc都關掉() {
    let mut stage = dialogs::error(ZH, || "無法開啟資料夾。".to_owned());
    assert_eq!(dead_areas(&stage.ui), [""; 0]);
    assert_eq!(focused(&stage.ui), "確定");
    assert_eq!(answer(&mut stage, Key::Return), [true]);
    assert_eq!(answer(&mut stage, Key::Escape), [true]);
    assert_eq!(answer(&mut stage, Key::Tab), [false; 0]);
    assert_eq!(focused(&stage.ui), "確定", "只有一顆按鈕");
    click_on(&stage.ui, "確定");
    stage.pump();
    assert_eq!(stage.answers, [true]);
    // 焦點在訊息上也一樣。
    click_on(&stage.ui, "錯誤訊息");
    assert_eq!(focused(&stage.ui), "錯誤訊息");
    stage.answers.clear();
    assert_eq!(answer(&mut stage, Key::Return), [true]);

    let mut stage = dialogs::notices(ZH, 720.0, 560.0);
    assert_eq!(dead_areas(&stage.ui), [""; 0]);
    let close = |stage: &DialogStage<ui::NoticesDialog>| {
        let mut buttons: Vec<_> =
            ElementHandle::find_by_accessible_label(&stage.ui, "關閉").map(|b| center(&b)).collect();
        buttons.sort_by(|a, b| a.1.total_cmp(&b.1));
        buttons.dedup();
        buttons
    };
    let [title_bar, bottom] = close(&stage)[..] else { panic!("✕ 與右下角的按鈕") };
    for (x, y) in [title_bar, bottom] {
        click(&stage.ui, x, y, PointerEventButton::Left);
    }
    stage.pump();
    assert_eq!(std::mem::take(&mut stage.answers), [true, true]);
    assert_eq!(answer(&mut stage, Key::Escape), [true]);
}

/// Slint 會把有筆畫的圖示縮小一成，icons.slint 抵銷掉了：圓的直徑 14，在對話框裡放大到 17.5（C# 版的參考圖）。
#[test]
fn 錯誤圖示和csharp版一樣大() {
    let stage = dialogs::error(ZH, || "訊息".to_owned());
    let picture = Picture::of(&stage.ui);
    let red = |x: &u32| picture.at(*x, 36)[0] > 0x80;
    let columns: Vec<u32> = (20..50).filter(red).collect();
    let (first, last) = (columns[0], columns[columns.len() - 1]);
    assert!((26..=27).contains(&first) && last - first >= 17, "{first}～{last}");
}

// ── 對話框的訊息 ─────────────────────────────────────────────────────────

const LONG: &str = "第一行 first line\n";

fn long_error() -> DialogStage<ui::ErrorDialog> {
    dialogs::error(ZH, || LONG.repeat(60))
}

#[test]
fn 訊息_報讀得到內容_唯讀() {
    let stage = confirm(WriteAction::Cancel);
    let role = |element: &ElementHandle| element.accessible_role();
    let message = ElementHandle::find_by_accessible_label(&stage.ui, &stage.ui.get_message_name())
        .find(|element| role(element) == Some(AccessibleRole::TextInput))
        .expect("訊息是唯讀的輸入框，同 C# 版");
    assert_eq!(message.accessible_read_only(), Some(true));
    assert_eq!(message.accessible_value(), Some(stage.ui.get_message()));
    assert!(message.accessible_value().unwrap().contains("octo-org/sample-app · CI #128"));
}

/// 在訊息上拖曳是選取，不是移動視窗。Ctrl+C：有選取時複製選取的，沒有時複製標題與全文。
#[test]
fn 訊息_拖曳選取並複製() {
    let mut stage = dialogs::error(ZH, || "aaaa bbbb\n第二行".to_owned());
    press_with(&stage.ui, &[Key::Control], 'c');
    stage.pump();
    assert_eq!(std::mem::take(&mut stage.copied), ["IsItGreenYet\r\naaaa bbbb\n第二行"]);

    let (x, y, width, _) = area(&find(&stage.ui, "錯誤訊息"));
    drag(&stage.ui, (x + 1.0, y + 8.0), (x + width - 5.0, y + 8.0));
    assert!(stage.ui.get_message_has_selection() && stage.ui.get_message_focused());
    press_with(&stage.ui, &[Key::Control], 'c');
    stage.pump();
    assert_eq!(stage.copied, [""; 0], "交給訊息自己複製");
    assert_eq!(clipboard(), "aaaa bbbb");

    // 切到別的視窗再回來：選取還在，焦點也還在訊息上。
    for active in [false, true] {
        stage.ui.window().dispatch_event(WindowEvent::WindowActiveChanged(active));
        settle();
    }
    assert!(stage.ui.get_message_has_selection() && stage.ui.get_message_focused());

    // 按 Tab 離開之後畫面上看不到選取，Ctrl+C 又是整段。
    press(&stage.ui, Key::Tab);
    assert_eq!(focused(&stage.ui), "確定");
    assert!(!stage.ui.get_message_has_selection());
    press_with(&stage.ui, &[Key::Control], 'c');
    stage.pump();
    assert_eq!(stage.copied.len(), 1);
}

#[test]
fn 訊息_鍵盤選取_全選不會捲走() {
    let mut stage = long_error();
    let offset = |stage: &DialogStage<ui::ErrorDialog>| stage.ui.get_message_offset();
    let (x, y, ..) = area(&find(&stage.ui, "錯誤訊息"));
    click(&stage.ui, x + 1.0, y + 4.0, PointerEventButton::Left);
    // 按著 Shift 的方向鍵是延伸選取，不是捲動。
    press_with(&stage.ui, &[Key::Shift], Key::DownArrow);
    press_with(&stage.ui, &[Key::Shift], Key::RightArrow);
    press_with(&stage.ui, &[Key::Control], 'c');
    // 貼進單行的輸入框時，換行變成空白。
    assert_eq!((clipboard().as_str(), offset(&stage)), ("第一行 first line 第", 0.0));

    // 選到看不見的地方時跟著捲。
    for _ in 0..25 {
        press_with(&stage.ui, &[Key::Shift], Key::DownArrow);
    }
    assert!(offset(&stage) > 0.0);
    press(&stage.ui, Key::Home);
    stage.pump();
    assert_eq!(offset(&stage), 0.0);
    press_with(&stage.ui, &[Key::Control], 'a');
    assert!(stage.ui.get_message_has_selection());
    assert_eq!(offset(&stage), 0.0, "全選時畫面留在原地");
}

/// 滑鼠停在訊息上時，Tab 也只在按鈕之間移動。
#[test]
fn 訊息_不是tab停駐點() {
    let stage = confirm(WriteAction::Cancel);
    let (no, yes) = (stage.ui.get_cancel_label(), stage.ui.get_confirm_label());
    let message = ElementHandle::find_by_accessible_label(&stage.ui, &stage.ui.get_message_name())
        .find(|element| element.accessible_role() == Some(AccessibleRole::TextInput))
        .unwrap();
    let (x, y) = center(&message);
    hover(&stage.ui, x, y);
    for expected in [&yes, &no, &yes] {
        press(&stage.ui, Key::Tab);
        assert_eq!(focused(&stage.ui), expected.as_str());
    }
    // 用滑鼠點得到；從訊息往前是最後一顆，往後是第一顆。
    for (modifiers, key, expected) in [(&[][..], Key::Tab, &no), (&[Key::Shift][..], Key::Backtab, &yes)] {
        click(&stage.ui, x, y, PointerEventButton::Left);
        assert!(stage.ui.get_message_focused());
        press_with(&stage.ui, modifiers, key);
        assert_eq!(focused(&stage.ui), expected.as_str());
    }
    // 焦點在訊息上時，Enter 沒有作用：執行按鈕不是預設按鈕。
    click(&stage.ui, x, y, PointerEventButton::Left);
    let mut stage = stage;
    assert_eq!(answer(&mut stage, Key::Return), [false; 0]);
    assert_eq!(answer(&mut stage, Key::Escape), [false]);
}

#[test]
fn 訊息_右鍵選單只能複製() {
    let stage = dialogs::error(ZH, || "aaaa bbbb".to_owned());
    let (x, y, ..) = area(&find(&stage.ui, "錯誤訊息"));
    let right_click = || click(&stage.ui, x + 10.0, y + 8.0, PointerEventButton::Right);
    let enabled = |label: &str| find(&stage.ui, label).accessible_enabled().unwrap();
    right_click();
    assert_eq!(["剪下(T)", "複製(C)", "貼上(P)"].map(enabled), [false; 3], "沒有選取");
    press(&stage.ui, Key::Escape);
    assert!(!exists(&stage.ui, "複製(C)"));
    assert!(stage.ui.get_message_focused(), "焦點回到訊息上");

    press_with(&stage.ui, &[Key::Control], 'a');
    right_click();
    assert_eq!(["剪下(T)", "複製(C)", "貼上(P)"].map(enabled), [false, true, false]);
    click_on(&stage.ui, "複製(C)");
    assert!(stage.ui.get_message_has_selection() && stage.ui.get_message_focused());
    assert_eq!(clipboard(), "aaaa bbbb");
    // Shift+F10 也打得開。
    press_with(&stage.ui, &[Key::Shift], Key::F10);
    assert!(exists(&stage.ui, "複製(C)"));
}

/// 焦點在按鈕上也捲得動：只用鍵盤的人才看得到全部。
#[test]
fn 訊息_鍵盤與滾輪捲動() {
    let mut stage = long_error();
    assert!(stage.ui.get_message_scrollable());
    let mut after = |key: Key| {
        press(&stage.ui, key);
        stage.pump();
        stage.ui.get_message_offset()
    };
    // 一行 16、一頁 320（ScrollViewer 的 LineDown、PageDown）。
    assert_eq!([Key::DownArrow, Key::DownArrow, Key::UpArrow].map(&mut after), [16.0, 32.0, 16.0]);
    assert_eq!([Key::PageDown, Key::PageUp].map(&mut after), [336.0, 16.0]);
    let bottom = after(Key::End);
    assert!(bottom > 500.0);
    assert_eq!([Key::DownArrow, Key::Home, Key::UpArrow].map(&mut after), [bottom, 0.0, 0.0]);

    let (x, y, ..) = area(&find(&stage.ui, "錯誤訊息"));
    // 訊息最高 320（Size.Message.MaxHeight）。
    headless::wheel(&stage.ui, x + 20.0, y + 20.0, 1.0);
    assert_eq!(stage.ui.get_message_offset(), headless::wheel_step(320.0));
}

/// 授權全文有 2300 多行：打開、捲到底都要很快，不能卡住畫面。
#[test]
fn 授權_捲得到最後一行() {
    let mut stage = dialogs::notices(ZH, 480.0, 360.0);
    press(&stage.ui, Key::End);
    stage.pump();
    let bottom = stage.ui.get_message_offset();
    assert!(bottom > 10_000.0, "{bottom}");
    press_with(&stage.ui, &[Key::Control], 'c');
    stage.pump();
    let [all] = &stage.copied[..] else { panic!("整份") };
    assert!(all.starts_with("授權與第三方聲明\r\n") && all.contains("MIT License"));
    // 拉大視窗：換行變少，還是貼著最後一行。
    headless::show(&stage.ui, 1000.0, 700.0);
    assert!(stage.ui.get_message_offset() < bottom);
}

// ── 提示 ────────────────────────────────────────────────────────────────

fn toast(name: &str) -> ToastStage {
    ToastStage::new(ZH, || dialogs::toast(name))
}

fn button(stage: &ToastStage, position: (f32, f32), pressed: bool) {
    let (position, button) = (LogicalPosition::new(position.0, position.1), PointerEventButton::Left);
    stage.ui().window().dispatch_event(if pressed {
        WindowEvent::PointerPressed { position, button }
    } else {
        WindowEvent::PointerReleased { position, button }
    });
    settle();
}

fn run_url(index: usize) -> String {
    format!("https://github.com/octo-org/sample-app/actions/runs/{index}")
}

#[test]
fn 提示_點一行開那一筆_開好才關掉() {
    let mut stage = toast("many");
    assert_eq!(dead_areas(stage.ui()), [""; 0]);
    click_on(stage.ui(), "失敗（逾時）：octo-org/sample-app · Nightly #203");
    stage.pump();
    let [ToastEffect::OpenLink(url)] = &stage.effects[..] else { panic!("{:?}", stage.effects) };
    assert_eq!(url.to_string(), run_url(2));
    assert!(stage.logic.is_visible(), "開得起來才關掉");
    let host = &stage.host;
    stage.logic.finish_open_link(host, Ok(()));
    assert!(!stage.logic.is_visible());
    assert_eq!(stage.host.posted(), [EngineCommand::ToastDismissed]);
}

#[test]
fn 提示_點空白處_單筆開那一筆_彙總開主視窗() {
    // 標題上，以及標題與第一行之間。
    let blank = |stage: &ToastStage| {
        let (x, y, _, height) = area(&find(stage.ui(), &stage.logic.view().unwrap().title));
        [(x + 5.0, y + 5.0), (x + 5.0, y + height + 1.0)]
    };
    for index in 0..2 {
        let mut stage = toast("success");
        let (x, y) = blank(&stage)[index];
        click(stage.ui(), x, y, PointerEventButton::Left);
        stage.pump();
        assert!(matches!(&stage.effects[..], [ToastEffect::OpenLink(url)] if url.to_string() == run_url(0)));

        let mut stage = toast("many");
        let (x, y) = blank(&stage)[index];
        // 右鍵不算。
        click(stage.ui(), x, y, PointerEventButton::Right);
        stage.pump();
        assert_eq!(stage.effects, []);
        click(stage.ui(), x, y, PointerEventButton::Left);
        stage.pump();
        assert_eq!(stage.effects, [ToastEffect::OpenMainWindow]);
        assert!(!stage.logic.is_visible());
    }
    // 「還有 N 筆」不是按鈕。
    let mut stage = toast("many");
    click_on(stage.ui(), "還有 2 筆");
    stage.pump();
    assert_eq!(stage.effects, [ToastEffect::OpenMainWindow]);
}

#[test]
fn 提示_關掉() {
    let mut stage = toast("two");
    click_on(stage.ui(), "關閉");
    stage.pump();
    assert_eq!((stage.logic.is_visible(), stage.effects.len()), (false, 0), "不會連帶點到空白處");
    assert_eq!(stage.host.posted(), [EngineCommand::ToastDismissed]);
}

/// 在空白處按下，移到按鈕上或視窗外才放開：不算點了空白處。反過來在按鈕上按下、在空白處放開也不算。
#[test]
fn 提示_按下與放開不在同一個地方時不算() {
    let line = "成功：octo-org/sample-app · CI #202";
    for (from, to) in [("title", line), ("title", "關閉"), ("title", "outside"), (line, "title"), ("關閉", "title")]
    {
        let mut stage = toast("two");
        let position = |stage: &ToastStage, name: &str| match name {
            "title" => center(&find(stage.ui(), &stage.logic.view().unwrap().title)),
            "outside" => (-20.0, 50.0),
            label => center(&find(stage.ui(), label)),
        };
        let (from_at, to_at) = (position(&stage, from), position(&stage, to));
        hover(stage.ui(), from_at.0, from_at.1);
        button(&stage, from_at, true);
        hover(stage.ui(), to_at.0, to_at.1);
        button(&stage, to_at, false);
        stage.pump();
        assert!(stage.effects.is_empty() && stage.logic.is_visible(), "{from} → {to}：{:?}", stage.effects);
    }
}

/// 滑鼠在提示的任何地方都暫停倒數，移開才繼續剩下的時間。
#[test]
fn 提示_滑鼠在上面時暫停倒數() {
    let mut stage = toast("two");
    let left = |stage: &ToastStage| stage.logic.next_tick();
    stage.host.stage.clock.advance(TimeSpan::from_secs(2));
    assert_eq!(left(&stage), Some(TimeSpan::from_secs(3)));
    for label in ["失敗：octo-org/sample-app · CI #201", "關閉", "IsItGreenYet"] {
        hover_on(stage.ui(), label);
        stage.pump();
        assert_eq!(left(&stage), None, "滑鼠在「{label}」上");
        stage.host.stage.clock.advance(TimeSpan::from_secs(60));
    }
    stage.ui().window().dispatch_event(WindowEvent::PointerExited);
    settle();
    stage.pump();
    assert_eq!(left(&stage), Some(TimeSpan::from_secs(3)));
    stage.host.stage.clock.advance(TimeSpan::from_secs(3));
    stage.logic.tick(&stage.host);
    assert!(!stage.logic.is_visible());
}

/// 提示還開著時又有新的：同一個視窗換上新內容，大小跟著變，重新計時。
#[test]
fn 提示_換成新的內容() {
    let mut stage = toast("success");
    let size = |stage: &ToastStage| (stage.ui().get_wanted_width(), stage.ui().get_wanted_height());
    let before = size(&stage);
    stage.host.stage.clock.advance(TimeSpan::from_secs(4));
    stage.present(dialogs::toast("many"));
    assert!(size(&stage).1 > before.1);
    assert_eq!(stage.logic.next_tick(), Some(TimeSpan::from_secs(5)));
    assert!(exists(stage.ui(), "7 筆執行有變化（2 失敗、2 成功、3 其他）") && exists(stage.ui(), "還有 2 筆"));
    assert!(!exists(stage.ui(), "Update dependencies · main · by alice"));
    // 換回短的也會縮小；「還有 N 筆」收掉。
    stage.present(dialogs::toast("success"));
    assert_eq!(size(&stage), before);
    assert_eq!(stage.ui().get_border_color(), slint::Color::from_rgb_u8(0x4F, 0xC3, 0xB6));
}

/// 量換行的標題時用過輸入框，它的插入點會一直計時；量完就不能留著，提示開著時才不會一直喚醒。
#[test]
fn 提示_換行的標題不留下計時器() {
    for name in ["success", "long"] {
        let stage = toast(name);
        assert_eq!(slint::platform::duration_until_next_timer_update(), None, "{name}");
        drop(stage);
    }
}

/// 名稱裡有換行時還是一行：workflow 的名稱是使用者寫在 YAML 裡的。
#[test]
fn 提示_一行裡的換行變成空白() {
    let mut content = dialogs::toast("two");
    content.lines[0].text = "失敗：octo-org/sample-app · Build\n #128".to_owned();
    let stage = ToastStage::new(ZH, || content);
    assert!(exists(stage.ui(), "失敗：octo-org/sample-app · Build  #128"));
}

/// 大小照內容，和 C# 版的參考圖比；寬度最多差 1（WPF 四捨五入，這裡往上取整）。
#[test]
fn 提示_大小照內容_最寬與最窄都有限制() {
    if fonts_are_missing() {
        return;
    }
    for (name, width, height) in [
        ("failure", 419.0, 114.0),
        ("success", 379.0, 90.0),
        ("short", 182.0, 90.0),
        ("long", 421.0, 114.0),
        ("two", 331.0, 108.0),
        ("many", 405.0, 179.0),
        ("many-success", 278.0, 126.0),
        ("update", 182.0, 90.0),
        ("update-and-run", 401.0, 108.0),
    ] {
        let stage = toast(name);
        let (wide, high) = (stage.ui().get_wanted_width(), stage.ui().get_wanted_height());
        assert!(
            (width..=width + 1.0).contains(&wide) && high == height,
            "{name}：{wide}x{high}，參考圖 {width}x{height}"
        );
    }
}

#[test]
fn 提示_報讀與滑鼠停留提示_不能取得焦點() {
    let stage = toast("many");
    let icon = find(stage.ui(), "IsItGreenYet 圖示");
    assert_eq!(icon.accessible_role(), Some(AccessibleRole::Image));
    let line = "取消：octo-org/sample-app · Docs #204";
    assert_eq!(find(stage.ui(), line).accessible_role(), Some(AccessibleRole::Button));
    let tip = |stage: &ToastStage| String::from(ui::Tips::get(stage.ui()).get_text());
    for label in [line, "關閉", "7 筆執行有變化（2 失敗、2 成功、3 其他）"] {
        hover_on(stage.ui(), label);
        assert_eq!(tip(&stage), label);
    }
    for _ in 0..3 {
        press(stage.ui(), Key::Tab);
        assert_eq!(focused(stage.ui()), "");
    }
    click_on(stage.ui(), line);
    assert_eq!(focused(stage.ui()), "");
}

#[test]
fn 提示_標頭有圖示_框線照語氣() {
    const ACCENT: [u8; 3] = [0x4F, 0xC3, 0xB6];
    let border = |name: &str| Picture::of(toast(name).ui()).at(0, 40);
    assert_eq!(border("failure"), [0xFF, 0x7B, 0x79]);
    assert_eq!(border("success"), ACCENT);
    assert_eq!(border("neutral"), [0x94, 0xA2, 0xAC]);
    // 圖示的外框是強調色。
    let stage = toast("neutral");
    let accent = |[r, g, b]: [u8; 3]| r.abs_diff(0x4F) < 20 && g.abs_diff(0xC3) < 20 && b.abs_diff(0xB6) < 20;
    let icon = Picture::of(stage.ui()).area(19, 13, 16, 16).filter(|pixel| accent(*pixel)).count();
    assert!(icon > 20, "{icon}");
}

#[test]
fn 提示_停留一秒顯示全文() {
    let stage = toast("long");
    let title = stage.logic.view().unwrap().title;
    let before = Picture::of(stage.ui());
    hover_on(stage.ui(), &title);
    wait(Duration::from_millis(1100));
    let after = Picture::of(stage.ui());
    // 提示的底色；放不下時翻到游標上面，不會超出提示視窗。
    let tip = after.area(0, 0, after.width, after.height).filter(|pixel| *pixel == [0x22, 0x2D, 0x36]).count();
    assert!(tip > 5000 && before.difference(&after) > 5.0, "{tip}");
}
