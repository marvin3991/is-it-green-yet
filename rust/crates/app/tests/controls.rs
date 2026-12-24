//! 控制項：滑鼠、鍵盤、焦點框、滑鼠停留提示、選單、輸入框，以及報讀得到的名稱與狀態。
//! 所有控制項都在 `support/gallery.slint`。

#[path = "support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use i_slint_backend_testing::AccessibleRole;
use slint::platform::{Key, PointerEventButton};
use slint::private_unstable_api::re_exports::{TextInput, WindowInner};
use slint::{ComponentHandle, Global, ModelRc, VecModel};
use support::gallery::{Gallery, InputMethod, MenuEntry};
use support::headless::{
    self, center, click, click_on, dead_areas, exists, find, hover, hover_on, press, press_with, settle, wait,
};
use support::picture::Picture;

const WIDTH: f32 = 820.0;
const HEIGHT: f32 = 860.0;
const ACCENT: [u8; 3] = [0x4F, 0xC3, 0xB6];

fn gallery() -> Gallery {
    Gallery::shown(WIDTH, HEIGHT)
}

/// 元件的左緣中間，往內 `inset` 個像素的顏色。
fn edge(gallery: &Gallery, label: &str, inset: f32) -> [u8; 3] {
    let element = find(gallery, label);
    let position = element.absolute_position();
    Picture::of(gallery).at((position.x + inset) as u32, center(&element).1 as u32)
}

// ── 按鈕與焦點 ──────────────────────────────────────────────────────────

#[test]
fn 每個滑鼠區域都有大小() {
    let gallery = gallery();
    open_menu(&gallery, false);
    assert_eq!(dead_areas(&gallery), [""; 0]);
}

#[test]
fn 按鈕_滑鼠與鍵盤都按得到_停用時按不到() {
    let gallery = gallery();
    click_on(&gallery, "檢查連線");
    assert_eq!(gallery.take_log(), "secondary;");
    assert!(gallery.get_secondary_focused(), "點了之後焦點在它上面");
    press(&gallery, Key::Return);
    press(&gallery, " ");
    assert_eq!(gallery.take_log(), "secondary;secondary;");
    // 帶著 Ctrl 的是快速鍵，不是按按鈕。
    press_with(&gallery, &[Key::Control], Key::Return);
    assert_eq!(gallery.take_log(), "");

    click_on(&gallery, "停用");
    assert_eq!(gallery.take_log(), "");
    assert!(!gallery.get_disabled_focused());
    // 停用的不停，直接到下一個。
    press(&gallery, Key::Tab);
    assert!(gallery.get_accent_focused());

    let disabled = find(&gallery, "停用");
    assert_eq!(disabled.accessible_role(), Some(AccessibleRole::Button));
    assert_eq!(disabled.accessible_enabled(), Some(false));
    assert_eq!(disabled.accessible_description().as_deref(), Some("停用的原因"));
    find(&gallery, "檢查連線").invoke_accessible_default_action();
    disabled.invoke_accessible_default_action();
    assert_eq!(gallery.take_log(), "secondary;");
}

/// 焦點框是 2 px 的強調色；一般的框線是 1 px。
#[test]
fn 焦點框只在鍵盤移過來時畫() {
    let gallery = gallery();
    let ring = |gallery: &Gallery| edge(gallery, "檢查連線", 1.0) == ACCENT;
    click_on(&gallery, "檢查連線");
    hover(&gallery, 5.0, 800.0);
    assert!(gallery.get_secondary_focused() && !ring(&gallery));

    press(&gallery, Key::Tab);
    press_with(&gallery, &[Key::Shift], Key::Backtab);
    assert!(gallery.get_secondary_focused() && ring(&gallery));

    // 程式設定焦點時：一般的按鈕畫，強調色的不畫（FocusVisualStyle）。
    gallery.invoke_focus_accent();
    settle();
    assert!(gallery.get_accent_focused() && !ring(&gallery));
    assert_eq!(edge(&gallery, "儲存", 1.0), ACCENT, "按鈕自己的底色");
    gallery.invoke_focus_secondary();
    settle();
    assert!(ring(&gallery));
}

