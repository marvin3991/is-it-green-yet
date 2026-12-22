use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

#[test]
fn 系統資料夾是絕對路徑而且存在() {
    let directory = system_directory().unwrap();
    assert!(std::path::Path::new(&directory).is_absolute(), "{directory}");
    assert!(std::path::Path::new(&directory).join("kernel32.dll").is_file(), "{directory}");
}

#[test]
fn 認得記憶體不足的錯誤() {
    let os = |code: u32| os_error::from_code(code);
    for code in [8, 14, 1450, 1455, 0x8007_000E] {
        assert!(is_out_of_memory(&os(code)), "{code}");
        assert!(is_out_of_memory(&os(code).context("外層的訊息")), "{code}");
    }
    assert!(is_out_of_memory(&CoreError::Io(std::io::Error::from_raw_os_error(1455))));
    assert!(is_out_of_memory(&CoreError::Io(std::io::ErrorKind::OutOfMemory.into())));
    for code in [0, 2, 5, 1400] {
        assert!(!is_out_of_memory(&os(code)), "{code}");
    }
    assert!(!is_out_of_memory(&CoreError::Panic("記憶體".to_owned())));
}

/// panic hook 是整個行程共用的，所以整個流程放在同一個測試，結束時換回原本的。
#[test]
fn panic時先放掉預留的記憶體再通知() {
    let original = std::panic::take_hook();
    let calls = Arc::new(AtomicUsize::new(0));
    let reserved_during_call = Arc::new(AtomicUsize::new(usize::MAX));
    let (calls_in_hook, reserved_in_hook) = (calls.clone(), reserved_during_call.clone());
    let this_thread = std::thread::current().id();
    install_failure_guard(move |place| {
        // 別的測試的 panic 也會來這裡。
        if std::thread::current().id() == this_thread && place.contains("process_info") {
            calls_in_hook.fetch_add(1, Ordering::SeqCst);
            reserved_in_hook.store(RESERVE.lock().capacity(), Ordering::SeqCst);
        }
    });
    assert!(RESERVE.lock().capacity() >= RESERVED_BYTES);

    let error = iigy_core::error::attempt::<()>(|| panic!("故意的")).unwrap_err();
    std::panic::set_hook(original);

    // `attempt` 仍然拿得到訊息與位置。
    assert!(error.to_string().starts_with("故意的（") && error.to_string().contains("tests.rs:"), "{error}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(reserved_during_call.load(Ordering::SeqCst), 0);
    assert!(RESERVE.lock().capacity() >= RESERVED_BYTES);
}
