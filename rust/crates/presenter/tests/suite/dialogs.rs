use iigy_core::NEW_LINE;
use iigy_core::embedded_notices;
use iigy_core::localization::write_text::ConfirmText;
use iigy_presenter::dialogs::{
    ConfirmDialogView, ConfirmFocus, ConfirmTone, DialogKeyAction, ErrorDialogView, Key, MessageState, Modifiers,
    NoticesDialogView, ScrollStep, message_key,
};

const SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::NONE };
const CONTROL_SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::CONTROL };
const ALT: Modifiers = Modifiers { alt: true, ..Modifiers::NONE };

const ALL_KEYS: [Key; 11] = [
    Key::Up,
    Key::Down,
    Key::PageUp,
    Key::PageDown,
    Key::Home,
    Key::End,
    Key::Enter,
    Key::Escape,
    Key::C,
    Key::F,
    Key::Other,
];

fn press(key: Key, modifiers: Modifiers, state: MessageState) -> Option<DialogKeyAction> {
    message_key(key, modifiers, "標題", "第一行\n第二行", state)
}

#[test]
fn 訊息太長時不論焦點在哪裡都能用鍵盤捲動() {
    let steps = [
        (Key::Up, Modifiers::NONE, ScrollStep::LineUp),
        (Key::Down, Modifiers::NONE, ScrollStep::LineDown),
        (Key::PageUp, Modifiers::NONE, ScrollStep::PageUp),
        (Key::PageDown, Modifiers::NONE, ScrollStep::PageDown),
        (Key::Home, Modifiers::NONE, ScrollStep::ToTop),
        (Key::Home, Modifiers::CONTROL, ScrollStep::ToTop),
        (Key::End, Modifiers::NONE, ScrollStep::ToBottom),
        (Key::End, Modifiers::CONTROL, ScrollStep::ToBottom),
    ];
    for focused in [true, false] {
        let state = MessageState { scrollable: true, focused, has_selection: focused };
        for (key, modifiers, step) in steps {
            assert_eq!(press(key, modifiers, state), Some(DialogKeyAction::Scroll(step)), "{key:?}");
        }
    }
}

#[test]
fn 不是捲動的組合交給焦點所在的元件() {
    let state = MessageState { scrollable: true, focused: true, has_selection: false };
    for key in ALL_KEYS {
        // Shift 是延伸選取。
        for modifiers in [SHIFT, CONTROL_SHIFT, ALT] {
            assert_eq!(press(key, modifiers, state), None, "{key:?} {modifiers:?}");
        }
    }
    for key in [Key::Up, Key::Down, Key::PageUp, Key::PageDown] {
        assert_eq!(press(key, Modifiers::CONTROL, state), None, "{key:?}");
    }
    for key in [Key::Enter, Key::Escape, Key::C, Key::F, Key::Other] {
        assert_eq!(press(key, Modifiers::NONE, state), None, "{key:?}");
    }
}

#[test]
fn 訊息放得下時捲動的鍵照常交給焦點所在的元件() {
    let state = MessageState { scrollable: false, focused: false, has_selection: false };
    for key in [Key::Up, Key::Down, Key::PageUp, Key::PageDown, Key::Home, Key::End] {
        assert_eq!(press(key, Modifiers::NONE, state), None, "{key:?}");
    }
}

#[test]
fn 複製標題與整段訊息_只有看得見的選取才交給訊息自己複製() {
    let everything = Some(DialogKeyAction::Copy(format!("標題{NEW_LINE}第一行\n第二行")));
    for scrollable in [true, false] {
        for (focused, has_selection) in [(false, false), (true, false), (false, true)] {
            let state = MessageState { scrollable, focused, has_selection };
            assert_eq!(press(Key::C, Modifiers::CONTROL, state), everything, "{state:?}");
        }
        let state = MessageState { scrollable, focused: true, has_selection: true };
        assert_eq!(press(Key::C, Modifiers::CONTROL, state), None);
    }
}

#[test]
fn 錯誤對話框的內容與關閉的鍵() {
    let view = ErrorDialogView::new("IsItGreenYet", "無法啟動。");

    assert_eq!(view.title, "IsItGreenYet");
    assert_eq!(view.message, "無法啟動。");
    assert_eq!(view.message_name, "錯誤訊息");
    assert_eq!(view.ok_label, "確定");
    for key in ALL_KEYS {
        assert_eq!(ErrorDialogView::closes_on(key), matches!(key, Key::Enter | Key::Escape), "{key:?}");
    }
}

fn confirm_text(danger: bool) -> ConfirmText {
    ConfirmText {
        title: "取消這筆 run？",
        target: "octo-org/sample-app · CI #42\n第 2 次嘗試 · main".to_owned(),
        body: "進行中的 job 會停止。".to_owned(),
        confirm_label: "取消 run",
        cancel_label: "不要",
        danger,
    }
}

#[test]
fn 確認對話框的訊息是哪一筆與說明_中間空一行() {
    let view = ConfirmDialogView::new(&confirm_text(true));

    assert_eq!(view.title, "取消這筆 run？");
    assert_eq!(view.message, "octo-org/sample-app · CI #42\n第 2 次嘗試 · main\n\n進行中的 job 會停止。");
    // 報讀名稱用問題本身。
    assert_eq!(view.message_name, view.title);
    assert_eq!((view.cancel_label.as_str(), view.confirm_label.as_str()), ("不要", "取消 run"));
}

#[test]
fn 確認對話框的執行按鈕依類別用不同樣式() {
    assert_eq!(ConfirmDialogView::new(&confirm_text(true)).confirm_tone, ConfirmTone::Danger);
    assert_eq!(ConfirmDialogView::new(&confirm_text(false)).confirm_tone, ConfirmTone::Accent);
}

/// 開啟時焦點在「不要」：直接按 Enter 不會執行。
#[test]
fn 確認對話框只有焦點在執行按鈕上按enter才執行() {
    assert_eq!(ConfirmDialogView::answer(Key::Enter, ConfirmFocus::default()), Some(false));
    assert_eq!(ConfirmDialogView::answer(Key::Enter, ConfirmFocus::Confirm), Some(true));
    assert_eq!(ConfirmDialogView::answer(Key::Enter, ConfirmFocus::Message), None);
    for focus in [ConfirmFocus::Cancel, ConfirmFocus::Confirm, ConfirmFocus::Message] {
        assert_eq!(ConfirmDialogView::answer(Key::Escape, focus), Some(false), "{focus:?}");
        for key in ALL_KEYS.into_iter().filter(|key| !matches!(key, Key::Enter | Key::Escape)) {
            assert_eq!(ConfirmDialogView::answer(key, focus), None, "{key:?} {focus:?}");
        }
    }
}

#[test]
fn 授權對話框是內嵌的全文() {
    let view = NoticesDialogView::new();

    assert_eq!(view.title, "授權與第三方聲明");
    assert_eq!(view.message_name, "授權與第三方聲明全文");
    assert_eq!(view.close_label, "關閉");
    assert_eq!(view.message, embedded_notices::read_all());
    assert!(view.message.contains(embedded_notices::DIVIDER));
    for key in ALL_KEYS {
        assert_eq!(NoticesDialogView::closes_on(key), matches!(key, Key::Enter | Key::Escape), "{key:?}");
    }
}