#[test]
fn 核取方塊_點文字也算_報讀得到有沒有勾() {
    let gallery = gallery();
    let checked = || find(&gallery, "只看需要注意").accessible_checked();
    assert_eq!(checked(), Some(false));
    click_on(&gallery, "只看需要注意");
    assert_eq!((checked(), gallery.take_log()), (Some(true), "check;".to_owned()));
    assert!(gallery.get_check_focused());
    press(&gallery, " ");
    assert_eq!(checked(), Some(false));
    // Enter 留給對話框的預設按鈕。
    press(&gallery, Key::Return);
    assert_eq!(checked(), Some(false));
    let role = find(&gallery, "gh CLI").accessible_role();
    assert_eq!(role, Some(AccessibleRole::RadioButton));
}

// ── 滑鼠停留提示 ────────────────────────────────────────────────────────

/// 提示的底色比視窗亮；`(x, y)` 是提示裡沒有字的一點。
fn has_tip_at(gallery: &Gallery, x: f32, y: f32) -> bool {
    const SURFACE_HOVER: [u8; 3] = [0x22, 0x2D, 0x36];
    Picture::of(gallery).at(x as u32, y as u32) == SURFACE_HOVER
}

#[test]
fn 停留一秒才出現提示_停用的按鈕也有() {
    let gallery = gallery();
    let (x, y) = center(&find(&gallery, "停用"));
    // 游標下面 20，往內避開框線與字。
    let tip = (x + 4.0, y + 24.0);
    hover(&gallery, x, y);
    wait(Duration::from_millis(900));
    assert!(!has_tip_at(&gallery, tip.0, tip.1));
    wait(Duration::from_millis(200));
    assert!(has_tip_at(&gallery, tip.0, tip.1));
    assert_eq!(gallery.tip(), "停用的原因");

    // 剛收起一個：滑到下一個馬上出現；隔久了要重新等。
    hover_on(&gallery, "feature/login");
    let (x, y) = center(&find(&gallery, "feature/login"));
    wait(Duration::from_millis(30));
    assert!(has_tip_at(&gallery, x + 4.0, y + 24.0));
    hover(&gallery, 5.0, 800.0);
    wait(Duration::from_millis(500));
    assert_eq!(gallery.tip(), "");
    hover_on(&gallery, "feature/login");
    wait(Duration::from_millis(100));
    assert!(!has_tip_at(&gallery, x + 4.0, y + 24.0));
    wait(Duration::from_secs(1));
    assert!(has_tip_at(&gallery, x + 4.0, y + 24.0));

    // 按下去就收起。
    click_on(&gallery, "feature/login");
    assert!(!has_tip_at(&gallery, x + 4.0, y + 24.0));
}

// ── 選單 ────────────────────────────────────────────────────────────────

fn open_menu(gallery: &Gallery, from_keyboard: bool) {
    gallery.set_menu_from_keyboard(from_keyboard);
    gallery.set_menu_open(true);
    settle();
}

#[test]
fn 選單_方向鍵跳過停用的與分隔線_繞一圈() {
    let gallery = gallery();
    open_menu(&gallery, true);
    let chosen = |gallery: &Gallery| {
        press(gallery, Key::Return);
        gallery.take_log()
    };
    assert_eq!(chosen(&gallery), "menu=0;", "用鍵盤打開時停在第一個");
    press(&gallery, Key::DownArrow);
    assert_eq!(chosen(&gallery), "menu=1;");
    press(&gallery, Key::DownArrow);
    assert_eq!(chosen(&gallery), "menu=4;", "跳過分隔線與停用的");
    press(&gallery, Key::DownArrow);
    assert_eq!(chosen(&gallery), "menu=0;");
    press(&gallery, Key::UpArrow);
    assert_eq!(chosen(&gallery), "menu=4;");
    press(&gallery, Key::Home);
    assert_eq!(chosen(&gallery), "menu=0;");
    press(&gallery, Key::End);
    assert_eq!(chosen(&gallery), "menu=4;");
    press(&gallery, Key::Escape);
    assert_eq!(gallery.take_log(), "dismissed;");
    assert!(!exists(&gallery, "選單"));
}

#[test]
fn 選單_滑鼠_點外面只關掉選單() {
    let gallery = gallery();
    open_menu(&gallery, false);
    // 用滑鼠打開時沒有停在任何項目上。
    press(&gallery, Key::Return);
    assert_eq!(gallery.take_log(), "");
    click_on(&gallery, "重跑失敗的 job");
    assert_eq!(gallery.take_log(), "", "停用的按了沒反應，選單還開著");
    click_on(&gallery, "a_branch_with_underscores");
    assert_eq!(gallery.take_log(), "menu=1;");

    // 底下的按鈕不會被按到。
    let (x, y) = center(&find(&gallery, "檢查連線"));
    click(&gallery, x, y, PointerEventButton::Left);
    assert_eq!(gallery.take_log(), "dismissed;");
}

