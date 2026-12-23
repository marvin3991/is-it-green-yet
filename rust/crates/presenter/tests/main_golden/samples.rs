//! 把 `MainWindowGolden.cs` 寫的輸入讀回來。

use std::sync::Arc;

use iigy_core::engine::{ActionBlock, RunActions};
use iigy_core::filtering::RunRow;
use iigy_core::localization::AppLanguage;
use iigy_core::models::{RefreshMode, RepoCategory, RepoInfo, RunInfo};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::{self, EtaInfo};
use serde_json::Value;

/// `LogicSamples.Now`。
pub fn now() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO)
}

pub fn int(value: &Value) -> i64 {
    value.as_i64().unwrap_or_else(|| panic!("integer: {value}"))
}

pub fn small(value: &Value) -> i32 {
    int(value).try_into().expect("i32")
}

pub fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("text: {value}"))
}

pub fn flag(value: &Value) -> bool {
    value.as_bool().unwrap_or_else(|| panic!("bool: {value}"))
}

pub fn list(value: &Value) -> &[Value] {
    value.as_array().unwrap_or_else(|| panic!("array: {value}"))
}

pub fn maybe<'a, T>(value: &'a Value, read: impl FnOnce(&'a Value) -> T) -> Option<T> {
    (!value.is_null()).then(|| read(value))
}

pub fn owned(value: &Value) -> String {
    text(value).to_owned()
}

pub fn span(value: &Value) -> TimeSpan {
    TimeSpan::from_ticks(int(value))
}

pub fn language(value: &Value) -> AppLanguage {
    match text(value) {
        "English" => AppLanguage::English,
        "TraditionalChinese" => AppLanguage::TraditionalChinese,
        other => panic!("{other}"),
    }
}

pub fn refresh_mode(value: &Value) -> RefreshMode {
    match text(value) {
        "Auto" => RefreshMode::Auto,
        "Seconds30" => RefreshMode::Seconds30,
        "Minute1" => RefreshMode::Minute1,
        "Minutes5" => RefreshMode::Minutes5,
        "Paused" => RefreshMode::Paused,
        other => panic!("{other}"),
    }
}

/// C# 的 `LogicSamples.Bits`：浮點數以位元比較。
pub fn bits(value: f64) -> String {
    if value.is_nan() { "nan".to_owned() } else { format!("{:016x}", value.to_bits()) }
}

pub fn repos(value: &Value) -> Vec<Arc<RepoInfo>> {
    list(value)
        .iter()
        .map(|repo| {
            Arc::new(RepoInfo {
                id: int(&repo[0]),
                full_name: owned(&repo[1]),
                name: owned(&repo[2]),
                owner_id: 10,
                owner_login: "octo-org".into(),
                owner_type: "Organization".into(),
                is_private: false,
                is_fork: false,
                is_archived: false,
                is_disabled: false,
                default_branch: "main".into(),
                html_url: owned(&repo[4]),
                pushed_at: None,
                category: match text(&repo[3]) {
                    "Own" => RepoCategory::Own,
                    "Organization" => RepoCategory::Organization,
                    "Collaborator" => RepoCategory::Collaborator,
                    other => panic!("{other}"),
                },
            })
        })
        .collect()
}

/// `PresenterSamples.Write(RunRow)`。
pub fn row(value: &Value, repos: &[Arc<RepoInfo>]) -> RunRow {
    let at = |value: &Value| now() + span(value);
    let repo = repos[int(&value[1]) as usize].clone();
    let run = RunInfo {
        id: int(&value[0]),
        repo_id: repo.id,
        workflow_id: 1,
        workflow_name: Some("CI".into()),
        path: ".github/workflows/ci.yml".into(),
        run_number: small(&value[2]),
        run_attempt: small(&value[3]),
        display_title: owned(&value[4]),
        event: owned(&value[5]),
        status: maybe(&value[6], owned),
        conclusion: maybe(&value[7], owned),
        head_branch: maybe(&value[8], owned),
        head_sha: owned(&value[9]),
        head_repo_id: int(&value[10]),
        head_repo_full_name: maybe(&value[11], owned),
        head_repo_html_url: maybe(&value[12], owned),
        actor_id: Some(9),
        actor_login: maybe(&value[13], owned),
        triggering_actor_login: maybe(&value[14], owned),
        pull_request_numbers: Vec::new(),
        run_started_at: maybe(&value[15], at),
        created_at: at(&value[16]),
        updated_at: now(),
        html_url: owned(&value[17]),
    };
    // 快照裡的文字可能是另一種語言（引擎還沒處理完換語言）。
    let state = [AppLanguage::TraditionalChinese, AppLanguage::English]
        .into_iter()
        .map(|language| tracking::map_run_in(&run, language))
        .find(|state| state.label == text(&value[20]))
        .expect("label");
    RunRow { run: Arc::new(run), repo, state, workflow_name: owned(&value[18]), is_tracked_failure: flag(&value[19]) }
}

pub fn eta(value: &Value) -> EtaInfo {
    EtaInfo { elapsed: span(&value[0]), median: maybe(&value[1], span), remaining: None, overrun: None, progress: None }
}

pub fn pull_requests(value: &Value) -> Vec<i32> {
    list(value).iter().map(small).collect()
}

pub fn actions(value: &Value) -> RunActions {
    RunActions {
        repo_id: 1,
        run_attempt: 1,
        rerun_failed_jobs: block(&value[0]),
        rerun_all: block(&value[1]),
        cancel: block(&value[2]),
        show_force_cancel: flag(&value[3]),
        force_cancel: block(&value[4]),
    }
}

fn block(value: &Value) -> ActionBlock {
    const ALL: [ActionBlock; 18] = [
        ActionBlock::None,
        ActionBlock::InFlight,
        ActionBlock::MissingPermission,
        ActionBlock::NotLoggedIn,
        ActionBlock::VersionError,
        ActionBlock::Offline,
        ActionBlock::RateLimitPaused,
        ActionBlock::NotCompleted,
        ActionBlock::Completed,
        ActionBlock::NoRerunnableJobs,
        ActionBlock::NoFailedJobs,
        ActionBlock::AwaitingApproval,
        ActionBlock::RerunPending,
        ActionBlock::WorkflowDisabled,
        ActionBlock::TooOld,
        ActionBlock::RerunLimit,
        ActionBlock::CancelPending,
        ActionBlock::ForceNotYet,
    ];
    ALL.into_iter().find(|block| format!("{block:?}") == text(value)).unwrap_or_else(|| panic!("{value}"))
}
