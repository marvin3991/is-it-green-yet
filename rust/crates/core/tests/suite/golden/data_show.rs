//! 資料型別與 golden 檔的 JSON 互轉（C# 那一邊是 `DataJson.Show`）：record 依宣告的順序寫成陣列。

use std::collections::{HashMap, HashSet};

use iigy_core::data::{PendingRerun, RepoPermissionsUpdate, RepoState, StatusReadResult, StatusSnapshotRow};
use iigy_core::github::HttpCacheEntry;
use iigy_core::models::{
    AccountInfo, PullRequestInfo, RepoCategory, RepoInfo, RepoOverride, RunAttemptRecord, RunInfo, WorkflowInfo,
};
use iigy_core::notifications::NotificationKind;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::{CoreError, Result};
use serde_json::{Value, json};

/// 寫成 JSON。
pub trait Show {
    fn show(&self) -> Value;
}

/// 從 JSON 讀回輸入。
pub trait Load: Sized {
    fn load(value: &Value) -> Self;
}

/// 錯誤寫成種類，同 C# 那一邊的 `ErrorName`。
pub fn show_result<T: Show>(result: &Result<T>) -> Value {
    match result {
        Ok(value) => value.show(),
        Err(error) => {
            let name = match error {
                CoreError::Sqlite(_) => format!("sqlite {}", error.sqlite_code().unwrap_or(-1)),
                CoreError::Argument(_) => "argument".to_owned(),
                CoreError::Data(_) => "data".to_owned(),
                CoreError::InvalidOperation(_) => "invalid operation".to_owned(),
                CoreError::Io(_) => "io".to_owned(),
                other => other.type_name().to_owned(),
            };
            json!({ "error": name })
        }
    }
}

macro_rules! plain {
    ($($type:ty => $load:expr),* $(,)?) => {
        $(
            impl Show for $type {
                fn show(&self) -> Value {
                    json!(self)
                }
            }
            impl Load for $type {
                fn load(value: &Value) -> Self {
                    let load: fn(&Value) -> Option<Self> = $load;
                    load(value).unwrap_or_else(|| panic!("{value}"))
                }
            }
        )*
    };
}

plain! {
    i64 => Value::as_i64,
    i32 => |value| value.as_i64()?.try_into().ok(),
    usize => |value| value.as_i64()?.try_into().ok(),
    bool => Value::as_bool,
    String => |value| value.as_str().map(str::to_owned),
}

/// 欄位依宣告的順序。
macro_rules! record {
    ($type:ident { $($field:ident),* $(,)? }) => {
        impl Show for $type {
            fn show(&self) -> Value {
                Value::Array(vec![$(self.$field.show()),*])
            }
        }
        impl Load for $type {
            fn load(value: &Value) -> Self {
                let mut fields = value.as_array().expect("array").iter();
                let loaded = Self { $($field: Load::load(fields.next().expect("field"))),* };
                assert!(fields.next().is_none(), "{value}");
                loaded
            }
        }
    };
}

record!(AccountInfo { user_id, login });
record!(HttpCacheEntry { url, etag, next_url, item_ids });
record!(PendingRerun { run_id, repo_id, previous_attempt, requested_at, notify });
record!(PullRequestInfo { repo_id, number, head_repo_id, head_repo_full_name, head_ref, head_sha, html_url });
record!(RepoInfo {
    id,
    full_name,
    name,
    owner_id,
    owner_login,
    owner_type,
    is_private,
    is_fork,
    is_archived,
    is_disabled,
    default_branch,
    html_url,
    pushed_at,
    category,
});
record!(RepoOverride { muted, force_included });
record!(RepoPermissionsUpdate { user_id, can_push });
record!(RepoState {
    repo_id,
    workflows_total,
    workflows_active,
    workflows_checked_at,
    skip_reason,
    problem_note,
    last_success_at,
    missing_rounds,
    baseline_t0,
});
record!(RunAttemptRecord { run_id, attempt, status, conclusion, run_started_at, updated_at });
record!(RunInfo {
    id,
    repo_id,
    workflow_id,
    workflow_name,
    path,
    run_number,
    run_attempt,
    display_title,
    event,
    status,
    conclusion,
    head_branch,
    head_sha,
    head_repo_id,
    head_repo_full_name,
    head_repo_html_url,
    actor_id,
    actor_login,
    triggering_actor_login,
    pull_request_numbers,
    run_started_at,
    created_at,
    updated_at,
    html_url,
});
record!(StatusSnapshotRow {
    written_at,
    heartbeat_at,
    stopped_at,
    app_version,
    status_json,
    refresh_started_seq,
    refresh_done_seq,
    refresh_partial,
});
record!(WorkflowInfo { repo_id, id, name, path, state, html_url });

