//! WriteTextTests.cs：寫入操作的畫面文字（第二階段 spec §9.1～§9.4、§9.6）。每個列舉值都要有兩種語言的文字。
//!
//! 沒有移植：`不認得的列舉值丟例外`、`期望表涵蓋每個列舉值`。Rust 的 `match` 少列一個值就編譯不過。

use std::collections::HashSet;

use iigy_core::engine::{ActionBlock, NotSentReason, WriteOutcome, WriteResult};
use iigy_core::github::{WriteAction, WriteRejectReason};
use iigy_core::localization::write_text::{self, ConfirmTarget, ResultText};
use iigy_core::localization::{AppLanguage, format, of};
use iigy_core::tuning;

use super::{ACTION_BLOCKS, LANGUAGES, NOT_SENT_REASONS, WRITE_ACTIONS, WRITE_OUTCOMES, WRITE_REJECT_REASONS, is_cjk};

const CHINESE: AppLanguage = AppLanguage::TraditionalChinese;
const ENGLISH: AppLanguage = AppLanguage::English;

/// 權限不足的 403 帶回的 X-Accepted-GitHub-Permissions（假資料）。
const ACCEPTED_PERMISSIONS: &str = "actions=write";

/// 伺服器回應的 message 原文（假資料）。
const SERVER_MESSAGE: &str = "Cannot cancel a workflow run that is completed.";

fn target() -> ConfirmTarget {
    ConfirmTarget {
        repo_full_name: "octo-org/sample-app".to_owned(),
        workflow: "CI".to_owned(),
        run_number: 42,
        attempt: 2,
        branch: Some("main".to_owned()),
    }
}

/// 每種結果用對話框（`true`）還是訊息條（`false`）顯示（第二階段 spec §9.4）；新增結果時要在這裡決定怎麼顯示。
const fn expected_as_dialog(outcome: WriteOutcome) -> bool {
    match outcome {
        WriteOutcome::Accepted | WriteOutcome::NotSent => false,
        WriteOutcome::Rejected | WriteOutcome::Uncertain => true,
    }
}

/// 每個動作是取消類（`true`：危險樣式、「已送出取消」）還是重跑類（`false`：Accent、「已送出重跑」）（第二階段 spec §9.1、§9.4）。
const fn expected_cancel_class(action: WriteAction) -> bool {
    match action {
        WriteAction::RerunFailedJobs | WriteAction::RerunAll => false,
        WriteAction::Cancel | WriteAction::ForceCancel => true,
    }
}

fn blocks() -> impl Iterator<Item = ActionBlock> {
    ACTION_BLOCKS.into_iter().filter(|block| *block != ActionBlock::None)
}

fn shown_not_sent_reasons() -> impl Iterator<Item = NotSentReason> {
    NOT_SENT_REASONS.into_iter().filter(|reason| *reason != NotSentReason::ShuttingDown)
}

fn not_sent(reason: NotSentReason) -> WriteResult {
    WriteResult {
        not_sent: Some(reason),
        block: (reason == NotSentReason::Unavailable).then_some(ActionBlock::Completed),
        ..WriteResult::new(WriteAction::Cancel, WriteOutcome::NotSent)
    }
}

fn rejected(reason: WriteRejectReason) -> WriteResult {
    WriteResult {
        status_code: 403,
        rejected: Some(reason),
        accepted_permissions: Some(ACCEPTED_PERMISSIONS.to_owned()),
        ..WriteResult::new(WriteAction::RerunAll, WriteOutcome::Rejected)
    }
}

fn shown(result: &WriteResult, language: AppLanguage) -> ResultText {
    write_text::result(result, language).expect("shown")
}

fn text_of(result: &WriteResult, language: AppLanguage) -> String {
    shown(result, language).text
}

/// 兩種語言都有文字、不一樣，英文沒有漏翻的中文。
fn assert_both_languages(text: impl Fn(AppLanguage) -> String) {
    let (chinese, english) = (text(CHINESE), text(ENGLISH));

    assert!(!chinese.trim().is_empty());
    assert!(!english.trim().is_empty());
    assert_ne!(chinese, english);
    assert!(!english.contains(is_cjk), "{english}");
}

