//! 測試用：記下目前執行到哪個方法。
//!
//! C# 的測試用呼叫堆疊判斷「引擎執行到某個方法」再注入失敗（`EngineClock.CalledFrom`）。Rust 沒有可靠的對應，
//! 所以在那些方法的開頭寫 `hook_scope!("方法名")`。沒有開 `test-hooks` 時這個巨集不產生任何程式。
//!
//! 只放在**同步**的函式裡：跨 await 的標記會被同一條執行緒上的其他工作看到。

/// 標示「正在這個方法裡」，直到離開目前的區塊。
#[macro_export]
macro_rules! hook_scope {
    ($name:literal) => {
        #[cfg(feature = "test-hooks")]
        let _hook_scope = $crate::hooks::enter($name);
    };
}

#[cfg(feature = "test-hooks")]
mod enabled {
    use std::cell::RefCell;

    thread_local! {
        static SCOPES: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    }

    /// 離開區塊時移除標記；panic 展開堆疊時也會移除。
    pub struct Scope;

    pub fn enter(name: &'static str) -> Scope {
        SCOPES.with(|scopes| scopes.borrow_mut().push(name));
        Scope
    }

    impl Drop for Scope {
        fn drop(&mut self) {
            SCOPES.with(|scopes| scopes.borrow_mut().pop());
        }
    }

    /// 這個執行緒目前是不是在 `name` 裡（含它呼叫的方法）。
    pub fn called_from(name: &str) -> bool {
        SCOPES.with(|scopes| scopes.borrow().contains(&name))
    }
}

#[cfg(feature = "test-hooks")]
pub use enabled::{Scope, called_from, enter};