impl Show for () {
    fn show(&self) -> Value {
        Value::Null
    }
}

impl<T: Show> Show for Option<T> {
    fn show(&self) -> Value {
        self.as_ref().map_or(Value::Null, Show::show)
    }
}

impl<T: Load> Load for Option<T> {
    fn load(value: &Value) -> Self {
        (!value.is_null()).then(|| T::load(value))
    }
}

impl<T: Show> Show for Vec<T> {
    fn show(&self) -> Value {
        Value::Array(self.iter().map(Show::show).collect())
    }
}

impl<T: Load> Load for Vec<T> {
    fn load(value: &Value) -> Self {
        value.as_array().unwrap_or_else(|| panic!("{value}")).iter().map(T::load).collect()
    }
}

/// 依鍵排序的 `[鍵, 值]`。
impl<T: Show> Show for HashMap<i64, T> {
    fn show(&self) -> Value {
        let mut pairs: Vec<(&i64, &T)> = self.iter().collect();
        pairs.sort_by_key(|(key, _)| **key);
        Value::Array(pairs.into_iter().map(|(key, value)| json!([key, value.show()])).collect())
    }
}

impl<T: Load> Load for HashMap<i64, T> {
    fn load(value: &Value) -> Self {
        value.as_array().expect("array").iter().map(|pair| (i64::load(&pair[0]), T::load(&pair[1]))).collect()
    }
}

impl Show for HashSet<i64> {
    fn show(&self) -> Value {
        let mut ids: Vec<i64> = self.iter().copied().collect();
        ids.sort();
        json!(ids)
    }
}

impl Load for HashSet<i64> {
    fn load(value: &Value) -> Self {
        Vec::load(value).into_iter().collect()
    }
}

/// 從資料庫讀回的時間都是 UTC。
impl Show for DateTimeOffset {
    fn show(&self) -> Value {
        assert_eq!(self.offset(), TimeSpan::ZERO);
        json!(self.to_utc_round_trip())
    }
}

impl Load for DateTimeOffset {
    fn load(value: &Value) -> Self {
        value.as_str().and_then(Self::parse).unwrap_or_else(|| panic!("{value}"))
    }
}

impl Show for TimeSpan {
    fn show(&self) -> Value {
        json!(self.ticks())
    }
}

impl Load for TimeSpan {
    fn load(value: &Value) -> Self {
        Self::from_ticks(i64::load(value))
    }
}

const CATEGORIES: [RepoCategory; 3] = [RepoCategory::Own, RepoCategory::Organization, RepoCategory::Collaborator];
const KINDS: [NotificationKind; 3] =
    [NotificationKind::TrackedFailure, NotificationKind::MyRunSucceeded, NotificationKind::WatchedRunDone];

impl Show for RepoCategory {
    fn show(&self) -> Value {
        json!(format!("{self:?}"))
    }
}

impl Load for RepoCategory {
    fn load(value: &Value) -> Self {
        CATEGORIES.into_iter().find(|category| category.show() == *value).unwrap_or_else(|| panic!("{value}"))
    }
}

impl Load for NotificationKind {
    fn load(value: &Value) -> Self {
        KINDS.into_iter().find(|kind| kind.name() == value).unwrap_or_else(|| panic!("{value}"))
    }
}

impl Show for StatusReadResult {
    fn show(&self) -> Value {
        json!([format!("{:?}", self.kind), self.row.show()])
    }
}
