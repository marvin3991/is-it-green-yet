//! 主視窗的骨架：什麼時候建立、關掉、收到系統匣，以及把內容分給標題列那一區與清單。
//!
//! 收到系統匣時整個視窗都丟掉，再打開時重新建立（常駐時的記憶體約少一半）；要記得的東西放在 [`Main`]。

use std::time::Duration;

use iigy_core::Result;
use iigy_core::models::AppSettings;
use iigy_presenter::app_host::AppHost;
use iigy_presenter::keyboard::KeyOutcome;
use iigy_presenter::main_window::keyboard::FocusTarget;
use iigy_presenter::main_window::view::MainView;
use iigy_presenter::main_window::{CloseDecision, MainEffect, MainWindow};
use iigy_presenter::window_navigator::{DialogWindow, Navigation};
use iigy_presenter::window_placement::{DipRect, MainWindowPlacement, PixelRect, Screens, WindowState};
use iigy_win::{HiddenWindow, UiTimer, clipboard, display, memory_guard, window_control};
use slint::{ComponentHandle, Global};

use super::{BORDER, Header, HeaderState, RunList, RunListState, resizable_frame};
use crate::app::App;
use crate::app_window::{AppWindow, Placement, WindowId, WindowNotice, WindowSpec};
use crate::arrow_keys::{ArrowKeys, Direction};
use crate::events::{Event, Events, Opener};
use crate::keys::KeyPress;
use crate::outside::Outside;
use crate::ui;

/// 標題列右邊的按鈕：置頂、repo 管理、設定、✕。
const TITLE_BAR_BUTTONS: u32 = 4;

/// 設計選擇：記憶體不夠開主視窗時，隔這麼久再試。
const OPEN_RETRY: Duration = Duration::from_secs(1);

/// 主視窗，不論有沒有顯示。
pub struct Main {
    pub logic: MainWindow,
    /// 顯示中（或正在建立）的視窗；收在系統匣時是 `None`。
    pub window: Option<MainUi>,
    timer: UiTimer,
    /// 記憶體不夠、晚點再開；只有一個，點了好幾次也只會再開一次。
    open_retry: slint::Timer,
    /// 標題列與工作列上的名稱。
    title: String,
    kept: KeptState,
}

/// 視窗丟掉之後還要記得的。選取的列在 [`MainWindow`]，位置在設定裡。
#[derive(Default)]
struct KeptState {
    header: HeaderState,
    list: RunListState,
}

impl Main {
    pub fn new(host: &AppHost, hidden_window: &HiddenWindow, events: &Events, title: &str) -> Self {
        let (placement, _) = MainWindowPlacement::restore(&host.settings().window, &screens(), display::system_scale());
        let ticks = events.clone();
        Self {
            logic: MainWindow::new(host.settings(), host.startup_warning(), placement, host.time().clone()),
            window: None,
            timer: UiTimer::new(hidden_window, move || ticks.send(Event::Tick(WindowId::Main))),
            open_retry: slint::Timer::default(),
            title: title.to_owned(),
            kept: KeptState::default(),
        }
    }

    /// 重畫，並依畫面邏輯設好下一次的計時器。
    pub fn refresh(&mut self, settings: &AppSettings) -> Result<()> {
        if let Some(window) = &mut self.window {
            window.refresh(&self.logic.view(settings));
        }
        self.timer.set(self.logic.next_tick())
    }

    /// 關閉時要存的：狀態與一般狀態的位置。沒有視窗時位置是 `None`，不覆蓋收起來時存好的。
    fn state_and_bounds(&self) -> (WindowState, Option<DipRect>) {
        let Some(window) = &self.window else { return (WindowState::Normal, None) };
        let bounds = window.window.normal_bounds().map(|bounds| bounds.to_dips(display::system_scale()));
        (window.window.state(), bounds)
    }

    /// 丟掉視窗，記下捲動位置等。
    fn drop_window(&mut self) {
        if let Some(window) = self.window.take() {
            window.window.show_logical_focus();
            self.kept = KeptState { header: window.header.state(window.window.ui()), list: window.list.state() };
        }
    }

    /// 程式正在結束。
    pub fn shut_down(&mut self, host: &mut AppHost) {
        let (state, bounds) = self.state_and_bounds();
        self.logic.shutdown_started(host, state, bounds);
        self.window = None;
    }
}

/// 畫面上的主視窗。
pub struct MainUi {
    pub window: AppWindow<ui::MainWindow>,
    pub header: Header,
    pub list: RunList,
    topmost: bool,
}

