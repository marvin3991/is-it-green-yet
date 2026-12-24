//! UiFailureClassifierTests.cs 裡還有對應的部分。其他 14 個方法測的是 WPF 內部的型別、方法名稱與 `TargetInvocationException`，
//! 這裡沒有這些東西（見 `ui_failure_classifier` 的說明）。

use std::io;

use iigy_core::CoreError;
use iigy_presenter::ui_failure_classifier::is_unrecoverable;

fn os(code: i32) -> CoreError {
    CoreError::Os { code, message: "系統的說明".to_owned() }
}

#[test]
fn 記憶體不足_無法復原() {
    // ERROR_NOT_ENOUGH_MEMORY、ERROR_OUTOFMEMORY、ERROR_NO_SYSTEM_RESOURCES、ERROR_COMMITMENT_LIMIT、E_OUTOFMEMORY。
    for code in [8, 14, 1450, 1455, 0x8007_000E_u32.cast_signed()] {
        assert!(is_unrecoverable(&os(code)), "{code}");
    }
    assert!(is_unrecoverable(&CoreError::Io(io::Error::from(io::ErrorKind::OutOfMemory))));
    assert!(is_unrecoverable(&CoreError::Io(io::Error::from_raw_os_error(1455))));
}

#[test]
fn 一般的例外_可以繼續() {
    let ordinary = [
        os(5),
        os(0x8007_0005_u32.cast_signed()),
        CoreError::Io(io::Error::from(io::ErrorKind::PermissionDenied)),
        CoreError::InvalidOperation("App 的程式碼出錯".to_owned()),
        CoreError::Panic("index out of bounds".to_owned()),
        CoreError::Cancelled,
    ];
    for error in ordinary {
        assert!(!is_unrecoverable(&error), "{error:?}");
    }
}

#[test]
fn 包在別的錯誤裡的記憶體不足_可以繼續() {
    // C# 版只拆 TargetInvocationException，一般例外的 InnerException 不看。
    assert!(!is_unrecoverable(&os(8).context("換過的訊息")));
}
