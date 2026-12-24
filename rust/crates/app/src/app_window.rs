//! 一個視窗：Slint 的元件，加上 Slint 沒有的部分（外框、擁有者、模態、位置、不搶焦點）。
//!
//! # 建立的順序
//!
//! Slint 要回到訊息迴圈才真的建立 Windows 的視窗，所以分兩段：
//!
//! 1. [`AppWindow::new`] 建立元件。這時還沒有視窗，畫面的內容可以先設好。
//! 2. 視窗建好時送出 [`WindowNotice::Ready`]，App 呼叫 [`AppWindow::present`]：在看不見的時候裝好外框、
//!    移到定位、最大化，然後顯示。第一次畫好（[`WindowNotice::Painted`]）才露出來，不會閃一下。
//!
//! 丟掉 `AppWindow` 就是關掉視窗。沒有 Windows 視窗時（測試與出圖用的平台）只有第 1 步，其他都不做事。

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use iigy_core::error::attempt;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::{CoreError, Result};
use iigy_presenter::keyboard::Modifiers;
use iigy_presenter::toast::toast_position;
use iigy_presenter::window_placement::{PixelRect, WindowState};
use iigy_win::custom_frame::FrameSpec;
use iigy_win::display::{self, Rect};
use iigy_win::tray_image::Color;
use iigy_win::window_control::{self, ShowState};
use iigy_win::window_frame::{self, Corner, ModalScope};
use iigy_win::{CustomFrame, WindowHandle, clipboard, input_method, memory_guard};
use slint::winit_030::winit::event::{ElementState, WindowEvent};
use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::winit::window::{Theme, WindowAttributes};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, PlatformError};

use crate::events::{Event, Events};
use crate::keys::KeyPress;
use crate::platform;
use crate::ui;

/// exe 裡圖示的編號（build.rs 寫進去的）。
const ICON_RESOURCE: u16 = 1;

/// 視窗類別的名稱；測量工具與測試用它認出這個程式的視窗。
const CLASS_NAME: &str = "IsItGreenYet.Window";

/// 設計選擇：記憶體不夠畫這一格時，隔這麼久再試。
const REPAINT_RETRY: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WindowId {
    Main,
    Settings,
    RepoManager,
    Confirm,
    Error,
    Notices,
    Toast,
}

/// 視窗本身發生的事。
#[derive(Debug)]
pub enum WindowNotice {
    /// Windows 的視窗建好了，還沒顯示。
    Ready,
    /// 顯示之後第一次畫好。
    Painted,
    /// ✕ 以外的關閉：Alt+F4、系統選單、別的程式。
    CloseRequested,
    /// 變成（或不再是）用中的視窗。
    ActiveChanged(bool),
    /// 大小或狀態（最大化、縮到最小）變了。
    Resized,
    /// 焦點進了密碼輸入框。
    PasswordFocused,
    /// 輸入框的右鍵選單打開（或關掉）了。
    EditMenuOpen(bool),
}

/// 視窗要擺在哪裡。
#[derive(Clone, Debug, PartialEq)]
pub enum Placement {
    /// 指定的位置（實際像素）；`maximized` 時在那個位置所在的螢幕最大化。
    At { bounds: PixelRect, maximized: bool },
    /// 在這個視窗上面置中，不超出那個螢幕的工作區；它縮到最小時同 [`Self::CenterOfScreen`]（WPF 的 `CenterOwner`）。
    CenterOver(WindowHandle),
    /// 在滑鼠所在的螢幕置中（WPF 的 `CenterScreen`）。
    CenterOfScreen,
    /// 主螢幕工作區右下角（提示）。
    BottomRight,
}

/// 建立一個視窗要的東西。
pub struct WindowSpec {
    pub id: WindowId,
    pub frame: FrameSpec,
    /// 框線的顏色交給 Windows 沿著圓角畫；和 `WindowFrame` 自己畫的要相同。
    pub border: Option<Color>,
    /// 永遠在這個視窗上面、跟著它縮小；沒有的話出現在工作列。
    pub owner: Option<WindowHandle>,
    pub placement: Placement,
    /// 開著的期間停用其他視窗。
    pub modal: bool,
}