#[test]
fn 選單_報讀得到名稱_勾選與停用的原因() {
    let gallery = gallery();
    open_menu(&gallery, false);
    let checked = find(&gallery, "這筆完成時通知我（已標記）");
    assert_eq!(checked.accessible_checked(), Some(true));
    let disabled = find(&gallery, "重跑失敗的 job");
    assert_eq!(disabled.accessible_enabled(), Some(false));
    assert_eq!(disabled.accessible_description().as_deref(), Some("這筆還沒完成"));
    checked.invoke_accessible_default_action();
    disabled.invoke_accessible_default_action();
    assert_eq!(gallery.take_log(), "menu=4;");
}

fn entries(count: usize) -> ModelRc<MenuEntry> {
    let entry = |index| MenuEntry { text: format!("項目 {index}").into(), enabled: true, ..MenuEntry::default() };
    ModelRc::new(VecModel::from_iter((0..count).map(entry)))
}

#[test]
fn 選單放不下時翻到上面_往內移_太長時捲動() {
    let gallery = gallery();
    let area = |gallery: &Gallery| {
        let surface = find(gallery, "選單");
        let (position, size) = (surface.absolute_position(), surface.size());
        (position.x, position.y, position.x + size.width, position.y + size.height)
    };
    // 右下角：往左移，開在上面。
    gallery.set_entries(entries(5));
    gallery.set_menu_x(WIDTH - 10.0);
    gallery.set_menu_y(HEIGHT - 20.0);
    open_menu(&gallery, false);
    let (_, _, right, bottom) = area(&gallery);
    // 視窗的框線占 1 px。
    assert_eq!((right, bottom), (WIDTH - 1.0, HEIGHT - 20.0));
    press(&gallery, Key::Escape);

    // 上面下面都放不下 40 項：捲動，鍵盤移到最後一項時看得到它。
    gallery.set_entries(entries(40));
    gallery.set_menu_x(10.0);
    gallery.set_menu_y(400.0);
    open_menu(&gallery, true);
    let (_, top, _, bottom) = area(&gallery);
    assert!(top >= 0.0 && bottom <= HEIGHT && bottom - top <= HEIGHT - 400.0, "{top} {bottom}");
    press(&gallery, Key::End);
    let last = center(&find(&gallery, "項目 39")).1;
    assert!(last > top && last < bottom, "{last} 不在 {top}～{bottom}");
    press(&gallery, Key::Home);
    let first = center(&find(&gallery, "項目 0")).1;
    assert!(first > top && first < bottom, "{first} 不在 {top}～{bottom}");
}

// ── 輸入框 ──────────────────────────────────────────────────────────────

fn type_text(gallery: &Gallery, text: &str) {
    for character in text.chars() {
        press(gallery, character);
    }
}

#[test]
fn 輸入框_打字_全選_剪下與貼上() {
    let gallery = gallery();
    click_on(&gallery, "搜尋");
    type_text(&gallery, "ab");
    assert_eq!(gallery.take_log(), "search=a;search=ab;");
    assert_eq!(find(&gallery, "搜尋").accessible_value().as_deref(), Some("ab"));
    press_with(&gallery, &[Key::Control], 'a');
    press_with(&gallery, &[Key::Control], 'x');
    assert_eq!((gallery.get_search().as_str(), gallery.take_log().as_str()), ("", "search=;"));
    press_with(&gallery, &[Key::Control], 'v');
    press_with(&gallery, &[Key::Control], 'v');
    assert_eq!(gallery.get_search(), "abab");
    press_with(&gallery, &[Key::Control], 'z');
    assert_ne!(gallery.get_search(), "abab", "可以復原");
    // 程式清空時不算使用者改的，而且復原不了。
    type_text(&gallery, "c");
    gallery.take_log();
    gallery.set_search("".into());
    settle();
    press_with(&gallery, &[Key::Control], 'z');
    assert_eq!((gallery.get_search().as_str(), gallery.take_log().as_str()), ("", ""));
}

