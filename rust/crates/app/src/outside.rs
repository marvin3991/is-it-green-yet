//! 有自己訊息迴圈、或可能處理訊息的系統功能：系統匣選單、系統訊息框、開瀏覽器與資料夾。
//!
//! 它們執行的時候，其他訊息照樣進來、佇列照樣有人處理，所以 App 不可以還被借用著：處理事件的途中只登記
//! （[`Outside`]），處理完、放開 App 之後才由 [`crate::runtime`] 執行，結果再以事件送回來。

use iigy_core::error::attempt;
use iigy_core::uri::Uri;
use iigy_presenter::app_startup::APP_TITLE;
use iigy_presenter::tray::{TrayAction, TrayMenuEntry};
use iigy_presenter::unhandled_error_reporter::ErrorBox;
use iigy_win::HiddenWindow;
use iigy_win::display::Point;
use iigy_win::popup_menu::{self, MenuItem};

use crate::events::{Event, Opener};
use crate::setup::Setup;

#[derive(Debug)]
pub enum Outside {
    TrayMenu { entries: Vec<TrayMenuEntry>, anchor: Point },
    SystemMessage(ErrorBox),
    OpenLink(Opener, Uri),
    OpenDataFolder(Opener),
}

impl Outside {
    /// 不管怎麼結束都回傳結果，panic 也是：畫面邏輯在等它，`Runtime` 也要知道這一層的訊息迴圈結束了。
    pub(crate) fn run(self, setup: &Setup, window: &HiddenWindow) -> Event {
        match self {
            Self::TrayMenu { entries, anchor } => match attempt(|| show_menu(window, &entries, anchor)) {
                Ok(action) => Event::TrayMenuClosed(action),
                Err(error) => Event::Failed(error),
            },
            Self::SystemMessage(error_box) => {
                // 這已經是最後的退路，顯示不出來也沒有別的辦法。
                let _ = attempt(|| {
                    (setup.outside.show_message)(APP_TITLE, &error_box.message);
                    Ok(())
                });
                Event::SystemMessageClosed(error_box)
            }
            Self::OpenLink(opener, uri) => Event::LinkOpened(opener, attempt(|| (setup.outside.open_url)(&uri))),
            Self::OpenDataFolder(opener) => {
                Event::FolderOpened(opener, attempt(|| (setup.outside.open_folder)(setup.paths.root_directory())))
            }
        }
    }
}

fn show_menu(window: &HiddenWindow, entries: &[TrayMenuEntry], anchor: Point) -> iigy_core::Result<Option<TrayAction>> {
    // 編號是第幾項加一：0 是「沒有選」。
    let items: Vec<MenuItem> = (1..)
        .zip(entries)
        .map(|(id, entry)| match entry {
            TrayMenuEntry::Item { text, .. } => {
                MenuItem::Command { id, text: (*text).to_owned(), enabled: true, checked: false }
            }
            TrayMenuEntry::Separator => MenuItem::Separator,
        })
        .collect();
    let chosen = popup_menu::show(window, &items, anchor)?;
    Ok(chosen.and_then(|id| match entries.get(usize::from(id) - 1) {
        Some(TrayMenuEntry::Item { action, .. }) => Some(*action),
        _ => None,
    }))
}