impl WindowSpec {
    /// 提示以外的視窗顯示時都變成用中的視窗。
    fn activates(&self) -> bool {
        !self.frame.no_activate_tool_window
    }
}

/// 每個 `.slint` 視窗都有的東西：外框的狀態、按鍵、輸入法、輸入框的右鍵選單。用 [`frame_component!`] 實作。
pub trait FrameComponent: ComponentHandle + 'static {
    fn chrome(&self) -> ui::Chrome<'_>;
    fn keys(&self) -> ui::Keys<'_>;
    fn input_method(&self) -> ui::InputMethod<'_>;
    fn edit_menu(&self) -> ui::EditMenu<'_>;
    fn tips(&self) -> ui::Tips<'_>;
    fn wheel(&self) -> ui::Wheel<'_>;
    fn last_input(&self) -> ui::LastInput<'_>;
    /// 把焦點放在視窗本身。
    fn take_focus(&self);
}

macro_rules! frame_component {
    ($($component:ident),*) => {$(
        impl FrameComponent for ui::$component {
            fn chrome(&self) -> ui::Chrome<'_> {
                self.global()
            }
            fn keys(&self) -> ui::Keys<'_> {
                self.global()
            }
            fn input_method(&self) -> ui::InputMethod<'_> {
                self.global()
            }
            fn edit_menu(&self) -> ui::EditMenu<'_> {
                self.global()
            }
            fn tips(&self) -> ui::Tips<'_> {
                self.global()
            }
            fn wheel(&self) -> ui::Wheel<'_> {
                self.global()
            }
            fn last_input(&self) -> ui::LastInput<'_> {
                self.global()
            }
            fn take_focus(&self) {
                self.invoke_take_focus();
            }
        }
    )*};
}

frame_component!(MainWindow, SettingsDialog, RepoManagerDialog, ConfirmDialog, ErrorDialog, NoticesDialog, ToastWindow);

pub struct AppWindow<C: FrameComponent> {
    component: C,
    spec: WindowSpec,
    events: Events,
    serial: u32,
    native: Option<Native>,
    /// 還沒顯示就要求叫到前景。
    front_when_shown: bool,
    /// 選單或下拉開著，見 [`Self::set_popup_open`]。
    popup_open: bool,
    edit_menu_open: bool,
    waiting_for_paint: Rc<Cell<bool>>,
}

/// Windows 的視窗。欄位的順序就是收掉的順序：模態要在視窗藏起來之前結束。
struct Native {
    modal: Option<ModalScope>,
    frame: CustomFrame,
    handle: WindowHandle,
}

impl<C: FrameComponent> AppWindow<C> {
    /// `create` 是元件的 `new`。這裡呼叫 `create` 之後就可以設內容。
    pub fn new(
        events: &Events,
        spec: WindowSpec,
        create: impl FnOnce() -> std::result::Result<C, PlatformError>,
    ) -> Result<Self> {
        // 輪到 Slint 自己建立時才失敗的話，它會結束訊息迴圈，也就是整個程式，沒有地方攔得到。
        window_control::check_creation().map_err(|error| error.context("建不了視窗"))?;
        let serial = next_serial();
        NEXT_IS_OWNED.set(spec.owner.is_some());
        let component = create().map_err(platform_error);
        NEXT_IS_OWNED.set(false);
        let component = component?;
        platform::scroll_at_once(component.window());

        if let Placement::At { bounds, .. } = &spec.placement {
            // 建立之前設好，Slint 才不會改成元件想要的大小。
            component.window().set_position(slint::PhysicalPosition::new(bounds.left, bounds.top));
            component.window().set_size(slint::PhysicalSize::new(
                bounds.width().try_into().unwrap_or_default(),
                bounds.height().try_into().unwrap_or_default(),
            ));
        }

        let window = Self {
            component,
            spec,
            events: events.clone(),
            serial,
            native: None,
            front_when_shown: false,
            popup_open: false,
            edit_menu_open: false,
            waiting_for_paint: Rc::default(),
        };
        window.connect();
        window.announce_when_created();
        Ok(window)
    }

    /// `.slint` 檔的元件。
    pub fn ui(&self) -> &C {
        &self.component
    }

    pub fn id(&self) -> WindowId {
        self.spec.id
    }

