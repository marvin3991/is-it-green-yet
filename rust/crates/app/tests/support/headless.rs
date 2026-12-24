//! 沒有視窗的 Slint：用和 App 一樣的軟體繪圖器畫進記憶體，找得到元件、按得到，時間由測試推進。
//!
//! 每個執行緒一份，所以同一個執行檔裡可以有很多個測試。

use std::time::Duration;

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery, TestingBackend, TestingBackendOptions};
use iigy_app::fonts;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalSize, SharedString};

/// 在這個執行緒上裝好；第二次呼叫不做事。
pub fn install() {
    let options =
        TestingBackendOptions { mock_time: true, renderer_name: Some("software".into()), ..Default::default() };
    if slint::platform::set_platform(Box::new(TestingBackend::new(options))).is_ok() {
        fonts::install();
    }
}

/// 排版、執行計時器與 `changed`，讓畫面穩定下來。
pub fn settle() {
    /// 夠讓排版之後才決定的東西（捲軸、清單的列）都算好。
    const ROUNDS: usize = 5;
    for _ in 0..ROUNDS {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    }
}

/// 時間過了 `time`；中間的計時器照順序響。
pub fn wait(time: Duration) {
    const STEP: Duration = Duration::from_millis(10);
    let mut left = time;
    while !left.is_zero() {
        let step = left.min(STEP);
        i_slint_backend_testing::mock_elapsed_time(step);
        left -= step;
    }
}

/// 顯示並改成這個大小（邏輯像素），變成用中的視窗。
pub fn show(window: &impl ComponentHandle, width: f32, height: f32) {
    window.show().expect("the headless window");
    window.window().set_size(LogicalSize::new(width, height));
    window.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
    settle();
}

/// 按一下鍵盤；`text` 是字元或 [`Key`]。
pub fn press(window: &impl ComponentHandle, text: impl Into<SharedString>) {
    press_with(window, &[], text);
}

/// 按著 `modifiers` 再按 `text`。
pub fn press_with(window: &impl ComponentHandle, modifiers: &[Key], text: impl Into<SharedString>) {
    let text: SharedString = text.into();
    let window = window.window();
    for modifier in modifiers {
        window.dispatch_event(WindowEvent::KeyPressed { text: (*modifier).into() });
    }
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
    for modifier in modifiers.iter().rev() {
        window.dispatch_event(WindowEvent::KeyReleased { text: (*modifier).into() });
    }
    settle();
}

/// 滑鼠移到視窗裡的這個位置（邏輯像素）。
pub fn hover(window: &impl ComponentHandle, x: f32, y: f32) {
    let position = slint::LogicalPosition::new(x, y);
    window.window().dispatch_event(WindowEvent::PointerMoved { position });
    settle();
}

/// 在這個位置按一下。
pub fn click(window: &impl ComponentHandle, x: f32, y: f32, button: PointerEventButton) {
    hover(window, x, y);
    let position = slint::LogicalPosition::new(x, y);
    window.window().dispatch_event(WindowEvent::PointerPressed { position, button });
    settle();
    window.window().dispatch_event(WindowEvent::PointerReleased { position, button });
    settle();
}

/// Slint 把滾輪的一格換算成這麼多。
pub const NOTCH: f32 = 60.0;

/// 滑鼠移到這裡，滾輪往下轉幾格；負的是往上。
pub fn wheel(window: &impl ComponentHandle, x: f32, y: f32, notches: f32) {
    hover(window, x, y);
    let position = slint::LogicalPosition::new(x, y);
    let delta_y = -notches * NOTCH;
    window.window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y });
    settle();
}

/// 滾輪一格應該捲多遠：這台電腦設定的行數（一行 16），或看得到的高度 `page`。
pub fn wheel_step(page: f32) -> f32 {
    iigy_win::display::wheel_scroll_lines().map_or(page, |lines| lines as f32 * 16.0)
}

/// 報讀名稱是 `label` 的元件；有好幾個時是第一個。
pub fn find(window: &impl ComponentHandle, label: &str) -> ElementHandle {
    let mut found = ElementHandle::find_by_accessible_label(window, label);
    found.next().unwrap_or_else(|| panic!("no element is called {label}"))
}

pub fn exists(window: &impl ComponentHandle, label: &str) -> bool {
    ElementHandle::find_by_accessible_label(window, label).next().is_some()
}

/// 元件的中心，視窗裡的邏輯像素。
pub fn center(element: &ElementHandle) -> (f32, f32) {
    let (position, size) = (element.absolute_position(), element.size());
    (position.x + size.width / 2.0, position.y + size.height / 2.0)
}

/// 鍵盤焦點在哪個元件上：它的報讀名稱。沒有焦點，或在視窗本身上面時是空字串。
pub fn focused(window: &impl ComponentHandle) -> String {
    use slint::private_unstable_api::re_exports::WindowInner;
    let Some(item) = WindowInner::from_pub(window.window()).focus_item.borrow().upgrade() else {
        return String::new();
    };
    // Slint 只給得出畫面上的範圍：找剛好包住它的最小的元件。
    let geometry = item.geometry();
    let corner = item.map_to_window(geometry.origin);
    let contains = |element: &ElementHandle| {
        let (position, size) = (element.absolute_position(), element.size());
        position.x <= corner.x + 0.5
            && position.y <= corner.y + 0.5
            && position.x + size.width >= corner.x + geometry.width() - 0.5
            && position.y + size.height >= corner.y + geometry.height() - 0.5
    };
    const FOCUSABLE: [AccessibleRole; 4] =
        [AccessibleRole::Button, AccessibleRole::Checkbox, AccessibleRole::TextInput, AccessibleRole::ListItem];
    let elements = ElementQuery::from_root(window).match_descendants().find_all().into_iter();
    let around = elements
        .filter(|element| element.accessible_role().is_some_and(|role| FOCUSABLE.contains(&role)))
        .filter(contains)
        .min_by(|a, b| (a.size().width * a.size().height).total_cmp(&(b.size().width * b.size().height)));
    around.and_then(|element| element.accessible_label()).unwrap_or_default().into()
}

/// 用滑鼠左鍵點這個元件的中心。
pub fn click_on(window: &impl ComponentHandle, label: &str) {
    let (x, y) = center(&find(window, label));
    click(window, x, y, PointerEventButton::Left);
}

pub fn hover_on(window: &impl ComponentHandle, label: &str) {
    let (x, y) = center(&find(window, label));
    hover(window, x, y);
}

/// 大小是 0 的滑鼠區域：永遠點不到。自己的元件不放在版面裡、又沒寫大小時就會這樣，畫面上看不出來。
pub fn dead_areas(window: &impl ComponentHandle) -> Vec<String> {
    let areas = ElementQuery::from_root(window).match_descendants().match_inherits("TouchArea");
    let dead = areas.find_all().into_iter().filter(|area| {
        let size = area.size();
        size.width <= 0.0 || size.height <= 0.0
    });
    dead.map(|area| format!("{} 在 {:?}", area.id().unwrap_or_default(), area.absolute_position())).collect()
}

/// 電腦上有沒有這個字型；CI 的 Windows Server 可能沒有中文字型。
pub fn has_font(family: &str) -> bool {
    slint::fontique_012::shared_collection().family_id(family).is_some()
}
