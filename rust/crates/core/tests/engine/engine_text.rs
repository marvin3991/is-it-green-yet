//! EngineTextTests.cs：引擎的畫面文字（橫幅、tooltip 原因、問題標示、操作結果）兩種語言的代表性案例。

use iigy_core::engine::engine_text as text;
use iigy_core::engine::token_identity::TokenIdentity;
use iigy_core::engine::{PollTarget, TargetKind};
use iigy_core::localization::{AppLanguage, database_rebuilt};
use iigy_core::models::{ConnectionIssue, OverallState};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::{StatusSummary, tray_tooltip_in};
use iigy_test_support::FAKE_TOKEN;

const CHINESE: AppLanguage = AppLanguage::TraditionalChinese;
const ENGLISH: AppLanguage = AppLanguage::English;

#[test]
fn 離線與5xx的最後更新() {
    assert_eq!(text::offline(Some("10:07:33"), CHINESE), "離線 · 最後更新 10:07:33");
    assert_eq!(text::offline(Some("10:07:33"), ENGLISH), "Offline · Last updated 10:07:33");
    assert_eq!(text::server_errors(None, CHINESE), "GitHub 回應異常 · 尚未更新");
    assert_eq!(text::server_errors(None, ENGLISH), "GitHub is returning errors · Not updated yet");
}

#[test]
fn 次級限流的次數與持續被限流() {
    assert_eq!(
        text::secondary_limit_without_retry_after(3, false, "10:31", CHINESE),
        "被 GitHub 限流（第 3 次），程式預定 10:31 再試；GitHub 沒有提供恢復時間。"
    );
    assert_eq!(
        text::secondary_limit_without_retry_after(4, true, "10:31", CHINESE),
        "持續被限流（第 4 次），程式預定 10:31 再試；GitHub 沒有提供恢復時間。"
    );
    assert_eq!(
        text::secondary_limit_without_retry_after(3, false, "10:31", ENGLISH),
        "Rate limited by GitHub (backoff level 3). Retrying at 10:31; GitHub didn't say when the limit resets."
    );
    assert_eq!(
        text::secondary_limit_without_retry_after(4, true, "10:31", ENGLISH),
        "Still rate limited (backoff level 4). Retrying at 10:31; GitHub didn't say when the limit resets."
    );
    assert_eq!(text::secondary_limit_with_retry_after("10:31", ENGLISH), "Rate limited by GitHub until 10:31.");
}

#[test]
fn 權限不足與存取被拒() {
    let needs = |permissions, scopes, language| text::forbidden(true, permissions, scopes, None, language);
    assert_eq!(needs(Some("actions=read"), None, CHINESE), "權限不足，需要 actions=read");
    assert_eq!(needs(Some("actions=read"), Some("repo"), ENGLISH), "Insufficient permissions (requires actions=read)");
    assert_eq!(needs(None, Some("repo"), ENGLISH), "Insufficient permissions (requires repo)");
    assert_eq!(needs(Some(" "), None, ENGLISH), "Insufficient permissions");

    let denied = |message| text::forbidden(false, None, None, message, ENGLISH);
    assert_eq!(denied(Some("Resource not accessible")), "Access denied: Resource not accessible");
    assert_eq!(denied(None), "Access denied");
}

#[test]
fn 無法更新的repo數量用單數與複數() {
    assert_eq!(text::stale_repos(1, CHINESE), "1 個 repo 無法更新");
    assert_eq!(text::stale_repos(1, ENGLISH), "1 repo can't be updated");
    assert_eq!(text::stale_repos(2, ENGLISH), "2 repos can't be updated");
}

#[test]
fn 複製失敗log的結果() {
    assert_eq!(text::copied(2, 0, CHINESE), "已複製 2 個失敗 job 的 log");
    assert_eq!(text::copied(1, 1, CHINESE), "已複製 1 個失敗 job 的 log；1 個拿不到");
    assert_eq!(text::copied(1, 0, ENGLISH), "Copied the log of 1 failed job.");
    assert_eq!(text::copied(2, 1, ENGLISH), "Copied the logs of 2 failed jobs. 1 couldn't be fetched.");
    assert_eq!(text::job_header("build", "Failed (timed out)", ENGLISH), "=== build (Failed (timed out)) ===");
}

#[test]
fn 狀態碼與連線失敗() {
    assert_eq!(text::log_unavailable(410, CHINESE), "拿不到這個 job 的 log（狀態碼 410）");
    assert_eq!(text::log_unavailable(0, CHINESE), "拿不到這個 job 的 log（連線失敗）");
    assert_eq!(text::log_unavailable(410, ENGLISH), "Couldn't get this job's log (HTTP 410).");
    assert_eq!(text::log_unavailable(0, ENGLISH), "Couldn't get this job's log (connection failed).");
    assert_eq!(text::connection_failed(401, ENGLISH), "Couldn't verify the token (HTTP 401)");
    assert_eq!(text::repos_unavailable(502, ENGLISH), "Couldn't get the repo list (HTTP 502)");
}