fn assert_distinct(texts: impl Iterator<Item = String>) {
    let texts: Vec<String> = texts.collect();
    assert_eq!(texts.iter().collect::<HashSet<_>>().len(), texts.len(), "{texts:?}");
}

/// 中文用「」、英文用 "" 引用畫面上的名稱（同 `text_table` 的選單名稱檢查）。
fn quoted(name: &str, language: AppLanguage) -> String {
    match language {
        AppLanguage::English => format!("\"{name}\""),
        AppLanguage::TraditionalChinese => format!("「{name}」"),
    }
}

#[test]
fn 每個ActionBlock都有兩種語言的文字() {
    for block in blocks() {
        assert_both_languages(|language| write_text::block(block, language).into_owned());
    }
}

#[test]
fn 可以用時沒有原因() {
    for language in LANGUAGES {
        assert_eq!(write_text::block(ActionBlock::None, language), "");
    }
}

#[test]
fn 缺少權限的說明含檢查連線() {
    for language in LANGUAGES {
        // 第二階段 spec §4.3：停用的項目提示「到設定頁按『檢查連線』可以重新檢查」；引用的按鈕名稱要和設定頁一致。
        let quoted = quoted(of(language).settings_check_connection, language);

        assert!(write_text::block(ActionBlock::MissingPermission, language).contains(&quoted));
        assert!(text_of(&not_sent(NotSentReason::MissingPermission), language).contains(&quoted));

        // 其他原因不加這句。
        assert!(!write_text::block(ActionBlock::Offline, language).contains(&quoted));
    }
}

#[test]
fn 每個NotSentReason都有文字() {
    for reason in shown_not_sent_reasons() {
        assert_both_languages(|language| text_of(&not_sent(reason), language));
    }
}

#[test]
fn 程式正在結束時不顯示() {
    // 第二階段 spec §9.4：程式正在結束時當成「已取消」，不顯示（同複製 log）。
    for language in LANGUAGES {
        assert_eq!(write_text::result(&not_sent(NotSentReason::ShuttingDown), language), None);
    }
}

#[test]
fn 每個WriteRejectReason都有文字() {
    for reason in WRITE_REJECT_REASONS {
        assert_both_languages(|language| text_of(&rejected(reason), language));
    }
}

#[test]
fn 權限不足時帶出需要的權限() {
    let insufficient = || rejected(WriteRejectReason::InsufficientPermission);
    for language in LANGUAGES {
        let accepted_permissions = Some("actions=write; contents=read".to_owned());
        let with_header = WriteResult { accepted_permissions, ..insufficient() };
        assert!(text_of(&with_header, language).contains("actions=write; contents=read"));

        // 沒有 X-Accepted-GitHub-Permissions 時，寫出四個端點都要的 Actions write（第二階段 spec §3.1）。
        let without_header = WriteResult { accepted_permissions: None, ..insufficient() };
        assert!(text_of(&without_header, language).contains(ACCEPTED_PERMISSIONS));
    }
}

#[test]
fn 被拒與結果不確定用對話框而受理與未送出用訊息條() {
    for outcome in WRITE_OUTCOMES {
        // 代表性的結果：每個欄位都帶值（被拒的原因、未送出的原因），`result` 只讀這個結果用得到的欄位。
        let result = WriteResult {
            status_code: 409,
            rejected: Some(WriteRejectReason::Conflict),
            not_sent: Some(NotSentReason::Offline),
            server_message: Some(SERVER_MESSAGE.to_owned()),
            ..WriteResult::new(WriteAction::Cancel, outcome)
        };
        for language in LANGUAGES {
            let shown = shown(&result, language);
            assert_eq!(shown.as_dialog, expected_as_dialog(outcome), "{outcome:?}");
            assert!(!shown.text.trim().is_empty());
        }

        assert_both_languages(|language| text_of(&result, language));
    }
}