    /// `Event::Window` 是不是這一個視窗的。
    pub fn is(&self, serial: u32) -> bool {
        self.serial == serial
    }

    /// 還沒有 Windows 的視窗時是 `None`。
    pub fn handle(&self) -> Option<WindowHandle> {
        self.native.as_ref().map(|native| native.handle)
    }

    /// 視窗自己送事件用。
    pub fn events(&self) -> &Events {
        &self.events
    }

    // ── 建立 ────────────────────────────────────────────────────────

    fn connect(&self) {
        let (id, serial) = (self.spec.id, self.serial);
        let notify = {
            let events = self.events.clone();
            move |notice| events.send(Event::Window { window: id, serial, notice })
        };

        let close = notify.clone();
        self.component.window().on_close_requested(move || {
            // 要不要真的關由畫面邏輯決定。
            close(WindowNotice::CloseRequested);
            slint::CloseRequestResponse::KeepWindowShown
        });

        let events = self.events.clone();
        self.component.keys().on_pressed(move |text, control, shift, alt, windows| {
            events.set_keyboard_used_last(true);
            events.key_down(id, KeyPress::new(&text, Modifiers { control, shift, alt, windows }))
        });

        let events = self.events.clone();
        self.component.last_input().on_pointer_used(move || events.set_keyboard_used_last(false));

        let edit_menu = self.component.edit_menu();
        edit_menu.on_label(|command| edit_label(command, localization::current()).into());
        edit_menu.on_clipboard_has_text(clipboard::has_text);
        let menu = notify.clone();
        edit_menu.on_open_changed(move |open| menu(WindowNotice::EditMenuOpen(open)));
        self.component.wheel().on_distance(wheel_distance);

        let password = notify.clone();
        let in_password: Rc<Cell<bool>> = Rc::default();
        let password_focus = in_password.clone();
        self.component.input_method().on_password_focused(move |focused| {
            password_focus.set(focused);
            // 離開時不必打開：下一個輸入框取得焦點時 Slint 會打開。
            if focused {
                password(WindowNotice::PasswordFocused);
            }
        });

        let component = self.component.as_weak();
        let waiting_for_paint = self.waiting_for_paint.clone();
        let guard = PaintGuard::default();
        self.component.window().on_winit_window_event(move |window, event| {
            match event {
                WindowEvent::RedrawRequested => {
                    if !guard.may_paint(window) {
                        return EventResult::PreventDefault;
                    }
                    if waiting_for_paint.replace(false) {
                        // 排到這一格畫完之後。
                        notify(WindowNotice::Painted);
                    }
                }
                WindowEvent::Focused(active) => notify(WindowNotice::ActiveChanged(*active)),
                // 在已經有焦點的輸入框裡再點一下，Slint 又會打開輸入法：排在它處理完之後再關一次。
                WindowEvent::MouseInput { .. } if in_password.get() => notify(WindowNotice::PasswordFocused),
                WindowEvent::Resized(_) => notify(WindowNotice::Resized),
                WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                    // 有焦點的元件不見了：Slint 只把按鍵送給有焦點的元件，不補的話快速鍵全部沒有反應。
                    if !has_focused_item(window)
                        && let Some(component) = component.upgrade()
                    {
                        component.take_focus();
                    }
                }
                _ => {}
            }
            EventResult::Propagate
        });
    }

    fn announce_when_created(&self) {
        let (component, events) = (self.component.clone_strong(), self.events.clone());
        let (window, serial) = (self.spec.id, self.serial);
        let waiting = slint::spawn_local(async move {
            // 控制代碼馬上放掉：握著的話，視窗關掉之後還會留在畫面上。
            if component.window().winit_window().await.is_ok() {
                events.send(Event::Window { window, serial, notice: WindowNotice::Ready });
            }
        });
        // 沒有訊息迴圈（測試與出圖用的平台）：不會有 Windows 的視窗。
        drop(waiting);
    }

    /// 收到 [`WindowNotice::Ready`] 時呼叫：設好外框與位置，然後顯示。
    pub fn present(&mut self) -> Result<()> {
        if self.native.is_some() {
            return Ok(());
        }
        let handle = native_handle(self.component.window())
            .ok_or_else(|| CoreError::InvalidOperation("視窗還沒建立".to_owned()))?;
        let on_error = self.events.clone();
        let frame =
            CustomFrame::install(handle, self.spec.frame.clone(), move |error| on_error.send(Event::Failed(error)))?;
        window_frame::apply_frame(handle, Corner::Round, self.spec.border);
        window_control::set_icon_from_resource(handle, ICON_RESOURCE);
        // 顯示、最大化、移動都在藏著時做完；做不到（舊版 Windows）也只是會看到過程。
        window_control::set_cloaked(handle, true);
        self.waiting_for_paint.set(true);
        self.native = Some(Native { modal: None, frame, handle });
        if self.spec.owner.is_some() {
            window_frame::set_owner(handle, self.spec.owner);
        }

        self.place();
        if self.spec.modal {
            // 要在自己變成用中的視窗之前：結束時才知道要還給誰。
            self.native.as_mut().expect("just set").modal = Some(ModalScope::begin(handle));
        }
        self.component.show().map_err(platform_error)?;
        // 顯示時 Slint 可能又改過大小。
        self.place();
        if let Placement::At { maximized: true, .. } = self.spec.placement {
            window_control::set_show_state(handle, ShowState::Maximized);
        }
        self.sync_state();
        if std::mem::take(&mut self.front_when_shown) || self.spec.activates() {
            window_control::activate(handle);
        }
        window_control::repaint(handle);
        Ok(())
    }

    /// 收到 [`WindowNotice::Painted`]：露出來。
    pub fn reveal(&self) {
        if let Some(handle) = self.handle() {
            window_control::set_cloaked(handle, false);
        }
    }

    /// 照 [`WindowSpec::placement`] 擺好。提示的大小變了時也用它重新對齊。
    pub fn place(&self) {
        let Some(handle) = self.handle() else { return };
        if let Placement::At { bounds, .. } = &self.spec.placement {
            return window_control::set_bounds(handle, rect_of(*bounds));
        }
        /// 移到縮放比例不同的螢幕時大小會跟著變，再對齊一次就準了。
        const PASSES: usize = 2;
        for _ in 0..PASSES {
            let Some(size) = window_control::bounds(handle).map(|bounds| (bounds.width(), bounds.height())) else {
                return;
            };
            let Some(target) = self.target(size) else { return };
            window_control::set_bounds(handle, target);
            if window_control::bounds(handle) == Some(target) {
                return;
            }
        }
    }

    fn target(&self, (width, height): (i32, i32)) -> Option<Rect> {
        let at = |left: i32, top: i32| Rect { left, top, right: left + width, bottom: top + height };
        match &self.spec.placement {
            Placement::At { bounds, .. } => Some(rect_of(*bounds)),
            Placement::CenterOver(owner) if window_control::show_state(*owner) != ShowState::Minimized => {
                let area = window_control::bounds(*owner)?;
                let work = display::monitor_of_window(*owner)?.work_area;
                Some(centered(area, work, width, height))
            }
            // 縮到最小的視窗在螢幕外面，不能照著它擺（WPF 的 `CenterOwner` 這時也改在螢幕中間）。
            Placement::CenterOver(_) | Placement::CenterOfScreen => {
                let monitor = display::cursor_position().and_then(display::monitor_at);
                let work = monitor.or_else(display::primary_monitor)?.work_area;
                Some(centered(work, work, width, height))
            }
            Placement::BottomRight => {
                let monitor = display::primary_monitor()?;
                let work = monitor.work_area;
                let work = PixelRect { left: work.left, top: work.top, right: work.right, bottom: work.bottom };
                // 主螢幕現在的比例，不是系統 DPI：那是登入時的，之後改了縮放也不變。
                let (left, top) = toast_position(work, width, height, monitor.scale);
                Some(at(left, top))
            }
        }
    }

    // ── 之後 ────────────────────────────────────────────────────────

    /// 叫到前景；縮到最小的會還原。`always_on_top` 是使用者的「視窗置頂」設定。還沒顯示時記下來，顯示時照做。
    pub fn bring_to_front(&mut self, always_on_top: bool) {
        match self.handle() {
            Some(handle) => window_frame::bring_to_front(handle, always_on_top),
            None => self.front_when_shown = true,
        }
    }

    /// 擁有者要先關掉了（主視窗收到系統匣）：Windows 會連帶關掉它擁有的視窗，所以先脫離。
    pub fn detach_owner(&mut self) {
        if self.spec.owner.take().is_none() {
            return;
        }
        match self.handle() {
            Some(handle) => window_frame::set_owner(handle, None),
            // 還沒建好，沒有擁有者可以對齊了。
            None => self.spec.placement = Placement::CenterOfScreen,
        }
    }

    /// 換框線的顏色（提示依語氣）；`.slint` 那邊的要另外設。
    pub fn set_border(&mut self, border: Color) {
        if self.spec.border != Some(border) {
            self.spec.border = Some(border);
            if let Some(handle) = self.handle() {
                window_frame::apply_frame(handle, Corner::Round, Some(border));
            }
        }
    }

    pub fn state(&self) -> WindowState {
        match self.handle().map(window_control::show_state) {
            Some(ShowState::Maximized) => WindowState::Maximized,
            Some(ShowState::Minimized) => WindowState::Minimized,
            Some(ShowState::Normal) | None => WindowState::Normal,
        }
    }

    /// 是不是用中的視窗；沒有 Windows 的視窗時（測試）看最後一次的通知。
    pub fn is_active(&self) -> bool {
        self.handle().map_or_else(|| self.component.chrome().get_active(), window_control::is_active)
    }

    /// 之後讀 `.slint` 檔的 `has-focus` 是「焦點放在哪裡」，不管是不是用中的視窗。
    ///
    /// 切到別的視窗時，Slint 把 `has-focus` 都關掉，切回來才打開；從工作列關掉沒在用的視窗時，直接讀就找不到焦點。
    /// 只在快要丟掉視窗時用：Slint 會以為它是用中的。
    pub fn show_logical_focus(&self) {
        self.component.window().dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(true));
    }

    /// 一般狀態的範圍（最大化或縮到最小時是還原之後的），實際像素。
    pub fn normal_bounds(&self) -> Option<PixelRect> {
        let bounds = window_control::normal_bounds(self.handle()?)?;
        Some(PixelRect { left: bounds.left, top: bounds.top, right: bounds.right, bottom: bounds.bottom })
    }

    /// 處理每個視窗都一樣的通知。回錯誤時是顯示不出來，要丟掉這個視窗：它看不到，模態的還停用著其他視窗。
    pub fn on_notice(&mut self, notice: &WindowNotice) -> Result<()> {
        match notice {
            // 顯示的途中就會畫第一格，點陣圖建不起來是 panic，也要變成錯誤。
            WindowNotice::Ready => attempt(|| self.present())?,
            WindowNotice::Painted => self.reveal(),
            WindowNotice::Resized => self.sync_state(),
            WindowNotice::ActiveChanged(active) => {
                platform::scroll_at_once(self.component.window());
                self.component.chrome().set_active(*active);
                if !active {
                    // 切到別的視窗時收起提示與輸入框的右鍵選單（同 WPF）。
                    self.component.tips().invoke_dismiss();
                    if self.component.edit_menu().get_open() {
                        self.component.edit_menu().invoke_choose(ui::EditCommand::None);
                    }
                }
            }
            WindowNotice::PasswordFocused => {
                if let Some(handle) = self.handle() {
                    input_method::set_enabled(handle, false);
                }
            }
            WindowNotice::EditMenuOpen(open) => {
                self.edit_menu_open = *open;
                self.sync_frame();
            }
            WindowNotice::CloseRequested => {}
        }
        Ok(())
    }

    /// 畫在視窗裡的選單或下拉開著：標題列與邊緣也當成內容，點它們只會關掉選單，不會拖動視窗
    /// （WPF 的選單會抓住滑鼠，結果一樣）。
    pub fn set_popup_open(&mut self, open: bool) {
        if self.popup_open != open {
            self.popup_open = open;
            self.sync_frame();
        }
    }

    fn sync_state(&self) {
        self.component.chrome().set_maximized(self.state() == WindowState::Maximized);
        self.sync_frame();
    }

    fn sync_frame(&self) {
        let Some(native) = &self.native else { return };
        let mut frame = self.spec.frame.clone();
        if self.popup_open || self.edit_menu_open {
            frame.caption_height = 0.0;
            frame.resize_border = 0.0;
        } else if self.state() == WindowState::Maximized
            && let Some(buttons) = &mut frame.caption_buttons
        {
            // 最大化時不畫框線，內容往左上角移一個框線的寬度。
            let edge = std::mem::take(&mut buttons.top);
            buttons.right -= edge;
            frame.caption_height -= edge;
        }
        native.frame.update(frame);
    }
}

