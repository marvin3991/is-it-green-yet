//! 系統匣圖示（TrayIconController.cs 裡和 Windows 有關的部分）。右鍵選單由呼叫端開，這裡只告訴它位置。
//!
//! 和 C# 版（WinForms 的 `NotifyIcon`）不同的地方：
//! - 用第 4 版的通知（`NOTIFYICON_VERSION_4`）：帶座標，也收得到鍵盤操作（Win+B 之後按 Enter 或選單鍵）。
//! - WinForms 不檢查加入有沒有成功，「沒丟例外但沒出現」偵測不到（spec §12）。這裡會重試，一直不行才回報，
//!   App 才能改成一般視窗。
//!
//! 圖示用視窗加編號識別，不用 GUID：GUID 會綁住 exe 的路徑，換位置就加不進去，也會和正在跑的另一份互相取代。

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use iigy_core::{CoreError, Result};
use windows_sys::Win32::Foundation::SetLastError;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT, NINF_KEY,
    NOTIFY_ICON_DATA_FLAGS, NOTIFY_ICON_MESSAGE, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONDATAW_0,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, MSGFLT_ALLOW, RegisterWindowMessageW, WM_CONTEXTMENU, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_TIMER,
};

use crate::display::Point;
use crate::hidden_window::{HiddenWindow, Message, Subscription, TRAY_MESSAGE, TRAY_TIMER};
use crate::os_error;
use crate::tray_image::OwnedIcon;
use crate::wide::wide;

/// tooltip 的長度上限（UTF-16 字元數）：`NOTIFYICONDATAW.szTip` 是 128 個字元，含結尾的 0。
pub const MAX_TOOLTIP_LENGTH: usize = 127;

/// 設計選擇：加入失敗時每隔這麼久再試一次。登入時自動啟動，工作列可能還沒準備好。
const RETRY_INTERVAL_MS: u32 = 3000;

/// 設計選擇：最多再試這麼多次（合計約 30 秒），之後回報失敗。工作列後來才出現時仍會收到 `TaskbarCreated`，再從頭來過。
const RETRIES: u32 = 10;

/// 設計選擇：曾經加進去過的，是 Explorer 當掉或正在重新啟動，等久一點（約 3 分鐘）：回報之後 App 會跳出主視窗，
/// 而工作列其實就快回來了。2026-12-24 實際遇到的一次，從當掉到工作列回來是 61 秒。
const RETRIES_AFTER_LOSS: u32 = 60;

/// 這個視窗只有一個圖示。固定不變：Windows 用 exe 路徑和這個編號記住使用者要不要顯示它。
const ICON_ID: u32 = 1;

/// Explorer 重新啟動（或主螢幕的縮放比例改變）時廣播的訊息名稱。
const TASKBAR_CREATED: &str = "TaskbarCreated";

/// 鍵盤選取圖示（Enter 或空白鍵）；windows-sys 沒有這個常數，定義同 shellapi.h。
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

/// 座標的低 16 位元是 x、高 16 位元是 y，都有正負（主螢幕左邊或上面的螢幕是負的）。
const COORDINATE_BITS: u32 = 16;

/// 通知的種類放在 `lParam` 的低 16 位元，高 16 位元是圖示編號。
const NOTIFICATION_MASK: u32 = 0xFFFF;

/// 圖示目前在不在系統匣裡。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayState {
    Added,
    /// 加入失敗，正在重試。
    Retrying,
    /// 重試的次數用完了；工作列重新建立時才會再試。
    Failed,
}

/// 都在 UI 執行緒上觸發。座標是螢幕的實際像素。
#[derive(Debug)]
pub enum TrayEvent {
    /// 按一下左鍵，或用鍵盤選取（Enter、空白鍵）。按一次鍵盤會送幾次沒有實測，動作要經得起重複（例如把視窗叫到前景）。
    /// 按兩下時只有第一下會觸發，同 `NotifyIcon.MouseClick`。
    Activated {
        anchor: Point,
        keyboard: bool,
    },
    DoubleClicked {
        anchor: Point,
    },
    /// 按右鍵或鍵盤的選單鍵：在 `anchor` 開選單。
    MenuRequested {
        anchor: Point,
    },
    /// 先前加入失敗，現在加進去了。
    Added,
    /// 重試的次數用完還是加不進去：系統匣不能用。
    AddFailed(CoreError),
}

/// 丟掉時從系統匣移除。
pub struct TrayIcon {
    inner: Rc<Inner>,
    _subscription: Subscription,
}

struct Inner {
    window: HiddenWindow,
    icon: RefCell<OwnedIcon>,
    initial_tooltip: String,
    tooltip: RefCell<String>,
    state: Cell<TrayState>,
    /// 曾經加進去過：這台電腦有工作列。
    was_ever_added: Cell<bool>,
    retries_left: Cell<u32>,
    /// 按兩下的第二下放開時不算另一次按一下（同 WinForms 的 `_doubleClick`）。
    double_clicked: Cell<bool>,
    on_event: Box<dyn Fn(TrayEvent)>,
}