#[test]
fn 未送出只有程式正在結束時不顯示() {
    for reason in NOT_SENT_REASONS {
        for language in LANGUAGES {
            let shown = write_text::result(&not_sent(reason), language);
            assert_eq!(shown.is_none(), reason == NotSentReason::ShuttingDown, "{reason:?}");
        }
    }
}

#[test]
fn 被拒時附上伺服器message原文() {
    let conflict = |message: Option<&str>| WriteResult {
        server_message: message.map(str::to_owned),
        ..rejected(WriteRejectReason::Conflict)
    };
    for language in LANGUAGES {
        let text = of(language);
        let with_message = text_of(&conflict(Some(SERVER_MESSAGE)), language);
        assert!(with_message.contains(SERVER_MESSAGE));
        assert!(with_message.starts_with(text.write_rejected_conflict));

        // 沒有 message 時只有原因的說明，不留下空的「GitHub 的訊息：」。
        assert_eq!(text_of(&conflict(None), language), text.write_rejected_conflict);
        assert_eq!(text_of(&conflict(Some(" ")), language), text.write_rejected_conflict);
    }
}

#[test]
fn 其他被拒附上狀態碼() {
    let result = WriteResult { status_code: 418, ..rejected(WriteRejectReason::Other) };

    assert!(text_of(&result, CHINESE).contains("418"));
    assert!(text_of(&result, ENGLISH).contains("HTTP 418"));
}

#[test]
fn 結果不確定說明可能已經生效() {
    // 第二階段 spec §9.4 的原文。
    assert_eq!(
        text_of(&WriteResult::new(WriteAction::RerunAll, WriteOutcome::Uncertain), CHINESE),
        "沒有收到 GitHub 的回應，可能已經生效。App 會自動確認這筆 run 的狀態。"
    );
}

#[test]
fn 收到5xx的結果不確定寫出狀態碼與伺服器message而且不說沒有回應() {
    // 第二階段 spec §9.4：5xx 有回應，但可能已經生效（§3.3 第 11 列）。
    let uncertain = |status_code, message: Option<&str>| WriteResult {
        status_code,
        server_message: message.map(str::to_owned),
        ..WriteResult::new(WriteAction::RerunAll, WriteOutcome::Uncertain)
    };
    let result = uncertain(502, Some(SERVER_MESSAGE));

    assert_eq!(
        text_of(&result, CHINESE),
        format!(
            "GitHub 回報伺服器錯誤（狀態碼 502），可能已經生效。App 會自動確認這筆 run 的狀態。\n\nGitHub 的訊息：{SERVER_MESSAGE}"
        )
    );
    let english = text_of(&result, ENGLISH);
    assert!(english.contains("HTTP 502"));
    assert!(english.contains(SERVER_MESSAGE));
    assert!(!english.contains(of(ENGLISH).write_uncertain));

    // 沒有 message 時只有說明。
    assert_eq!(
        text_of(&uncertain(503, None), CHINESE),
        "GitHub 回報伺服器錯誤（狀態碼 503），可能已經生效。App 會自動確認這筆 run 的狀態。"
    );
    assert!(shown(&result, CHINESE).as_dialog);
    assert_both_languages(|language| text_of(&result, language));
}

#[test]
fn 受理的訊息分重跑與取消() {
    for action in WRITE_ACTIONS {
        for language in LANGUAGES {
            let text = of(language);
            assert_ne!(text.write_accepted_rerun, text.write_accepted_cancel);
            let expected =
                if expected_cancel_class(action) { text.write_accepted_cancel } else { text.write_accepted_rerun };
            let accepted = WriteResult { status_code: 201, ..WriteResult::new(action, WriteOutcome::Accepted) };
            assert_eq!(text_of(&accepted, language), expected, "{action:?}");
        }
    }
}

#[test]
fn 不能操作時附上原因() {
    let result = WriteResult { block: Some(ActionBlock::CancelPending), ..not_sent(NotSentReason::Unavailable) };
    for language in LANGUAGES {
        let reason = write_text::block(ActionBlock::CancelPending, language);

        assert!(text_of(&result, language).contains(reason.as_ref()));
    }
}