/// 復原之後又打了新的字，就沒有東西可以重做。Slint 會留著舊的紀錄，位置和新的內容對不上，再按一次 Ctrl+Y 就 panic。
#[test]
fn 復原與重做_打了新的字之後不能重做舊的() {
    let gallery = gallery();
    let keys = |keys: &str| {
        for key in keys.chars() {
            press_with(&gallery, &[Key::Control], key);
        }
        String::from(gallery.get_search())
    };
    click_on(&gallery, "搜尋");
    type_text(&gallery, "abcdef");
    press(&gallery, Key::LeftArrow);
    type_text(&gallery, "x");
    assert_eq!(gallery.get_search(), "abcdexf");
    assert_eq!(keys("z"), "abcdef");
    assert_eq!(keys("y"), "abcdexf", "可以重做");
    assert_eq!(keys("zz"), "");
    assert_eq!(keys("yyy"), "abcdexf", "兩次都可以，再多沒有作用");

    assert_eq!(keys("z"), "abcdef");
    press_with(&gallery, &[Key::Control], 'a');
    type_text(&gallery, "漢");
    assert_eq!(keys("yY"), "漢", "新的內容沒有可以重做的");
    // 復原新打的字之後，只能重做它，不會碰到更早的紀錄。
    let undone = keys("Z");
    assert_ne!(undone, "漢");
    keys("yyyyy");
    assert_eq!(gallery.get_search().chars().last(), Some('漢'));
}

/// 還按著 Shift 或 Alt 的不是復原與重做（同 WPF）。Slint 不看 Alt：交給它的話，舊的重做紀錄一樣會 panic。
#[test]
fn 復原與重做_只有ctrl才算() {
    let gallery = gallery();
    click_on(&gallery, "搜尋");
    type_text(&gallery, "abcdef");
    press(&gallery, Key::LeftArrow);
    type_text(&gallery, "x");
    press_with(&gallery, &[Key::Control], 'z');
    press_with(&gallery, &[Key::Control], 'a');
    type_text(&gallery, "漢");
    for other in [Key::Shift, Key::Alt] {
        for key in ['y', 'Y', 'z', 'Z'] {
            press_with(&gallery, &[Key::Control, other], key);
            assert_eq!(gallery.get_search(), "漢", "{key}");
        }
    }
}

/// Alt+Backspace 是另一個復原（WPF 的輸入框兩個都收）；Slint 當成 Backspace，想復原的人反而又少一個字。
#[test]
fn 用alt與backspace復原() {
    let gallery = gallery();
    click_on(&gallery, "搜尋");
    type_text(&gallery, "ab");
    press_with(&gallery, &[Key::Control], 'a');
    press(&gallery, Key::Delete);
    press_with(&gallery, &[Key::Alt], Key::Backspace);
    assert_eq!(gallery.get_search(), "ab");
    press_with(&gallery, &[Key::Control], 'y');
    assert_eq!(gallery.get_search(), "", "一樣可以重做");
}

/// WPF 用 Tab 走進輸入框時不會全選（2026-12-24 在看不到的桌面上按過 C# 版的設定頁），接著打的字插在上次的位置。
#[test]
fn 用tab走進輸入框_不全選_插入點在上次的位置() {
    let gallery = gallery();
    click_on(&gallery, "搜尋");
    type_text(&gallery, "ab");
    press(&gallery, Key::LeftArrow);
    press(&gallery, Key::Tab);
    press_with(&gallery, &[Key::Shift], Key::Tab);
    type_text(&gallery, "x");
    assert_eq!(gallery.get_search(), "axb");
    // 還是單行：Enter 不會換行。
    press(&gallery, Key::Return);
    assert_eq!(gallery.get_search(), "axb");
}