impl MainUi {
    /// `placement` 只在真的有視窗時有作用；測試與出圖直接用這個畫。
    pub fn new(events: &Events, placement: Placement, title: &str) -> Result<Self> {
        let spec = WindowSpec {
            id: WindowId::Main,
            frame: resizable_frame(TITLE_BAR_BUTTONS),
            border: Some(BORDER),
            owner: None,
            placement,
            modal: false,
        };
        let window = AppWindow::new(events, spec, ui::MainWindow::new)?;
        window.ui().set_window_title(title.into());
        let (weak, arrow_keys) = (window.ui().as_weak(), ArrowKeys::default());
        window.ui().on_arrow_pressed(move |key| {
            // 只動 Slint 自己的焦點，和它處理 Tab 一樣，所以不必排隊。
            if let Some(ui) = weak.upgrade() {
                let direction = match key {
                    ui::ArrowKey::Left => Direction::Left,
                    ui::ArrowKey::Right => Direction::Right,
                    ui::ArrowKey::Up => Direction::Up,
                    ui::ArrowKey::Down => Direction::Down,
                };
                arrow_keys.move_focus(ui.window(), direction);
            }
        });
        let header = Header::connect(window.ui(), events, title);
        let list = RunList::connect(window.ui(), events);
        Ok(Self { window, header, list, topmost: false })
    }

    pub fn refresh(&mut self, view: &MainView) {
        self.window.set_popup_open(view.dropdown.is_some() || view.run_menu.is_some());
        let ui = self.window.ui();
        if self.topmost != view.topmost {
            self.topmost = view.topmost;
            ui.set_topmost(view.topmost);
        }
        self.header.refresh(ui, view);
        self.list.refresh(ui, view);
        // 只有看得到、會轉的列才需要動畫；縮到最小時停下來。
        let spins = self.window.state() != WindowState::Minimized && self.list.has_spinning_row();
        ui::Motion::get(ui).set_spinning(spins && display::animations_enabled());
    }

    /// 鍵盤焦點在哪裡：決定 Enter、Esc 的意思。
    fn focus_target(&self) -> FocusTarget {
        let ui = self.window.ui();
        self.header.focus_target(ui).or_else(|| self.list.focus_target()).unwrap_or(FocusTarget::Other)
    }
}

fn screens() -> Screens {
    let area = |monitor: &display::Monitor| {
        let work = monitor.work_area;
        PixelRect { left: work.left, top: work.top, right: work.right, bottom: work.bottom }
    };
    Screens {
        // 螢幕正在重新設定時可能問不到：當成沒有相交的螢幕，用預設的大小。
        primary: display::primary_monitor().as_ref().map(area).unwrap_or_default(),
        all: display::monitors().iter().map(area).collect(),
    }
}

/// Windows 本來就不讓視窗比全部的螢幕合起來還大。先縮到那麼大，否則設定檔裡離譜的大小會被當成記憶體永遠不夠。
fn no_larger_than_allowed(bounds: PixelRect) -> PixelRect {
    let (width, height) = window_control::largest_size();
    PixelRect {
        right: bounds.left.saturating_add(bounds.width().min(width)),
        bottom: bounds.top.saturating_add(bounds.height().min(height)),
        ..bounds
    }
}

impl App {
    // ── 顯示與隱藏 ──────────────────────────────────────────────────

    /// 顯示主視窗並叫到前景（系統匣、重複啟動、提示）。
    pub(crate) fn open_main_window(&mut self) -> Result<()> {
        let Some(main) = &mut self.ui.main else { return Ok(()) };
        if main.window.is_none() {
            let settings = self.host.settings();
            let scale = display::system_scale();
            // 位置在收起來時存進設定了；螢幕可能換過，所以每次都重新檢查看不看得到。
            let (_, bounds) = MainWindowPlacement::restore(&settings.window, &screens(), scale);
            let bounds = no_larger_than_allowed(bounds.to_pixels(scale));
            let fits = memory_guard::frame_fits(bounds.width().unsigned_abs(), bounds.height().unsigned_abs());
            if !fits {
                // 建立視窗途中配置失敗會結束整個程式；現在放不下就晚點再開。
                let events = self.ui.events.clone();
                main.open_retry.start(slint::TimerMode::SingleShot, OPEN_RETRY, move || {
                    events.send(Event::OpenMainWindow);
                });
                return Ok(());
            }
            main.open_retry.stop();
            let placement = Placement::At { bounds, maximized: settings.window.maximized };
            let window = MainUi::new(&self.ui.events, placement, &main.title)?;
            window.list.restore(&main.kept.list);
            main.window = Some(window);
            // 現在就算看得到：收起來期間的快照先套用，第一格就是最新的內容。
            main.logic.set_visible(&self.host, true);
            // 焦點與搜尋框的選取要等內容畫好才放得回去。
            main.refresh(self.host.settings())?;
            if let Some(window) = &main.window {
                window.header.restore(window.window.ui(), &main.kept.header);
            }
        }
        if let Some(window) = &mut main.window {
            let plan = main.logic.bring_to_front(self.host.settings(), window.window.state());
            window.window.bring_to_front(plan.topmost_after);
        }
        Ok(())
    }

    /// 收到系統匣：視窗整個丟掉。
    fn hide_main_window(&mut self) {
        self.ui.detach_dialogs();
        if let Some(main) = &mut self.ui.main {
            main.drop_window();
            main.logic.set_visible(&self.host, false);
        }
    }

