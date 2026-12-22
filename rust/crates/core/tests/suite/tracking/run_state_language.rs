//! Tracking/RunStateLanguageTests.cs：顯示狀態（spec §7.1）、系統匣 tooltip（spec §7.4）與略過原因（spec §5.2）的英文。

use iigy_core::discovery::{SkipReason, skip_reason_text_in};
use iigy_core::localization::AppLanguage::{English, TraditionalChinese};
use iigy_core::models::{ConnectionIssue, OverallState, RunState};
use iigy_core::time::DateTimeOffset;
use iigy_core::tracking::{StatusSummary, in_language, map, map_in, tray_tooltip_in};
use iigy_test_support::TAIPEI;

#[test]
fn 英文的顯示狀態() {
    for (status, conclusion, label) in [
        (Some("queued"), None, "Queued"),
        (Some("requested"), None, "Queued"),
        (Some("in_progress"), None, "In progress"),
        (Some("waiting"), None, "Waiting for approval"),
        (Some("completed"), Some("action_required"), "Waiting for approval"),
        (Some("completed"), Some("success"), "Succeeded"),
        (Some("completed"), Some("failure"), "Failed"),
        (Some("completed"), Some("timed_out"), "Failed (timed out)"),
        (Some("completed"), Some("startup_failure"), "Failed (startup failure)"),
        (Some("startup_failure"), None, "Failed (startup failure)"),
        (Some("completed"), Some("cancelled"), "Cancelled"),
        (Some("completed"), Some("skipped"), "Skipped"),
        (Some("completed"), Some("neutral"), "Skipped (neutral)"),
        (Some("completed"), Some("stale"), "Skipped (stale)"),
        (Some("completed"), Some("brand_new"), "Unknown (brand_new)"),
        (Some("brand_new_status"), None, "Unknown (brand_new_status)"),
        (None, None, "Unknown"),
    ] {
        let english = map_in(status, conclusion, English);
        let chinese = map_in(status, conclusion, TraditionalChinese);

        assert_eq!(label, english.label);
        // 語言只影響文字：顯示狀態、判定類別與原字串相同。
        let relabelled = RunState { label: label.into(), ..chinese };
        assert_eq!(relabelled, english);
    }
}

#[test]
fn 同一個狀態可以換成另一種語言() {
    let chinese = map_in(Some("completed"), Some("timed_out"), TraditionalChinese);

    let english = in_language(&chinese, English);

    assert_eq!("Failed (timed out)", english.label);
    assert_eq!(chinese, in_language(&english, TraditionalChinese));
}

#[test]
fn 沒有語言參數的多載用繁體中文跑既有的測試() {
    assert_eq!("失敗（逾時）", map(Some("completed"), Some("timed_out")).label);
}

#[test]
fn 英文的系統匣tooltip() {
    let summary = StatusSummary {
        state: OverallState::Pending,
        pending_count: 2,
        failing_count: 0,
        stale_repo_count: 0,
        issues: ConnectionIssue::NONE,
    };
    let local = DateTimeOffset::new((2026, 10, 24), (10, 7, 33), TAIPEI);

    assert_eq!(
        "IsItGreenYet\n2 in progress · 0 failed · Updated 10:07",
        tray_tooltip_in(&summary, Some(local), None, English)
    );
    let failed = StatusSummary { pending_count: 0, failing_count: 1, ..summary };
    assert_eq!(
        "IsItGreenYet\n0 in progress · 1 failed · Not updated yet\nOffline",
        tray_tooltip_in(&failed, None, Some("Offline"), English)
    );
}

#[test]
fn 英文的略過原因() {
    for (reason, expected) in [
        (SkipReason::Muted, "Muted"),
        (SkipReason::Archived, "Archived"),
        (SkipReason::Disabled, "Disabled"),
        (SkipReason::Fork, "Fork"),
        (SkipReason::Collaborator, "Collaborator repo"),
        (SkipReason::Stale, "No activity for over 90 days"),
        (SkipReason::NoWorkflows, "No workflows, or Actions is disabled (can't tell which)"),
        (SkipReason::AllWorkflowsDisabled, "All workflows are disabled"),
        (SkipReason::None, ""),
    ] {
        assert_eq!(expected, skip_reason_text_in(reason, English));
    }
}
