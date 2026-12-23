use iigy_core::engine::EngineCommand;
use iigy_presenter::keyboard::{Key, Modifiers};
use iigy_presenter::main_window::MainEffect;
use iigy_presenter::main_window::keyboard::{FocusTarget, KeyIntent, key_intent};
use iigy_presenter::main_window::view::Dropdown;

use super::support::{World, snapshot, succeeded};

const ALT: Modifiers = Modifiers { alt: true, ..Modifiers::NONE };
const CONTROL_SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::CONTROL };

/// spec §10.12。
#[test]
fn 按鍵加修飾鍵加焦點決定意思() {
    use FocusTarget as F;
    use KeyIntent as I;
    for (key, modifiers, focus, expected) in [
        (Key::F5, Modifiers::NONE, F::Other, Some(I::RefreshNow)),
        (Key::F5, Modifiers::NONE, F::SearchBox, Some(I::RefreshNow)),
        (Key::F5, Modifiers::CONTROL, F::Other, None),
        (Key::F, Modifiers::CONTROL, F::Other, Some(I::FocusSearch)),
        (Key::F, Modifiers::CONTROL, F::SearchBox, Some(I::FocusSearch)),
        (Key::F, Modifiers::NONE, F::SearchBox, None),
        (Key::F, CONTROL_SHIFT, F::Other, None),
        (Key::Escape, Modifiers::NONE, F::SearchBox, Some(I::ClearSearch)),
        (Key::Escape, Modifiers::SHIFT, F::SearchBox, Some(I::ClearSearch)),
        (Key::Escape, Modifiers::NONE, F::Other, None),
        (Key::Escape, Modifiers::NONE, F::RunRow(1), None),
        (Key::Enter, Modifiers::NONE, F::RunRow(1), Some(I::OpenRun(1))),
        (Key::Enter, Modifiers::NONE, F::RowButton(1), None),
        (Key::Enter, ALT, F::RunRow(1), None),
        (Key::Enter, Modifiers::NONE, F::SearchBox, None),
        (Key::F10, Modifiers::SHIFT, F::RunRow(1), Some(I::OpenRunMenu(1))),
        (Key::F10, Modifiers::SHIFT, F::RowButton(1), Some(I::OpenRunMenu(1))),
        (Key::F10, Modifiers::NONE, F::RunRow(1), None),
        (Key::F10, Modifiers::SHIFT, F::SearchBox, None),
        (Key::Menu, Modifiers::NONE, F::RunRow(1), Some(I::OpenRunMenu(1))),
        (Key::Menu, Modifiers::NONE, F::Other, None),
        (Key::Other, Modifiers::NONE, F::RunRow(1), None),
    ] {
        assert_eq!(key_intent(key, modifiers, focus), expected, "{key:?} {modifiers:?} {focus:?}");
    }
}

#[test]
fn F5全量刷新() {
    let mut world = World::new();
    let outcome = world.main.key_down(&mut world.host, Key::F5, Modifiers::NONE, FocusTarget::Other);
    assert!(outcome.handled && outcome.effect.is_none());
    assert_eq!(world.host.take_posted(), [EngineCommand::RefreshAll]);
}

#[test]
fn 搜尋框有焦點時Esc清空搜尋而且不存檔() {
    let mut world = World::showing(snapshot(vec![succeeded(1), succeeded(2)]));
    world.main.set_search_text(&mut world.host, "run 1");
    let outcome = world.main.key_down(&mut world.host, Key::Escape, Modifiers::NONE, FocusTarget::SearchBox);
    assert!(outcome.handled);
    assert_eq!(world.view().filter_bar.search_text, "");
    assert_eq!(world.row_ids(), [1, 2]);
    assert!(world.host.saved.borrow().is_empty());
}

/// 不收起視窗，避免誤觸。
#[test]
fn 其他地方按Esc不做事() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    world.main.set_search_text(&mut world.host, "run 1");
    let outcome = world.main.key_down(&mut world.host, Key::Escape, Modifiers::NONE, FocusTarget::RunRow(1));
    assert!(!outcome.handled);
    assert_eq!(world.view().filter_bar.search_text, "run 1");
}

#[test]
fn 在一列上按Enter開啟那一筆run() {
    let mut world = World::showing(snapshot(vec![succeeded(1), succeeded(2)]));
    let outcome = world.main.key_down(&mut world.host, Key::Enter, Modifiers::NONE, FocusTarget::RunRow(2));
    let Some(MainEffect::OpenLink(uri)) = outcome.effect else { panic!("{outcome:?}") };
    assert_eq!(uri.to_string(), "https://github.com/octo-org/sample-app/actions/runs/2");
}

#[test]
fn 選單鍵開啟那一列的選單() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    assert!(world.main.key_down(&mut world.host, Key::Menu, Modifiers::NONE, FocusTarget::RunRow(1)).handled);
    assert!(world.view().run_menu.is_some());
    // 那一列已經不在畫面上：按鍵照常交給別人。
    assert!(!world.main.key_down(&mut world.host, Key::Menu, Modifiers::NONE, FocusTarget::RunRow(9)).handled);
}

#[test]
fn CtrlF把焦點移到搜尋框() {
    let mut world = World::new();
    let outcome = world.main.key_down(&mut world.host, Key::F, Modifiers::CONTROL, FocusTarget::Other);
    assert!(matches!(outcome.effect, Some(MainEffect::FocusSearch)));
}

/// 選單與下拉開著時按鍵屬於它們：只有 Esc 關掉，其他的主視窗不處理（C# 版的選單是另一個視窗，按鍵到不了主視窗）。
#[test]
fn 選單或下拉開著時只處理Esc() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    world.main.set_search_text(&mut world.host, "run");
    let focus = FocusTarget::SearchBox;
    for open_popup in [(|world: &mut World| assert!(world.main.open_run_menu(1))) as fn(&mut World), |world| {
        world.main.toggle_dropdown(Dropdown::RefreshMode)
    }] {
        open_popup(&mut world);
        for (key, modifiers) in
            [(Key::F5, Modifiers::NONE), (Key::F, Modifiers::CONTROL), (Key::Enter, Modifiers::NONE)]
        {
            let outcome = world.main.key_down(&mut world.host, key, modifiers, focus);
            assert!(!outcome.handled && outcome.effect.is_none(), "{key:?}");
        }
        assert!(world.host.take_posted().is_empty());
        assert!(world.view().run_menu.is_some() || world.view().dropdown.is_some());

        assert!(world.main.key_down(&mut world.host, Key::Escape, Modifiers::NONE, focus).handled);
        assert!(world.view().run_menu.is_none() && world.view().dropdown.is_none());
        // 這一次 Esc 是關選單，不是清空搜尋。
        assert_eq!(world.view().filter_bar.search_text, "run");
    }
}