#[test]
fn 檢查連線看得到的repo() {
    assert_eq!(text::visible_repos(12, 3, CHINESE), "看得到 12 個 repo（其中私有 3 個）");
    assert_eq!(text::visible_repos(12, 3, ENGLISH), "12 repos visible (3 private)");
    assert_eq!(text::visible_repos(1, 1, ENGLISH), "1 repo visible (1 private)");
}

#[test]
fn 快取資料庫復原的檔名() {
    assert_eq!(
        database_rebuilt(Some("cache.db.corrupt-20261024100000.bak"), ENGLISH),
        "The cache database couldn't be read, so it was renamed to cache.db.corrupt-20261024100000.bak and rebuilt. \
         Repo mute and force-include settings were lost; set them again in Repo manager."
    );
}

#[test]
fn 快取資料庫重建但沒有留下備份() {
    assert_eq!(
        database_rebuilt(None, CHINESE),
        "快取資料庫無法讀取，已重建，這次沒有留下備份；repo 的靜音與強制納入設定可能已遺失，請到 repo 管理確認。"
    );
    assert_eq!(
        database_rebuilt(None, ENGLISH),
        "The cache database couldn't be read, so it was rebuilt without keeping a backup. \
         Repo mute and force-include settings may have been lost; check them in Repo manager."
    );
}

/// `NotifyIcon.Text` 的上限（同 App 的系統匣）。
const TRAY_TOOLTIP_MAX_LENGTH: usize = 127;

/// 「常見情況」的計數上限：進行中、失敗、無法更新的 repo 都在 2 位數以內。
const TWO_DIGIT_MAX: i32 = 99;

/// 「常見情況」的原因個數上限（含無法更新的 repo）。
const COMMON_MAX_REASONS: usize = 3;

/// 審查回報：英文的系統匣 tooltip 在限流、5xx 與無法更新的 repo 同時出現時超過上限，尾端被截掉（中文放得下）。
/// 常見情況（計數 2 位數以內、原因最多 3 個）兩種語言都要放得下，原因行不必截短。
#[test]
fn 系統匣tooltip在常見情況下放得下() {
    let local = DateTimeOffset::new((2026, 10, 24), (10, 7, 33), TimeSpan::from_hours(8));
    let summary = StatusSummary {
        state: OverallState::Failure,
        failing_count: TWO_DIGIT_MAX as _,
        pending_count: TWO_DIGIT_MAX as _,
        stale_repo_count: TWO_DIGIT_MAX as _,
        issues: ConnectionIssue::NONE,
    };
    for language in [CHINESE, ENGLISH] {
        let rate_limited = text::tray_rate_limited("10:45", language);
        let reasons = [
            text::tray_unauthorized(language),
            &rate_limited,
            text::tray_offline(language),
            text::tray_server_errors(language),
            text::tray_version_error(language),
        ];
        let stale = text::stale_repos(TWO_DIGIT_MAX, language);
        let mut checked = 0;
        for mask in 1..1_usize << reasons.len() {
            let chosen = reasons.iter().enumerate().filter(|(index, _)| mask & (1 << index) != 0);
            let parts: Vec<&str> = chosen.map(|(_, reason)| *reason).chain([stale.as_str()]).collect();
            if parts.len() > COMMON_MAX_REASONS {
                continue;
            }

            let tooltip = tray_tooltip_in(&summary, Some(local), Some(&parts.join(text::SEPARATOR)), language);
            let length = tooltip.encode_utf16().count();
            assert!(length <= TRAY_TOOLTIP_MAX_LENGTH, "{length}：{tooltip}");
            checked += 1;
        }

        // 1 個或 2 個連線原因加上無法更新的 repo：C(5,1) + C(5,2) 種。
        assert_eq!(checked, reasons.len() + reasons.len() * (reasons.len() - 1) / 2);
    }
}

#[test]
fn error_log的除錯文字維持中文() {
    assert!(text::forbidden_burst_log().contains("全域暫停"));
    let target = PollTarget::new(TargetKind::Probe);
    assert!(text::target_error_log(&target, "NetworkError", 0, None).contains("連線失敗"));
}

/// 移植新增：C# 版直接用 `HH:mm` 與 `HH:mm:ss` 格式。
#[test]
fn 橫幅的時間補零到兩位數() {
    let local = DateTimeOffset::new((2026, 10, 24), (9, 7, 3), TimeSpan::from_hours(8));
    assert_eq!(text::short_time(local), "09:07");
    assert_eq!(text::long_time(local), "09:07:03");
}

/// MonitorEngineActionTests.cs：識別的長度是 SHA-256 的特徵，Rust 版不是 SHA-256，不檢查。
#[test]
fn token_identity不含token原文() {
    let identity = TokenIdentity::of(Some(FAKE_TOKEN));

    assert!(identity.is_some());
    assert!(!format!("{identity:?}").contains(FAKE_TOKEN));

    // 同一把 token 每次都是同一個識別、不同的 token 不同。
    assert_eq!(identity, TokenIdentity::of(Some(FAKE_TOKEN)));
    assert_ne!(identity, TokenIdentity::of(Some(&FAKE_TOKEN.replace('0', "1"))));

    // 沒有 token 就沒有識別。
    assert_eq!(TokenIdentity::of(None), None);
    assert_eq!(TokenIdentity::of(Some("")), None);
}