impl<C: FrameComponent> Drop for AppWindow<C> {
    fn drop(&mut self) {
        if let Some(native) = &mut self.native {
            // 藏起來之前就要讓擁有者恢復，否則 Windows 會把前景交給別的程式。
            drop(native.modal.take());
        }
        // 只有視窗系統已經不能用時才會失敗，那時視窗也不在了。
        let _ = self.component.hide();
    }
}

/// 滾輪轉了 `notches` 格要捲多遠；`page` 是看得到的高度。每次都問系統的設定：改了馬上有作用。
fn wheel_distance(notches: f32, page: f32) -> f32 {
    /// 捲一行的距離（WPF 的 `ScrollViewer._scrollLineDelta`）。
    const LINE: f32 = 16.0;
    notches * display::wheel_scroll_lines().map_or(page, |lines| lines as f32 * LINE)
}

/// 置中，再移進工作區；放不下時左上角優先（WPF 的 `CenterOwner`）。
fn centered(over: Rect, work: Rect, width: i32, height: i32) -> Rect {
    /// 置中：左右各一半。
    const HALVES: i32 = 2;
    let left = (over.left + (over.width() - width) / HALVES).min(work.right - width).max(work.left);
    let top = (over.top + (over.height() - height) / HALVES).min(work.bottom - height).max(work.top);
    Rect { left, top, right: left + width, bottom: top + height }
}