#[test]
fn 確認文字含repo_workflow與run編號() {
    for language in LANGUAGES {
        let confirm = write_text::confirm(WriteAction::RerunFailedJobs, &target(), language);

        assert!(confirm.target.contains("octo-org/sample-app"));
        assert!(confirm.target.contains("CI #42"));

        // 第幾次嘗試與分支（第二階段 spec §9.2）。
        assert!(confirm.target.contains(&format(of(language).confirm_attempt_branch, &["2", "main"])));
    }
}

#[test]
fn 確認文字的寫法() {
    let text = |branch: Option<&str>, language| {
        let target = ConfirmTarget { branch: branch.map(str::to_owned), ..target() };
        write_text::confirm(WriteAction::Cancel, &target, language).target
    };

    assert_eq!(text(Some("main"), CHINESE), "octo-org/sample-app · CI #42\n第 2 次嘗試 · 分支 main");
    assert_eq!(text(Some("main"), ENGLISH), "octo-org/sample-app · CI #42\nAttempt 2 · Branch main");

    // 沒有 head_branch 時只寫第幾次嘗試。
    assert_eq!(text(None, CHINESE), "octo-org/sample-app · CI #42\n第 2 次嘗試");
    assert_eq!(text(Some(" "), ENGLISH), "octo-org/sample-app · CI #42\nAttempt 2");
}

#[test]
fn 取消類用危險樣式而重跑類不是() {
    for action in WRITE_ACTIONS {
        for language in LANGUAGES {
            let confirm = write_text::confirm(action, &target(), language);

            assert_eq!(confirm.danger, expected_cancel_class(action), "{action:?}");
        }
    }
}

#[test]
fn 每個WriteAction都有選單文字與確認文字() {
    for action in WRITE_ACTIONS {
        let confirm = |language| write_text::confirm(action, &target(), language);
        assert_both_languages(|language| write_text::menu_label(action, language).to_owned());
        assert_both_languages(|language| confirm(language).title.to_owned());
        assert_both_languages(|language| confirm(language).body);
        assert_both_languages(|language| confirm(language).confirm_label.to_owned());

        // 左邊的按鈕一律是「不要」（第二階段 spec §9.2）。
        assert_eq!(confirm(CHINESE).cancel_label, "不要");
        assert_eq!(confirm(ENGLISH).cancel_label, of(ENGLISH).confirm_no);
    }
}

#[test]
fn 重跑的說明與停用原因用Tuning的數值() {
    let max_reruns = tuning::MAX_RERUNS.to_string();
    assert!(write_text::confirm(WriteAction::RerunFailedJobs, &target(), CHINESE).body.contains(&max_reruns));
    assert!(write_text::confirm(WriteAction::RerunAll, &target(), ENGLISH).body.contains(&max_reruns));

    assert!(write_text::block(ActionBlock::TooOld, CHINESE).contains(&tuning::RERUN_WINDOW_DAYS.to_string()));
    let minutes = tuning::CANCEL_GRACE_BEFORE_FORCE.total_minutes().to_string();
    assert!(write_text::block(ActionBlock::ForceNotYet, ENGLISH).contains(&minutes));
}

#[test]
fn 每種原因的文字都不同() {
    for language in LANGUAGES {
        assert_distinct(blocks().map(|block| write_text::block(block, language).into_owned()));
        assert_distinct(shown_not_sent_reasons().map(|reason| text_of(&not_sent(reason), language)));
        assert_distinct(WRITE_REJECT_REASONS.into_iter().map(|reason| text_of(&rejected(reason), language)));
        assert_distinct(WRITE_ACTIONS.into_iter().map(|action| write_text::menu_label(action, language).to_owned()));
    }
}

#[test]
fn 送出中與取消中() {
    assert_eq!(write_text::sending(CHINESE), "正在送出…");
    assert_eq!(write_text::sending(ENGLISH), of(ENGLISH).write_sending);

    // 第二階段 spec §9.3 的原文：「取消中」與英文的 Cancelling。
    assert_eq!(write_text::cancelling(CHINESE), "取消中");
    assert_eq!(write_text::cancelling(ENGLISH), "Cancelling");
}