#[test]
fn 輸入框的右鍵選單() {
    let gallery = gallery();
    let (x, y) = center(&find(&gallery, "搜尋"));
    click(&gallery, x, y, PointerEventButton::Right);
    assert_eq!(find(&gallery, "剪下").accessible_enabled(), Some(false), "沒有選取");
    press(&gallery, Key::Escape);
    assert!(!exists(&gallery, "剪下"));

    type_text(&gallery, "abc");
    press_with(&gallery, &[Key::Control], 'a');
    click(&gallery, x, y, PointerEventButton::Right);
    click_on(&gallery, "剪下");
    assert_eq!(gallery.get_search(), "");
    click(&gallery, x, y, PointerEventButton::Right);
    click_on(&gallery, "貼上");
    assert_eq!(gallery.get_search(), "abc");
    // 焦點回到輸入框，可以接著打。
    type_text(&gallery, "d");
    assert_eq!(gallery.get_search(), "abcd");

    // 鍵盤：選單鍵與 Shift+F10，開在插入點附近。
    press(&gallery, Key::Menu);
    assert!(exists(&gallery, "複製"));
    let menu = find(&gallery, "剪下").absolute_position();
    let field = find(&gallery, "搜尋").absolute_position();
    assert!(menu.x > field.x + 20.0 && menu.x < field.x + 80.0, "{menu:?} {field:?}");
    press(&gallery, Key::Escape);
    press_with(&gallery, &[Key::Shift], Key::F10);
    assert!(exists(&gallery, "複製"));
    press(&gallery, Key::Escape);
    type_text(&gallery, "e");
    assert_eq!(gallery.get_search(), "abcde");

    // 括號裡的便捷鍵：剪下(T)、複製(C)、貼上(P)。停用的不動作，選單也不關。
    press(&gallery, Key::Menu);
    press(&gallery, 't');
    assert!(exists(&gallery, "剪下"), "沒有選取");
    press(&gallery, 'p');
    assert!(!exists(&gallery, "剪下"));
    assert_eq!(gallery.get_search(), "abcdeabc");
    press_with(&gallery, &[Key::Control], 'a');
    press(&gallery, Key::Menu);
    press(&gallery, 'T');
    assert_eq!((gallery.get_search().as_str(), exists(&gallery, "剪下")), ("", false));
}

/// PAT：複製不了、報讀不到、右鍵選單的剪下與複製停用，有焦點時通知 Rust 關掉輸入法。
#[test]
fn 密碼框的內容拿不出來() {
    const SECRET: &str = "not-a-real-token";
    let gallery = gallery();
    let focused: Rc<RefCell<Vec<bool>>> = Rc::default();
    let record = focused.clone();
    InputMethod::get(&gallery).on_password_focused(move |on| record.borrow_mut().push(on));

    click_on(&gallery, "PAT");
    // 第一個叫 PAT 的是單選鈕。
    let field = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&gallery, "PAT")
        .find(|element| element.accessible_role() == Some(AccessibleRole::TextInput))
        .unwrap();
    let (x, y) = center(&field);
    click(&gallery, x, y, PointerEventButton::Left);
    assert_eq!(*focused.borrow(), [true]);
    type_text(&gallery, SECRET);
    assert_eq!(gallery.get_secret(), SECRET);
    assert_eq!(field.accessible_value().as_deref(), Some(""));

    press_with(&gallery, &[Key::Control], 'a');
    press_with(&gallery, &[Key::Control], 'c');
    press_with(&gallery, &[Key::Control], 'x');
    assert_eq!(gallery.get_secret(), SECRET, "剪不掉");
    click(&gallery, x, y, PointerEventButton::Right);
    for command in ["剪下", "複製"] {
        assert_eq!(find(&gallery, command).accessible_enabled(), Some(false), "{command}");
    }
    press(&gallery, Key::Escape);

    click_on(&gallery, "搜尋");
    press_with(&gallery, &[Key::Control], 'v');
    assert_eq!(gallery.get_search(), "", "剪貼簿裡沒有密碼");
    assert_eq!(focused.borrow().last(), Some(&false));

    // 程式或使用者清空之後，復原也拿不回來。
    gallery.set_secret("".into());
    click(&gallery, x, y, PointerEventButton::Left);
    press_with(&gallery, &[Key::Control], 'z');
    assert_eq!(gallery.get_secret(), "");
    type_text(&gallery, SECRET);
    press_with(&gallery, &[Key::Control], 'a');
    press(&gallery, Key::Delete);
    assert_eq!(gallery.get_secret(), "");
    for undo in ['z', 'y'] {
        press_with(&gallery, &[Key::Control], undo);
        assert_eq!(gallery.get_secret(), "", "Ctrl+{undo}");
    }
    // 選起來直接打新的，舊的也叫不回來；開著 Caps Lock 時送來的是大寫。
    type_text(&gallery, SECRET);
    press_with(&gallery, &[Key::Control], 'a');
    type_text(&gallery, "x");
    for undo in ['z', 'y', 'Z', 'Y'] {
        press_with(&gallery, &[Key::Control], undo);
        assert_eq!(gallery.get_secret(), "x", "Ctrl+{undo}");
        // Slint 不看 Alt：Ctrl+Alt+Z 也會復原。
        press_with(&gallery, &[Key::Control, Key::Alt], undo);
        assert_eq!(gallery.get_secret(), "x", "Ctrl+Alt+{undo}");
    }
    press_with(&gallery, &[Key::Alt], Key::Backspace);
    assert_eq!(gallery.get_secret(), "x", "Alt+Backspace");
}