fn rect_of(bounds: PixelRect) -> Rect {
    Rect { left: bounds.left, top: bounds.top, right: bounds.right, bottom: bounds.bottom }
}

fn next_serial() -> u32 {
    thread_local!(static LAST: Cell<u32> = const { Cell::new(0) });
    LAST.set(LAST.get().wrapping_add(1));
    LAST.get()
}

pub(crate) fn platform_error(error: PlatformError) -> CoreError {
    CoreError::InvalidOperation(error.to_string())
}

fn native_handle(window: &slint::Window) -> Option<WindowHandle> {
    window.with_winit_window(|window| match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => WindowHandle::from_raw(handle.hwnd.get()),
        _ => None,
    })?
}

/// Slint 沒有公開的方法問「有沒有元件有焦點」；這是產生的程式碼用的內部介面，版本鎖死所以不會變。
fn has_focused_item(window: &slint::Window) -> bool {
    slint::private_unstable_api::re_exports::WindowInner::from_pub(window).focus_item.borrow().upgrade().is_some()
}

// ── 畫一格之前先看記憶體 ─────────────────────────────────────────────

/// 畫圖用的點陣圖建不起來時，softbuffer 是 `assert!`，整個訊息迴圈會跟著結束：放不下就跳過這一格，晚點再畫。
/// 只有大小變了，或上次沒畫成，才會重新建立，所以也只在那時候檢查。
#[derive(Default)]
struct PaintGuard {
    /// 上次放行的大小，以及那時畫失敗過幾次。
    painted: Cell<Option<((u32, u32), u32)>>,
    retrying: Rc<Cell<bool>>,
}