impl TrayIcon {
    /// 立刻試著加入一次，結果看 [`TrayIcon::state`]；失敗時在背景重試，之後的結果用事件通知。一個視窗只能有一個。
    ///
    /// `initial_tooltip` 只放程式名稱，狀態文字之後再用 [`TrayIcon::set_tooltip`] 換上（spec §12、§7.4 的第一行）：
    /// Windows 11 會把加入當下的 tooltip 存成這個圖示的名稱（HKCU\Control Panel\NotifyIconSettings 的 InitialTooltip，
    /// 「設定 > 個人化 > 工作列 > 其他系統匣圖示」顯示的就是它；2026-10-26 實測），狀態文字不能留在那裡。
    /// 重新加入時也先用它，再換成目前的文字。
    pub fn new(
        window: &HiddenWindow,
        icon: OwnedIcon,
        initial_tooltip: &str,
        on_event: impl Fn(TrayEvent) + 'static,
    ) -> Self {
        let inner = Rc::new(Inner {
            window: window.clone(),
            icon: RefCell::new(icon),
            initial_tooltip: initial_tooltip.to_owned(),
            tooltip: RefCell::new(initial_tooltip.to_owned()),
            state: Cell::new(TrayState::Retrying),
            was_ever_added: Cell::new(false),
            retries_left: Cell::new(0),
            double_clicked: Cell::new(false),
            on_event: Box::new(on_event),
        });
        let taskbar_created = register_taskbar_created(window);
        let weak = Rc::downgrade(&inner);
        let subscription = window.subscribe(move |message| Inner::handle(&weak, taskbar_created, message));
        if inner.add().is_err() {
            inner.retry_later();
        }
        Self { inner, _subscription: subscription }
    }

    pub fn state(&self) -> TrayState {
        self.inner.state.get()
    }

    /// 換圖示。先設好新的才釋放舊的（同 SAM）。還沒加進系統匣時只記著，加入時用。
    pub fn set_icon(&self, icon: OwnedIcon) {
        let previous = self.inner.icon.replace(icon);
        self.inner.modify(NIF_ICON);
        drop(previous);
    }

    /// 換 tooltip；內容沒變就不做事。超過 [`MAX_TOOLTIP_LENGTH`] 的部分會切掉，要怎麼縮短由呼叫端先處理好。
    pub fn set_tooltip(&self, text: &str) {
        if *self.inner.tooltip.borrow() == text {
            return;
        }
        text.clone_into(&mut self.inner.tooltip.borrow_mut());
        self.inner.modify(NIF_TIP | NIF_SHOWTIP);
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.inner.window.kill_timer(TRAY_TIMER);
        // 沒加進去時只會失敗；重試途中也可能其實已經加進去了，所以一律移除。
        let _ = notify(NIM_DELETE, &self.inner.data(0, ""));
    }
}

impl Inner {
    fn handle(this: &Weak<Self>, taskbar_created: u32, message: &Message) -> Option<isize> {
        let this = this.upgrade()?;
        match message.id {
            TRAY_MESSAGE => this.on_notification(message),
            WM_TIMER if message.wparam == TRAY_TIMER => this.on_retry(),
            // 其他人（例如 UI 套件）也可能要這則廣播，所以不標成已處理。
            id if id == taskbar_created && id != 0 => {
                this.on_taskbar_created();
                return None;
            }
            _ => return None,
        }
        Some(0)
    }

    fn on_notification(&self, message: &Message) {
        let anchor = Point {
            x: i32::from(message.wparam as u16 as i16),
            y: i32::from((message.wparam >> COORDINATE_BITS) as u16 as i16),
        };
        match message.lparam as u32 & NOTIFICATION_MASK {
            WM_LBUTTONDOWN => self.double_clicked.set(false),
            WM_LBUTTONDBLCLK => {
                self.double_clicked.set(true);
                (self.on_event)(TrayEvent::DoubleClicked { anchor });
            }
            NIN_SELECT if !self.double_clicked.replace(false) => {
                (self.on_event)(TrayEvent::Activated { anchor, keyboard: false });
            }
            NIN_KEYSELECT => (self.on_event)(TrayEvent::Activated { anchor, keyboard: true }),
            WM_CONTEXTMENU => (self.on_event)(TrayEvent::MenuRequested { anchor }),
            _ => {}
        }
    }

    fn on_taskbar_created(&self) {
        let was_added = self.state.get() == TrayState::Added;
        match self.add() {
            Ok(()) if was_added => {}
            Ok(()) => self.announce_added(),
            Err(_) => self.retry_later(),
        }
    }

    /// 剛加進去、換上目前的文字時又失敗的話，已經重新開始重試，先不通知。
    fn announce_added(&self) {
        if self.state.get() == TrayState::Added {
            (self.on_event)(TrayEvent::Added);
        }
    }

