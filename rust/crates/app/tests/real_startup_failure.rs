//! 啟動失敗：還沒有 `AppHost` 時，自己的錯誤對話框也說得出原因，關掉就結束。在看不到的桌面上跑。
//!
//! winit 一個行程只能開一次訊息迴圈，所以自己一個執行檔、只有一個測試。

#[path = "support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use iigy_app::startup;
use iigy_core::CoreError;
use iigy_core::http::TransportError;
use iigy_core::time::TimeProvider;
use iigy_test_support::{FakeHttp, TempWorkspace};
use iigy_win::display::{self, Rect};
use iigy_win::test_desktop::{find_window, is_enabled, on_private_desktop, press_escape};
use iigy_win::{SystemClock, window_control};
use support::real::{bounds, center};
use support::stage;

/// 對話框關不掉時 `run` 不會返回：等夠久就直接結束，不讓測試卡住。
fn give_up_after(limit: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        eprintln!("啟動失敗的對話框沒有關掉");
        std::process::exit(1);
    });
}

#[test]
fn 啟動失敗時說明原因_關掉就結束() {
    give_up_after(Duration::from_secs(120));
    on_private_desktop(|| {
        let workspace = TempWorkspace::new();
        let time = Arc::new(SystemClock);
        let http = FakeHttp::new(|_| Err(TransportError::new("offline")));
        let mut setup = stage::fake_setup("startup-failure", workspace.paths(), http, time.clone());
        setup.transport = Box::new(|| Err(CoreError::InvalidOperation("測試用的原因".to_owned())));

        let shown: Rc<RefCell<Vec<Rect>>> = Rc::default();
        let areas = shown.clone();
        // 音效在畫好之後才播：這時對話框一定在畫面上。
        setup.outside.play_error_sound = Box::new(move || {
            let dialog = find_window("IsItGreenYet.Window").expect("自己的對話框");
            assert!(window_control::is_visible(dialog) && is_enabled(dialog) && window_control::is_active(dialog));
            areas.borrow_mut().push(bounds(dialog));
            press_escape(dialog);
        });
        let messages: Rc<RefCell<Vec<String>>> = Rc::default();
        let system = messages.clone();
        setup.outside.show_message = Box::new(move |_, message| system.borrow_mut().push(message.to_owned()));

        startup::run(setup, time.utc_now());

        let log = std::fs::read_to_string(workspace.paths().error_log_path()).unwrap_or_default();
        assert!(log.contains("測試用的原因"), "{log}");
        assert_eq!(messages.take(), [""; 0], "自己的對話框開得起來，就不用系統訊息框");
        let areas = shown.take();
        let [area] = areas[..] else { panic!("只播一次音效：{areas:?}") };
        let monitors = display::monitors();
        assert!(monitors.iter().any(|monitor| center(monitor.work_area) == center(area)), "在螢幕中間：{area:?}");
    });
}
