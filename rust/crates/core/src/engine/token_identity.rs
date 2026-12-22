//! 分辨「是不是同一把 token」用的識別（MonitorEngine.Actions.cs 的 TokenIdentity；第二階段 spec §4.1）。

use std::hash::{BuildHasher, RandomState};
use std::sync::LazyLock;

/// 只拿來比較，不保存 token 原值，也不會從識別還原出 token。
///
/// C# 版用 SHA-256。這裡用標準函式庫的雜湊，鍵在程式啟動時隨機產生：識別只在記憶體裡、只在這次執行比較，
/// 不需要跨程式相同，也就不必為它帶一份加密雜湊的實作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenIdentity(u64);

static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);

impl TokenIdentity {
    /// 沒有 token（`None` 或空字串）時回 `None`。
    pub fn of(token: Option<&str>) -> Option<Self> {
        token.filter(|token| !token.is_empty()).map(|token| Self(KEY.hash_one(token)))
    }
}
