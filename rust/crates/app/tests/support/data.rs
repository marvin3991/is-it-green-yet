//! 參考圖用的固定資料（`tests/data/*.json`），由 C# 版的出圖工具寫出來：同一份快照餵給兩邊，畫面才比得起來。
//!
//! | 名稱 | 內容 |
//! |---|---|
//! | `docs` | 公開的圖用的 11 筆，每一種欄位都有 |
//! | `few` | 3 筆，沒有捲軸 |
//! | `states` | 每一種狀態各一筆 |
//! | `long` | 放不下的標題、repo、workflow 與分支 |
//! | `writes` | `docs` 加上寫入功能與「取消中」 |
//! | `many` | 40 個分支，下拉要捲動 |
//! | `repos` | repo 管理頁的列 |

use std::collections::HashMap;
use std::sync::Arc;

use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::discovery::SkipReason;
use iigy_core::engine::{ActionBlock, CancellingInfo, LoadingProgress, MonitorSnapshot, RepoStatusRow, RunActions};
use iigy_core::filtering::RunRow;
use iigy_core::github::RateLimitSnapshot;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::models::{ConnectionIssue, OverallState, RefreshMode, RepoCategory, RepoInfo, RepoOverride, RunInfo};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::{self, EtaInfo, StatusSummary};
use serde_json::Value;

/// 快照的「最後更新」。
pub fn updated_at() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 29), (1, 22, 49), TimeSpan::from_hours(8))
}

/// 畫面的現在時間：最後更新的 2 秒後。
pub fn now() -> DateTimeOffset {
    updated_at() + TimeSpan::from_secs(2)
}

