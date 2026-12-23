use iigy_core::NEW_LINE;
use iigy_core::embedded_notices;
use iigy_core::localization::write_text::ConfirmText;
use iigy_presenter::dialogs::{
    ConfirmButton, ConfirmDialogView, ConfirmTone, DialogEffect, ErrorDialogView, MessageState, NoticesDialogView,
    ScrollStep,
};
use iigy_presenter::keyboard::{Key, KeyOutcome, Modifiers};

const CONTROL_SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::CONTROL };
const ALT: Modifiers = Modifiers { alt: true, ..Modifiers::NONE };

const ALL_KEYS: [Key; 14] = [
    Key::Up,
    Key::Down,
    Key::PageUp,
    Key::PageDown,
    Key::Home,
    Key::End,
    Key::Enter,
    Key::Escape,
    Key::Menu,
    Key::F5,
    Key::F10,
    Key::C,
    Key::F,
    Key::Other,
];

/// 三個對話框各按一次，回傳的動作；`handled` 一定和有沒有動作一致。
fn press_all(key: Key, modifiers: Modifiers, state: MessageState) -> [Option<DialogEffect>; 3] {
    let confirm = ConfirmText { target: "第一行".to_owned(), body: "第二行".to_owned(), ..confirm_text(false) };
    let outcomes: [KeyOutcome<DialogEffect>; 3] = [
        ErrorDialogView::new("標題", "第一行\n\n第二行").key_down(key, modifiers, state),
        NoticesDialogView {
            title: "標題".to_owned(),
            message: "第一行\n\n第二行".to_owned(),
            ..NoticesDialogView::new()
        }
        .key_down(key, modifiers, state),
        ConfirmDialogView::new(&ConfirmText { title: "標題", ..confirm }).key_down(key, modifiers, None, state),
    ];
    outcomes.map(|outcome| {
        assert_eq!(outcome.handled, outcome.effect.is_some());
        outcome.effect
    })
}

/// 三個對話框都不處理，交給焦點所在的元件。
#[track_caller]
fn assert_ignored(key: Key, modifiers: Modifiers, state: MessageState) {
    assert_eq!(press_all(key, modifiers, state), [None, None, None], "{key:?} {modifiers:?}");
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
            let expected = Some(DialogEffect::Scroll(step));
            assert_eq!(press_all(key, modifiers, state), [expected.clone(), expected.clone(), expected], "{key:?}");
        }
    }
}

#[test]
fn 不是捲動的組合交給焦點所在的元件() {
    let state = MessageState { scrollable: true, focused: true, has_selection: false };
    for key in ALL_KEYS.into_iter().filter(|key| !matches!(key, Key::Enter | Key::Escape)) {
        // Shift 是延伸選取。
        for modifiers in [Modifiers::SHIFT, CONTROL_SHIFT, ALT] {
            assert_ignored(key, modifiers, state);
        }
    }
    for key in [Key::Up, Key::Down, Key::PageUp, Key::PageDown] {
        assert_ignored(key, Modifiers::CONTROL, state);
    }
    for key in [Key::Menu, Key::F5, Key::F10, Key::C, Key::F, Key::Other] {
        assert_ignored(key, Modifiers::NONE, state);
    }
}

#[test]
fn 訊息放得下時捲動的鍵照常交給焦點所在的元件() {
    let state = MessageState { scrollable: false, focused: false, has_selection: false };
    for key in [Key::Up, Key::Down, Key::PageUp, Key::PageDown, Key::Home, Key::End] {
        assert_ignored(key, Modifiers::NONE, state);
    }
}

#[test]
fn 複製標題與整段訊息_只有看得見的選取才交給訊息自己複製() {
    let everything = Some(DialogEffect::Copy(format!("標題{NEW_LINE}第一行\n\n第二行")));
    for scrollable in [true, false] {
        for (focused, has_selection) in [(false, false), (true, false), (false, true)] {
            let state = MessageState { scrollable, focused, has_selection };
            let copied = press_all(Key::C, Modifiers::CONTROL, state);
            assert_eq!(copied, [everything.clone(), everything.clone(), everything.clone()], "{state:?}");
        }
        assert_ignored(Key::C, Modifiers::CONTROL, MessageState { scrollable, focused: true, has_selection: true });
    }
}

/// 只有一顆按鈕：Enter 與 Esc 都關閉，不論焦點在哪裡、訊息能不能捲動。
#[test]
fn 錯誤與授權對話框按enter或esc關閉() {
    for state in [
        MessageState::default(),
        MessageState { scrollable: true, ..MessageState::default() },
        MessageState { scrollable: true, focused: true, has_selection: true },
    ] {
        for key in [Key::Enter, Key::Escape] {
            let [error, notices, _] = press_all(key, Modifiers::NONE, state);
            assert_eq!((error, notices), (Some(DialogEffect::Close(true)), Some(DialogEffect::Close(true))), "{key:?}");
        }
    }
}

#[test]
fn 錯誤對話框的內容() {
    let view = ErrorDialogView::new("IsItGreenYet", "無法啟動。");

    assert_eq!(view.title, "IsItGreenYet");
    assert_eq!(view.message, "無法啟動。");
    assert_eq!(view.message_name, "錯誤訊息");
    assert_eq!(view.ok_label, "確定");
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

/// 開啟時焦點在「不要」：直接按 Enter 不會執行。執行按鈕不是預設按鈕，焦點在訊息上時按 Enter 沒有作用。
#[test]
fn 確認對話框只有焦點在執行按鈕上按enter才執行() {
    let view = ConfirmDialogView::new(&confirm_text(true));
    let press = |key, focused| view.key_down(key, Modifiers::NONE, focused, MessageState::default()).effect;
    let (cancel, confirm) = (Some(ConfirmButton::Cancel), Some(ConfirmButton::Confirm));

    assert_eq!(press(Key::Enter, Some(ConfirmButton::default())), Some(DialogEffect::Close(false)));
    assert_eq!(press(Key::Enter, confirm), Some(DialogEffect::Close(true)));
    assert_eq!(press(Key::Enter, None), None);
    for focused in [cancel, confirm, None] {
        assert_eq!(press(Key::Escape, focused), Some(DialogEffect::Close(false)), "{focused:?}");
        for key in ALL_KEYS.into_iter().filter(|key| !matches!(key, Key::Enter | Key::Escape)) {
            assert_eq!(press(key, focused), None, "{key:?} {focused:?}");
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
}
