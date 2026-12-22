//! 畫面文字的組合（Display/*.cs；spec §8、§10.6、§10.8）。

mod display_formatter;
pub mod pr_number_resolver;
pub mod web_links;

pub use display_formatter::DisplayFormatter;

/// 觸發說明可點的部分（spec §10.6）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerLinkKind {
    None,
    PullRequest,
    Commit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriggerText {
    pub text: String,
    pub link_kind: TriggerLinkKind,
    pub pull_request_number: Option<i32>,
}
