//! AppLifetimeTests.cs。C# 版用真的 WPF 視窗引發 Closing／Closed，這裡直接呼叫對應的方法。

use iigy_presenter::app_lifetime::AppLifetime;

#[test]
fn 要求結束兩次_只呼叫一次Shutdown() {
    let mut lifetime = AppLifetime::new();

    assert!(lifetime.request_shutdown());
    assert!(!lifetime.request_shutdown());

    assert!(lifetime.is_shutdown_requested());
}

#[test]
fn 還沒要求結束() {
    assert!(!AppLifetime::new().is_shutdown_requested());
}

#[test]
fn 工作階段結束_算已經要求結束_之後不再自己呼叫Shutdown() {
    let mut lifetime = AppLifetime::new();

    lifetime.mark_session_ending();

    assert!(!lifetime.request_shutdown());
    assert!(lifetime.is_shutdown_requested());
}

#[test]
fn 主視窗真的關掉之後才呼叫Shutdown() {
    // C# 版另外驗證「這時再關一次視窗也不會丟例外」，那是 WPF 的限制，這裡沒有對應。
    let mut lifetime = AppLifetime::new();

    // 開始關閉時沒有回傳值可以用來結束訊息迴圈，只有真的關掉才有。
    lifetime.main_window_closing(false);

    assert!(lifetime.main_window_closed());
    assert!(!lifetime.main_window_closed());
}

#[test]
fn 主視窗開始關閉就算已經要求結束() {
    // 關閉途中（隱藏、摧毀視窗）發生的錯誤也要當成結束途中，只寫記錄，不再跳框。
    let mut lifetime = AppLifetime::new();

    lifetime.main_window_closing(false);

    assert!(lifetime.is_shutdown_requested());
}

#[test]
fn 工作階段結束時系統關掉主視窗_不再自己呼叫Shutdown() {
    let mut lifetime = AppLifetime::new();

    lifetime.mark_session_ending();
    lifetime.main_window_closing(false);

    assert!(!lifetime.main_window_closed());
}

#[test]
fn 關閉被取消_不要求結束() {
    // 主視窗的 ✕ 預設是收到系統匣：關閉被取消、視窗沒有關。
    let mut lifetime = AppLifetime::new();

    lifetime.main_window_closing(true);
    assert!(!lifetime.is_shutdown_requested());

    lifetime.main_window_closing(false);
    assert!(lifetime.main_window_closed());
}
