//! Slint 的按鍵換成畫面邏輯認得的（`iigy_presenter::keyboard`）。

use iigy_presenter::keyboard::{Key, Modifiers};

/// 按下的鍵與當時按著的修飾鍵。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPress {
    pub key: Key,
    pub modifiers: Modifiers,
}

impl KeyPress {
    /// `text` 是 Slint 的 `KeyEvent.text`：字元，或功能鍵的私用區字元（`slint::platform::Key`）。
    pub fn new(text: &str, modifiers: Modifiers) -> Self {
        Self { key: key_of(text), modifiers }
    }
}

fn key_of(text: &str) -> Key {
    use slint::platform::Key as Named;
    /// 主鍵盤與數字鍵盤的 Enter 是同一個字元。
    const NAMED: [(Named, Key); 11] = [
        (Named::UpArrow, Key::Up),
        (Named::DownArrow, Key::Down),
        (Named::PageUp, Key::PageUp),
        (Named::PageDown, Key::PageDown),
        (Named::Home, Key::Home),
        (Named::End, Key::End),
        (Named::Return, Key::Enter),
        (Named::Escape, Key::Escape),
        (Named::Menu, Key::Menu),
        (Named::F5, Key::F5),
        (Named::F10, Key::F10),
    ];
    let mut characters = text.chars();
    let (Some(character), None) = (characters.next(), characters.next()) else {
        return Key::Other;
    };
    match character {
        // 按著 Shift 或 Caps Lock 時是大寫。
        'c' | 'C' => Key::C,
        'f' | 'F' => Key::F,
        _ => NAMED.into_iter().find(|(named, _)| char::from(*named) == character).map_or(Key::Other, |(_, key)| key),
    }
}

#[cfg(test)]
mod tests {
    use slint::SharedString;
    use slint::platform::Key as Named;

    use super::*;

    #[test]
    fn 功能鍵與字母() {
        let cases = [
            (SharedString::from(Named::Escape), Key::Escape),
            (Named::Return.into(), Key::Enter),
            (Named::F5.into(), Key::F5),
            (Named::Menu.into(), Key::Menu),
            (Named::PageDown.into(), Key::PageDown),
            ("f".into(), Key::F),
            ("C".into(), Key::C),
            ("cc".into(), Key::Other),
            ("".into(), Key::Other),
            ("字".into(), Key::Other),
            (Named::Tab.into(), Key::Other),
        ];
        for (text, key) in cases {
            assert_eq!(KeyPress::new(&text, Modifiers::NONE), KeyPress { key, modifiers: Modifiers::NONE }, "{text:?}");
        }
    }
}