/// Ctrl+Insert、Shift+Insert、Shift+Delete：WPF 的輸入框除了 Ctrl+C、V、X 也收這一組（2026-12-24 列出 C# 版的按鍵）。
#[test]
fn 剪貼簿的另一組按鍵() {
    let gallery = gallery();
    click_on(&gallery, "搜尋");
    type_text(&gallery, "abc");
    press_with(&gallery, &[Key::Control], 'a');
    press_with(&gallery, &[Key::Control], Key::Insert);
    assert_eq!(gallery.get_search(), "abc", "複製不會改內容");
    press(&gallery, Key::End);
    press_with(&gallery, &[Key::Shift], Key::Insert);
    assert_eq!(gallery.get_search(), "abcabc");
    press_with(&gallery, &[Key::Control], 'a');
    gallery.take_log();
    press_with(&gallery, &[Key::Shift], Key::Delete);
    assert_eq!((gallery.get_search().as_str(), gallery.take_log().as_str()), ("", "search=;"));
    press_with(&gallery, &[Key::Shift], Key::Insert);
    assert_eq!(gallery.get_search(), "abcabc", "剪下的在剪貼簿裡");

    // PAT 貼得進去，拿不出來。
    let field = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&gallery, "PAT")
        .find(|element| element.accessible_role() == Some(AccessibleRole::TextInput))
        .unwrap();
    let (x, y) = center(&field);
    click(&gallery, x, y, PointerEventButton::Left);
    press_with(&gallery, &[Key::Shift], Key::Insert);
    assert_eq!(gallery.get_secret(), "abcabc");
    type_text(&gallery, "secret");
    press_with(&gallery, &[Key::Control], 'a');
    press_with(&gallery, &[Key::Control], Key::Insert);
    press_with(&gallery, &[Key::Shift], Key::Delete);
    assert_eq!(gallery.get_secret(), "abcabcsecret", "剪不掉");
    click_on(&gallery, "搜尋");
    gallery.set_search("".into());
    press_with(&gallery, &[Key::Shift], Key::Insert);
    assert_eq!(gallery.get_search(), "abcabc", "剪貼簿還是原本的");
}

/// 繞過擋住 Ctrl+Z 的那一層，直接叫 Slint 復原：紀錄裡還有東西的話就會出現在輸入框裡。
fn undo_directly(gallery: &Gallery) {
    let window = WindowInner::from_pub(gallery.window());
    let item = window.focus_item.borrow().upgrade().expect("a focused field");
    item.downcast::<TextInput>().expect("a text field").as_pin_ref().undo(&window.window_adapter(), &item);
    settle();
}

#[test]
fn 自己刪光的密碼_不會留在復原紀錄裡() {
    const SECRET: &str = "not-a-real-token";
    let gallery = gallery();
    // 對照：一般的輸入框叫得回來，表示 undo_directly 真的有作用。
    click_on(&gallery, "搜尋");
    type_text(&gallery, "abc");
    press_with(&gallery, &[Key::Control], 'a');
    press(&gallery, Key::Delete);
    undo_directly(&gallery);
    assert_eq!(gallery.get_search(), "abc");

    let focused: Rc<RefCell<Vec<bool>>> = Rc::default();
    let record = focused.clone();
    InputMethod::get(&gallery).on_password_focused(move |on| record.borrow_mut().push(on));
    let field = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&gallery, "PAT")
        .find(|element| element.accessible_role() == Some(AccessibleRole::TextInput))
        .unwrap();
    let (x, y) = center(&field);
    click(&gallery, x, y, PointerEventButton::Left);
    gallery.take_log();

    // 全選之後刪掉，以及一個字一個字刪。
    type_text(&gallery, SECRET);
    press_with(&gallery, &[Key::Control], 'a');
    press(&gallery, Key::Delete);
    undo_directly(&gallery);
    assert_eq!(gallery.get_secret(), "");
    type_text(&gallery, SECRET);
    for _ in SECRET.chars() {
        press(&gallery, Key::Backspace);
    }
    undo_directly(&gallery);
    assert_eq!(gallery.get_secret(), "");

    // 焦點與輸入法沒有動過，接著打的字從頭開始；使用端只知道使用者改了什麼。
    assert_eq!(*focused.borrow(), [true]);
    type_text(&gallery, "x");
    assert_eq!(gallery.get_secret(), "x");
    assert!(!gallery.take_log().contains(' '));
}