    /// ✕、Alt+F4，以及系統匣的「結束」：收到系統匣，或真的關掉然後結束程式。
    pub(crate) fn close_main_window(&mut self) {
        let Some(main) = &mut self.ui.main else { return };
        let (state, bounds) = main.state_and_bounds();
        let decision = main.logic.close_requested(&mut self.host, state, bounds);
        self.errors.lifetime.main_window_closing(decision == CloseDecision::HideToTray);
        if decision == CloseDecision::HideToTray {
            return self.hide_main_window();
        }
        self.ui.close_dialogs();
        if let Some(main) = &mut self.ui.main {
            main.window = None;
            main.logic.closed();
        }
        if self.errors.lifetime.main_window_closed() {
            self.quit();
        }
    }

    pub(crate) fn on_main_window_notice(&mut self, serial: u32, notice: &WindowNotice) -> Result<()> {
        let Some(main) = &mut self.ui.main else { return Ok(()) };
        let Some(window) = main.window.as_mut().filter(|window| window.window.is(serial)) else { return Ok(()) };
        if let Err(error) = window.window.on_notice(notice) {
            // 顯示不出來：留著的話，之後的「開啟」只會叫它到前景。收掉，下次重新建立。
            self.hide_main_window();
            return Err(error);
        }
        match notice {
            WindowNotice::CloseRequested => self.close_main_window(),
            WindowNotice::Resized => main.logic.window_state_changed(window.window.state()),
            // 切到別的視窗時，開著的下拉與選單一起收起來（同 WPF）。
            WindowNotice::ActiveChanged(false) => {
                main.logic.close_dropdown();
                main.logic.close_run_menu();
            }
            _ => {}
        }
        Ok(())
    }

    // ── 按鍵與動作 ──────────────────────────────────────────────────

    pub(crate) fn main_key_down(&mut self, press: KeyPress) -> bool {
        let Some(main) = &mut self.ui.main else { return false };
        let Some(window) = &main.window else { return false };
        let focus = window.focus_target();
        let KeyOutcome { handled, effect } = main.logic.key_down(&mut self.host, press.key, press.modifiers, focus);
        self.ui.events.extend(effect.map(Event::MainEffect));
        handled
    }

    /// 主視窗的畫面邏輯要的動作。
    pub(crate) fn run_main(&mut self, effects: impl IntoIterator<Item = MainEffect>) {
        for effect in effects {
            let Some(main) = &mut self.ui.main else { return };
            match effect {
                MainEffect::OpenLink(uri) => self.ui.outside.push(Outside::OpenLink(Opener::Main, uri)),
                MainEffect::OpenDataFolder => self.ui.outside.push(Outside::OpenDataFolder(Opener::Main)),
                MainEffect::SetClipboard(write) => {
                    let result = clipboard::set_text(self.ui.hidden_window(), &write.text);
                    if let Some(main) = &mut self.ui.main {
                        main.logic.finish_clipboard(&self.host, write.id, result.map_err(|error| error.into_cause()));
                    }
                }
                MainEffect::CopyFailedLog(request) => self.host.copy_failed_log(request),
                MainEffect::SendWrite(request) => self.host.send_write(request),
                MainEffect::ShowConfirm(view) => self.open_confirm(view),
                MainEffect::ShowError(message) => {
                    let error_box = self.errors.show(message, main.logic.is_visible());
                    self.show_error(error_box);
                }
                MainEffect::OpenDialog(window) => self.open_dialog(window),
                MainEffect::FocusSearch => {
                    if let Some(window) = &main.window {
                        window.header.focus_search(window.window.ui());
                    }
                }
            }
        }
    }

    /// 主視窗看不看得到：決定對話框擺在它上面，還是在螢幕中間。
    pub(crate) fn is_main_visible(&self) -> bool {
        self.ui.main.as_ref().is_some_and(|main| main.logic.is_visible())
    }

    pub(crate) fn open_dialog(&mut self, window: DialogWindow) {
        // 開著的對話框屬於主視窗：替它取消置頂的話，Windows 會連主視窗的一起取消。
        let always_on_top = self.is_main_visible() && self.host.settings().always_on_top;
        match self.ui.navigator.open(window, self.is_main_visible()) {
            Navigation::BringToFront(DialogWindow::Settings) => {
                if let Some(settings) = &mut self.ui.settings {
                    settings.window.bring_to_front(always_on_top);
                }
            }
            Navigation::BringToFront(DialogWindow::RepoManager) => {
                if let Some(repo_manager) = &mut self.ui.repo_manager {
                    repo_manager.window.bring_to_front(always_on_top);
                }
            }
            Navigation::Open(window, placement) => {
                let opened = match window {
                    DialogWindow::Settings => self.open_settings(placement),
                    DialogWindow::RepoManager => self.open_repo_manager(placement),
                };
                if let Err(error) = opened {
                    self.ui.navigator.closed(window);
                    self.report(error);
                }
            }
        }
    }
}
