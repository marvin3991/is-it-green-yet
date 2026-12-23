//! 沒有視窗的 Slint：用和 App 一樣的軟體繪圖器畫進記憶體，找得到元件、按得到，時間由測試推進。
//!
//! 每個執行緒一份，所以同一個執行檔裡可以有很多個測試。

use std::time::Duration;

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
use iigy_app::fonts;
use slint::platform::{Key, WindowEvent};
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
pub fn click(window: &impl ComponentHandle, x: f32, y: f32, button: slint::platform::PointerEventButton) {
    hover(window, x, y);
    let position = slint::LogicalPosition::new(x, y);
    window.window().dispatch_event(WindowEvent::PointerPressed { position, button });
    settle();
    window.window().dispatch_event(WindowEvent::PointerReleased { position, button });
    settle();
}

/// 電腦上有沒有這個字型；CI 的 Windows Server 可能沒有中文字型。
pub fn has_font(family: &str) -> bool {
    slint::fontique_012::shared_collection().family_id(family).is_some()
}
