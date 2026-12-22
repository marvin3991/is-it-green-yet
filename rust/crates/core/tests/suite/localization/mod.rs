//! Localization/*Tests.cs。macOS 的用語、XAML 的檢查與改掉共用語言的測試（`tests/current_language.rs`）不在這裡。
#![allow(non_snake_case)]

mod text_table;
mod write_text;

use iigy_core::engine::{ActionBlock, NotSentReason, WriteOutcome};
use iigy_core::github::{WriteAction, WriteRejectReason};
use iigy_core::localization::AppLanguage;

const LANGUAGES: [AppLanguage; 2] = [AppLanguage::TraditionalChinese, AppLanguage::English];

/// C# 版用 `Enum.GetValues`。Rust 沒有對應，少列一個時由 `match` 的編譯檢查提醒（見 [`all`]）。
macro_rules! all {
    ($name:ident, $type:ident, [$($value:ident),+ $(,)?]) => {
        pub(crate) const $name: [$type; [$($type::$value),+].len()] = [$($type::$value),+];

        const _: fn($type) = |value| match value {
            $($type::$value)|+ => {}
        };
    };
}

all!(WRITE_ACTIONS, WriteAction, [RerunFailedJobs, RerunAll, Cancel, ForceCancel]);

all!(WRITE_OUTCOMES, WriteOutcome, [Accepted, Rejected, NotSent, Uncertain]);

all!(
    WRITE_REJECT_REASONS,
    WriteRejectReason,
    [RateLimited, Unauthorized, InsufficientPermission, Forbidden, NotFound, Conflict, Unprocessable, Moved, Other,]
);

all!(
    NOT_SENT_REASONS,
    NotSentReason,
    [
        WritesDisabled,
        NotLoggedIn,
        VersionError,
        RateLimitPaused,
        Offline,
        MissingPermission,
        Unavailable,
        AttemptChanged,
        InFlight,
        NotFound,
        QueueTimeout,
        ShuttingDown,
        Unexpected,
    ]
);

all!(
    ACTION_BLOCKS,
    ActionBlock,
    [
        None,
        InFlight,
        MissingPermission,
        NotLoggedIn,
        VersionError,
        Offline,
        RateLimitPaused,
        NotCompleted,
        Completed,
        NoRerunnableJobs,
        NoFailedJobs,
        AwaitingApproval,
        RerunPending,
        WorkflowDisabled,
        TooOld,
        RerunLimit,
        CancelPending,
        ForceNotYet,
    ]
);

/// 中日韓文字與全形標點（同 App 的字型說明：這些字落到微軟正黑體）：CJK 符號、擴充 A、基本區、全形與半形。
fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{303F}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{FF00}'..='\u{FFEF}')
}