// ── 可以選取的訊息 ──────────────────────────────────────────────────────

#[test]
fn 訊息照原文顯示_可以選取複製() {
    let gallery = gallery();
    let message = find(&gallery, "訊息");
    let (position, size) = (message.absolute_position(), message.size());
    assert!(size.width > 700.0 && size.height >= 4.0 * 17.0, "{size:?}");
    // 從左上角拖到最後。
    let button = PointerEventButton::Left;
    let window = gallery.window();
    use slint::platform::WindowEvent::{PointerMoved, PointerPressed, PointerReleased};
    let start = slint::LogicalPosition::new(position.x + 1.0, position.y + 5.0);
    let end = slint::LogicalPosition::new(position.x + size.width - 2.0, position.y + 55.0);
    window.dispatch_event(PointerMoved { position: start });
    window.dispatch_event(PointerPressed { position: start, button });
    window.dispatch_event(PointerMoved { position: end });
    window.dispatch_event(PointerReleased { position: end, button });
    settle();
    assert!(gallery.get_message_has_selection());
    press_with(&gallery, &[Key::Control], 'c');
    click_on(&gallery, "搜尋");
    assert!(!gallery.get_message_has_selection());
    press_with(&gallery, &[Key::Control], 'v');
    let copied = gallery.get_search();
    assert!(copied.contains("octo-org/sample-app · CI #128"), "{copied}");
    assert!(copied.contains("<b>這不是標記</b> *也不是* `程式`"), "{copied}");
}

// ── 捲軸 ────────────────────────────────────────────────────────────────

#[test]
fn 捲軸_點軌道捲一頁_按住連續捲_拖拇指() {
    let gallery = gallery();
    // 一行 17 px，四行要 68：高度只給 30 就要捲動。
    gallery.set_message_height(30.0);
    settle();
    assert!(gallery.get_message_scrollable());
    let offset = |gallery: &Gallery| gallery.get_message_offset();
    let area = find(&gallery, "訊息");
    // 捲軸在右邊 17 px。
    let x = 13.0 + (WIDTH - 2.0 * 13.0) - 8.0;
    let top = area.absolute_position().y;
    use slint::platform::WindowEvent::{PointerMoved, PointerPressed, PointerReleased};
    let at = |y: f32| slint::LogicalPosition::new(x, top + y);
    let button = PointerEventButton::Left;

    // 按住軌道的最下面：先捲一頁，400 毫秒後開始連續捲，捲到底為止。
    let position = at(28.0);
    gallery.window().dispatch_event(PointerMoved { position });
    gallery.window().dispatch_event(PointerPressed { position, button });
    settle();
    let first = offset(&gallery);
    assert!((25.0..=30.0).contains(&first), "一頁：{first}");
    wait(Duration::from_millis(600));
    let last = offset(&gallery);
    gallery.window().dispatch_event(PointerReleased { position, button });
    assert!(last > first, "{first} → {last}");
    wait(Duration::from_millis(600));
    assert_eq!(offset(&gallery), last, "放開就停");

    // 把拇指往上拖回最上面。
    gallery.window().dispatch_event(PointerMoved { position: at(25.0) });
    gallery.window().dispatch_event(PointerPressed { position: at(25.0), button });
    gallery.window().dispatch_event(PointerMoved { position: at(-60.0) });
    settle();
    gallery.window().dispatch_event(PointerReleased { position: at(-60.0), button });
    assert_eq!(offset(&gallery), 0.0);
    // 滾輪往下捲。
    headless::wheel(&gallery, 100.0, top + 10.0, 0.5);
    assert_eq!(offset(&gallery), 24.0, "Gallery 設成一格 48");
    // 到底為止。
    headless::wheel(&gallery, 100.0, top + 10.0, 100.0);
    assert_eq!(offset(&gallery), last);
}
