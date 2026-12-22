//! 結束程式的唯一入口（AppLifetime.cs）：記住「已經要求結束」，未預期錯誤的處理
//! （[`crate::unhandled_error_reporter`]）據此不再跳任何視窗。
//!
//! 主視窗開始關閉（沒有被取消）就算已經要求結束，關閉途中發生的錯誤只寫記錄；但要等它真的關掉才結束訊息迴圈，
//! 不在「開始關閉」時結束：那時視窗還在關閉中，結束時的清理會碰到它（C# 版 2026-12-13 的錯誤框）。

/// C# 版建構時收一個 `Action shutdown`；這裡改成回傳值：回 `true` 的那一次由 App 結束訊息迴圈。
#[derive(Debug, Default)]
pub struct AppLifetime {
    /// 已經結束過訊息迴圈，或系統自己會結束（Windows 登出、關機）。
    shutdown_called: bool,
    shutdown_requested: bool,
}

impl AppLifetime {
    pub fn new() -> Self {
        Self::default()
    }

    /// 已經決定結束：呼叫過 [`Self::request_shutdown`]、主視窗正在關閉，或 Windows 登出、關機。
    pub fn is_shutdown_requested(&self) -> bool {
        self.shutdown_requested
    }

    /// 要求結束。回 `true` 時 App 要結束訊息迴圈；已經結束過就回 `false`，不再結束一次。
    #[must_use]
    pub fn request_shutdown(&mut self) -> bool {
        self.shutdown_requested = true;
        !std::mem::replace(&mut self.shutdown_called, true)
    }

    /// Windows 登出或關機，而且沒有取消（`WM_ENDSESSION`）：行程自己會結束，這裡只記下來，不再結束訊息迴圈。
    pub fn mark_session_ending(&mut self) {
        self.shutdown_requested = true;
        self.shutdown_called = true;
    }

    /// 主視窗開始關閉。`cancelled`：這次關閉被取消（例如改成收到系統匣），不算要求結束。
    pub fn main_window_closing(&mut self, cancelled: bool) {
        if !cancelled {
            self.shutdown_requested = true;
        }
    }

    /// 主視窗真的關掉了（收到系統匣不算）。回傳值同 [`Self::request_shutdown`]。
    #[must_use]
    pub fn main_window_closed(&mut self) -> bool {
        self.request_shutdown()
    }
}