impl PaintGuard {
    /// 放得下，或點陣圖已經有了。
    fn has_room(&self, size: (u32, u32), fits: impl FnOnce(u32, u32) -> bool) -> bool {
        let current = Some((size, platform::drawing_failures()));
        let has_room = self.painted.get() == current || fits(size.0, size.1);
        if has_room {
            self.painted.set(current);
        }
        has_room
    }

    fn may_paint(&self, window: &slint::Window) -> bool {
        let size = window.size();
        if self.has_room((size.width, size.height), memory_guard::frame_fits) {
            return true;
        }
        if let Some(handle) = native_handle(window)
            && !self.retrying.replace(true)
        {
            // Slint 以為這一格還沒畫，不會再要求一次，所以直接請 Windows 重畫。
            let retrying = self.retrying.clone();
            slint::Timer::single_shot(REPAINT_RETRY, move || {
                retrying.set(false);
                window_control::repaint(handle);
            });
        }
        false
    }
}

// ── 建立視窗時的屬性 ─────────────────────────────────────────────────

thread_local! {
    /// 正在建立的那個視窗有沒有擁有者。Slint 只有一個全域的函式可以改屬性，參數只能這樣傳。
    static NEXT_IS_OWNED: Cell<bool> = const { Cell::new(false) };
}