/// 目前語言的快照。
pub fn snapshot(name: &str) -> MonitorSnapshot {
    let path = format!("{}/tests/data/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
    read(&serde_json::from_str(&text).expect("valid JSON"), localization::current())
}

/// 還沒有任何快照內容的樣子。
pub fn empty() -> MonitorSnapshot {
    MonitorSnapshot {
        rows: Arc::default(),
        summary: StatusSummary {
            state: OverallState::NoData,
            pending_count: 0,
            failing_count: 0,
            stale_repo_count: 0,
            issues: ConnectionIssue::NONE,
        },
        last_updated_utc: None,
        rate_limit: None,
        repos: Arc::default(),
        banner: None,
        loading: LoadingProgress::default(),
        auth: AuthStatus::Ok,
        token_source: TokenSource::GhStored,
        tray_issue_line: None,
        offline: false,
        refresh_mode: RefreshMode::Auto,
        watched_run_ids: Arc::default(),
        eta: Arc::default(),
        completed_durations: Arc::default(),
        pull_request_numbers: Arc::default(),
        repo_list_fetched: true,
        actions: Arc::default(),
        cancelling: Arc::default(),
        writes_enabled: false,
        sequence: 0,
    }
}

fn read(value: &Value, language: AppLanguage) -> MonitorSnapshot {
    let summary = &value["summary"];
    let count = |name: &str| usize::try_from(int(&summary[name])).expect("a count");
    MonitorSnapshot {
        rows: Arc::new(list(&value["rows"]).iter().map(|row| run_row(row, language)).collect()),
        summary: StatusSummary {
            state: named(
                &summary["state"],
                &[OverallState::NoData, OverallState::Failure, OverallState::Pending, OverallState::Success],
            ),
            pending_count: count("pendingCount"),
            failing_count: count("failingCount"),
            stale_repo_count: count("staleRepoCount"),
            issues: ConnectionIssue::NONE,
        },
        last_updated_utc: maybe(&value["lastUpdatedUtc"], time),
        rate_limit: maybe(&value["rateLimit"], |limit| RateLimitSnapshot {
            limit: maybe(&limit["limit"], small),
            remaining: maybe(&limit["remaining"], small),
            used: maybe(&limit["used"], small),
            reset_epoch: None,
            resource: maybe(&limit["resource"], owned),
            server_date: None,
        }),
        repos: Arc::new(list(&value["repos"]).iter().map(repo_row).collect()),
        loading: LoadingProgress {
            completed: small(&value["loading"]["completed"]),
            total: small(&value["loading"]["total"]),
        },
        watched_run_ids: Arc::new(list(&value["watchedRunIds"]).iter().map(int).collect()),
        eta: by_run(&value["eta"], |eta| EtaInfo {
            elapsed: span(&eta["elapsed"]),
            median: maybe(&eta["median"], span),
            remaining: maybe(&eta["remaining"], span),
            overrun: maybe(&eta["overrun"], span),
            progress: maybe(&eta["progress"], |progress| progress.as_f64().expect("a number")),
        }),
        completed_durations: by_run(&value["completedDurations"], span),
        pull_request_numbers: by_run(&value["pullRequestNumbers"], |numbers| list(numbers).iter().map(small).collect()),
        repo_list_fetched: flag(&value["repoListFetched"]),
        actions: by_run(&value["actions"], |actions| RunActions {
            repo_id: int(&actions["repoId"]),
            run_attempt: small(&actions["runAttempt"]),
            rerun_failed_jobs: block(&actions["rerunFailedJobs"]),
            rerun_all: block(&actions["rerunAll"]),
            cancel: block(&actions["cancel"]),
            show_force_cancel: flag(&actions["showForceCancel"]),
            force_cancel: block(&actions["forceCancel"]),
        }),
        cancelling: by_run(&value["cancelling"], |info| CancellingInfo {
            accepted_at_utc: time(&info["acceptedAtUtc"]),
            force_sent: flag(&info["forceSent"]),
        }),
        writes_enabled: flag(&value["writesEnabled"]),
        ..empty()
    }
}

fn run_row(row: &Value, language: AppLanguage) -> RunRow {
    let run = &row["run"];
    let run = RunInfo {
        id: int(&run["id"]),
        repo_id: int(&run["repoId"]),
        workflow_id: int(&run["workflowId"]),
        workflow_name: maybe(&run["workflowName"], owned),
        path: owned(&run["path"]),
        run_number: small(&run["runNumber"]),
        run_attempt: small(&run["runAttempt"]),
        display_title: owned(&run["displayTitle"]),
        event: owned(&run["event"]),
        status: maybe(&run["status"], owned),
        conclusion: maybe(&run["conclusion"], owned),
        head_branch: maybe(&run["headBranch"], owned),
        head_sha: owned(&run["headSha"]),
        head_repo_id: int(&run["headRepoId"]),
        head_repo_full_name: maybe(&run["headRepoFullName"], owned),
        head_repo_html_url: maybe(&run["headRepoHtmlUrl"], owned),
        actor_id: maybe(&run["actorId"], int),
        actor_login: maybe(&run["actorLogin"], owned),
        triggering_actor_login: maybe(&run["triggeringActorLogin"], owned),
        pull_request_numbers: list(&run["pullRequestNumbers"]).iter().map(small).collect(),
        run_started_at: maybe(&run["runStartedAt"], time),
        created_at: time(&run["createdAt"]),
        updated_at: time(&run["updatedAt"]),
        html_url: owned(&run["htmlUrl"]),
    };
    let state = tracking::map_run_in(&run, language);
    RunRow {
        run: Arc::new(run),
        repo: Arc::new(repo(&row["repo"])),
        state,
        workflow_name: owned(&row["workflowName"]),
        is_tracked_failure: flag(&row["isTrackedFailure"]),
    }
}

fn repo_row(row: &Value) -> RepoStatusRow {
    RepoStatusRow {
        repo: Arc::new(repo(&row["repo"])),
        monitored: flag(&row["monitored"]),
        reason: named(&row["reason"], &SkipReason::ALL),
        can_force_include: flag(&row["canForceInclude"]),
        override_: RepoOverride {
            muted: flag(&row["override"]["muted"]),
            force_included: flag(&row["override"]["forceIncluded"]),
        },
        problem_note: maybe(&row["problemNote"], owned),
    }
}

fn repo(repo: &Value) -> RepoInfo {
    RepoInfo {
        id: int(&repo["id"]),
        full_name: owned(&repo["fullName"]),
        name: owned(&repo["name"]),
        owner_id: int(&repo["ownerId"]),
        owner_login: owned(&repo["ownerLogin"]),
        owner_type: owned(&repo["ownerType"]),
        is_private: flag(&repo["isPrivate"]),
        is_fork: flag(&repo["isFork"]),
        is_archived: flag(&repo["isArchived"]),
        is_disabled: flag(&repo["isDisabled"]),
        default_branch: owned(&repo["defaultBranch"]),
        html_url: owned(&repo["htmlUrl"]),
        pushed_at: maybe(&repo["pushedAt"], time),
        category: named(
            &repo["category"],
            &[RepoCategory::Own, RepoCategory::Organization, RepoCategory::Collaborator],
        ),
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
    named(value, &ALL)
}

/// 名稱和 C# 的列舉相同，也和 Rust 的 `Debug` 相同。
fn named<T: Copy + std::fmt::Debug>(value: &Value, all: &[T]) -> T {
    let name = value.as_str().unwrap_or_else(|| panic!("a name: {value}"));
    *all.iter().find(|candidate| format!("{candidate:?}") == name).unwrap_or_else(|| panic!("unknown name {name}"))
}

fn by_run<T>(value: &Value, read: impl Fn(&Value) -> T) -> Arc<HashMap<i64, T>> {
    let entries = value.as_object().expect("an object").iter();
    Arc::new(entries.map(|(run_id, value)| (run_id.parse().expect("a run id"), read(value))).collect())
}

fn maybe<'a, T>(value: &'a Value, read: impl FnOnce(&'a Value) -> T) -> Option<T> {
    (!value.is_null()).then(|| read(value))
}

fn int(value: &Value) -> i64 {
    value.as_i64().unwrap_or_else(|| panic!("an integer: {value}"))
}

fn small(value: &Value) -> i32 {
    int(value).try_into().expect("an i32")
}

fn flag(value: &Value) -> bool {
    value.as_bool().unwrap_or_else(|| panic!("a bool: {value}"))
}

fn owned(value: &Value) -> String {
    value.as_str().unwrap_or_else(|| panic!("a text: {value}")).to_owned()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_else(|| panic!("an array: {value}"))
}

fn time(value: &Value) -> DateTimeOffset {
    DateTimeOffset::parse(&owned(value)).unwrap_or_else(|| panic!("a time: {value}"))
}

/// C# 的 `TimeSpan`：`時:分:秒`。
fn span(value: &Value) -> TimeSpan {
    let text = owned(value);
    let parts: Vec<i64> = text.split(':').map(|part| part.parse().expect("a number")).collect();
    let [hours, minutes, seconds] = parts[..] else { panic!("a time span: {text}") };
    TimeSpan::from_hours(hours) + TimeSpan::from_mins(minutes) + TimeSpan::from_secs(seconds)
}