    fn on_retry(&self) {
        let result = self.add();
        self.retries_left.set(self.retries_left.get().saturating_sub(1));
        match result {
            Ok(()) => self.announce_added(),
            Err(error) if self.retries_left.get() == 0 => {
                self.window.kill_timer(TRAY_TIMER);
                self.state.set(TrayState::Failed);
                (self.on_event)(TrayEvent::AddFailed(error));
            }
            Err(_) => {}
        }
    }

    /// 開始（或從頭）重試。
    fn retry_later(&self) {
        self.state.set(TrayState::Retrying);
        self.retries_left.set(if self.was_ever_added.get() { RETRIES_AFTER_LOSS } else { RETRIES });
        if let Err(error) = self.window.set_timer(TRAY_TIMER, RETRY_INTERVAL_MS) {
            self.state.set(TrayState::Failed);
            (self.on_event)(TrayEvent::AddFailed(error));
        }
    }

    fn add(&self) -> Result<()> {
        let mut data = self.data(NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP, &self.initial_tooltip);
        // 加入失敗也可能是圖示已經在了：Explorer 忙到逾時才回報失敗，或只是縮放比例改變、並沒有重新啟動。改得動就是在。
        if let Err(error) = notify(NIM_ADD, &data)
            && notify(NIM_MODIFY, &data).is_err()
        {
            return Err(error);
        }

        // 沒有切到第 4 版時通知的格式不同，看不懂，所以當成沒加進去。
        data.Anonymous = NOTIFYICONDATAW_0 { uVersion: NOTIFYICON_VERSION_4 };
        if let Err(error) = notify(NIM_SETVERSION, &data) {
            let _ = notify(NIM_DELETE, &data);
            return Err(error);
        }
        self.window.kill_timer(TRAY_TIMER);
        self.state.set(TrayState::Added);
        self.was_ever_added.set(true);
        if *self.tooltip.borrow() != self.initial_tooltip {
            self.modify(NIF_TIP | NIF_SHOWTIP);
        }
        Ok(())
    }

    /// 更新 `flags` 指定的部分。沒加進去時不做事：加入時會用目前的內容。
    fn modify(&self, flags: NOTIFY_ICON_DATA_FLAGS) {
        if self.state.get() != TrayState::Added {
            return;
        }
        let data = self.data(flags, &self.tooltip.borrow());
        if notify(NIM_MODIFY, &data).is_err() {
            // 圖示不見了（Explorer 剛結束，還沒重新啟動），或 Explorer 忙到逾時：當成沒加進去，稍後重來。
            self.retry_later();
        }
    }

    fn data(&self, flags: NOTIFY_ICON_DATA_FLAGS, tooltip: &str) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window.handle().hwnd(),
            uID: ICON_ID,
            uFlags: flags,
            uCallbackMessage: TRAY_MESSAGE,
            hIcon: self.icon.borrow().handle(),
            ..Default::default()
        };
        for (slot, unit) in data.szTip.iter_mut().zip(fit_tooltip(tooltip)) {
            *slot = unit;
        }
        data
    }
}

/// 最多 [`MAX_TOOLTIP_LENGTH`] 個 UTF-16 字元，不把代理字組切成兩半。
fn fit_tooltip(text: &str) -> impl Iterator<Item = u16> {
    let mut length = 0;
    let end = text.char_indices().find_map(|(index, character)| {
        length += character.len_utf16();
        (length > MAX_TOOLTIP_LENGTH).then_some(index)
    });
    text[..end.unwrap_or(text.len())].encode_utf16()
}

fn register_taskbar_created(window: &HiddenWindow) -> u32 {
    let name = wide(TASKBAR_CREATED);
    // SAFETY: 名稱以 0 結尾。失敗時是 0，之後不會符合任何訊息。
    let message = unsafe { RegisterWindowMessageW(name.as_ptr()) };
    // App 以系統管理員身分執行時，預設收不到一般權限的 Explorer 送來的訊息；不是的話沒有影響，所以不看結果。
    // SAFETY: 視窗屬於這個行程；不需要詳細結果，傳 null。
    unsafe { ChangeWindowMessageFilterEx(window.handle().hwnd(), message, MSGFLT_ALLOW, std::ptr::null_mut()) };
    message
}

fn notify(message: NOTIFY_ICON_MESSAGE, data: &NOTIFYICONDATAW) -> Result<()> {
    // 文件沒有保證失敗時會設定錯誤碼，先清成 0 才分得出來。
    // SAFETY: 只改這個執行緒的錯誤碼。
    unsafe { SetLastError(0) };
    // SAFETY: 結構填好了大小，字串以 0 結尾（結構一開始全是 0，最多寫到倒數第二個字元）。
    if unsafe { Shell_NotifyIconW(message, data) } != 0 {
        return Ok(());
    }
    Err(match os_error::last_code() {
        0 => CoreError::InvalidOperation("Shell_NotifyIcon 失敗，沒有錯誤碼。".to_owned()),
        code => os_error::from_code(code),
    })
}

#[cfg(test)]
mod tests;