/// 給 `BackendSelector::with_winit_window_attributes_hook`。
pub(crate) fn window_attributes(attributes: WindowAttributes) -> WindowAttributes {
    // 第一次顯示不啟用，要不要啟用由 `present` 決定；不收拖放，就不必初始化 OLE。
    let attributes = attributes
        .with_active(false)
        .with_class_name(CLASS_NAME)
        .with_drag_and_drop(false)
        .with_theme(Some(Theme::Dark));
    if !NEXT_IS_OWNED.get() {
        return attributes;
    }
    // 有擁有者的不出現在工作列。真的擁有者由 `present` 接上：Slint 建立視窗還要等一輪訊息，那時它可能已經關掉了，
    // 視窗會建不起來，整個訊息迴圈跟著結束。桌面視窗一直都在，Windows 把它當成沒有擁有者。
    attributes.with_owner_window(window_frame::desktop_window())
}

/// 輸入框右鍵選單的文字，同 WPF 內建的選單（括號裡是便捷鍵，中文版一直看得到）。
const fn edit_label(command: ui::EditCommand, language: AppLanguage) -> &'static str {
    match (command, language) {
        (ui::EditCommand::Cut, AppLanguage::TraditionalChinese) => "剪下(T)",
        (ui::EditCommand::Copy, AppLanguage::TraditionalChinese) => "複製(C)",
        (ui::EditCommand::Paste, AppLanguage::TraditionalChinese) => "貼上(P)",
        (ui::EditCommand::Cut, AppLanguage::English) => "Cut",
        (ui::EditCommand::Copy, AppLanguage::English) => "Copy",
        (ui::EditCommand::Paste, AppLanguage::English) => "Paste",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 置中在擁有者上面_不超出工作區() {
        let work = Rect { left: 0, top: 0, right: 1000, bottom: 700 };
        let owner = Rect { left: 200, top: 100, right: 800, bottom: 500 };
        assert_eq!(centered(owner, work, 400, 200), Rect { left: 300, top: 200, right: 700, bottom: 400 });
        // 擁有者有一半在螢幕外。
        let outside = Rect { left: 700, top: -300, right: 1300, bottom: 100 };
        assert_eq!(centered(outside, work, 400, 200), Rect { left: 600, top: 0, right: 1000, bottom: 200 });
        // 比工作區還大：左上角看得到。
        assert_eq!(centered(owner, work, 1200, 900), Rect { left: 0, top: 0, right: 1200, bottom: 900 });
    }

    #[test]
    fn 上次沒畫成時_同樣大小也要重新看放不放得下() {
        let (guard, asked) = (PaintGuard::default(), Cell::new(0));
        let has_room = |size, fits| {
            guard.has_room(size, |_, _| {
                asked.set(asked.get() + 1);
                fits
            })
        };
        // 同樣大小的點陣圖已經有了，不必再問。
        assert!(has_room((100, 50), true) && has_room((100, 50), false));
        assert_eq!(asked.get(), 1);
        assert!(!has_room((200, 50), false) && has_room((200, 50), true));
        assert_eq!(asked.get(), 3);
        // 畫的時候才失敗：點陣圖其實沒有建成。
        platform::drawing_failed();
        assert!(!has_room((200, 50), false));
    }

    #[test]
    fn 右鍵選單的文字跟著語言() {
        let commands = [ui::EditCommand::Cut, ui::EditCommand::Copy, ui::EditCommand::Paste];
        let labels = |language| commands.map(|command| edit_label(command, language));
        assert_eq!(labels(AppLanguage::TraditionalChinese), ["剪下(T)", "複製(C)", "貼上(P)"]);
        assert_eq!(labels(AppLanguage::English), ["Cut", "Copy", "Paste"]);
    }
}
