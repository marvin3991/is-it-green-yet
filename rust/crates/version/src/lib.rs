//! 版本字串，App 與命令列共用。
//!
//! 獨立一個 crate：commit 每次都變，放在 `iigy-core` 的話整個工作區都要跟著重編。

/// 版本號接 `+` 與 40 個字元的 commit，同 .NET SDK 寫進 exe 的 InformationalVersion；不知道 commit 時接 `unknown`。
pub const INFORMATIONAL_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("IIGY_COMMIT"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 版本號接加號與commit() {
        const COMMIT_LENGTH: usize = 40;
        let (version, commit) = INFORMATIONAL_VERSION.split_once('+').expect("version+commit");

        assert_eq!(version, env!("CARGO_PKG_VERSION"));
        assert!(
            commit == "unknown"
                || (commit.len() == COMMIT_LENGTH && commit.bytes().all(|byte| byte.is_ascii_hexdigit())),
            "{commit}"
        );
    }
}
