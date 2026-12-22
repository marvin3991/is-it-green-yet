//! API 回應的形狀（GitHub/Dto/*.cs）。
//!
//! 每個欄位都是 `Option`：缺欄位、null 都是 `None`，由 [`dto_mapper`] 判斷要略過這一筆還是整份回應不採用；
//! 型別不對（例如數字欄位給了字串）則整份回應是 JSON 錯誤。不認得的欄位忽略（spec §4.1 回應容錯）。

pub mod dto_mapper;

use std::fmt;

use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use super::ResponseBody;

/// 宣告一種 JSON 物件。不用 serde 的 derive：它遇到重複的欄位會回錯誤，也接受用陣列代替物件；
/// System.Text.Json 是後面的蓋掉前面的，而且只接受物件。
macro_rules! dto {
    ($(#[$meta:meta])* $name:ident { $($(#[$field_meta:meta])* $field:ident: $type:ty = $json:literal,)* }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, Default)]
        pub struct $name {
            $($(#[$field_meta])* pub $field: Option<$type>,)*
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)]
                #[serde(field_identifier)]
                #[allow(non_camel_case_types)]
                enum Key {
                    $(#[serde(rename = $json)] $field,)*
                    #[serde(other)]
                    Other,
                }

                struct ObjectVisitor;

                impl<'de> Visitor<'de> for ObjectVisitor {
                    type Value = $name;

                    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                        f.write_str("an object")
                    }

                    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<$name, A::Error> {
                        let mut object = $name::default();
                        while let Some(key) = map.next_key()? {
                            match key {
                                $(Key::$field => object.$field = map.next_value()?,)*
                                Key::Other => {
                                    map.next_value::<IgnoredAny>()?;
                                }
                            }
                        }
                        Ok(object)
                    }
                }

                deserializer.deserialize_map(ObjectVisitor)
            }
        }
    };
}

/// 把清單包在物件裡回傳的端點（E3、E4、E5、E8：`{"total_count":…,"workflows":[…]}`；C# 的 `IListEnvelope`）。
/// 列表回 204 或空白內容時當成 0 筆（spec §4.1 回應容錯），而不是 JSON 錯誤。
macro_rules! list_envelope {
    ($($name:ident),*) => {
        $(impl ResponseBody for $name {
            fn empty() -> Option<Self> {
                Some(Self::default())
            }
        })*
    };
}

/// 單一物件：空白內容算錯誤。
macro_rules! single_object {
    ($($name:ident),*) => {
        $(impl ResponseBody for $name {})*
    };
}

list_envelope!(WorkflowsPageDto, RunsPageDto, JobsPageDto);
single_object!(SimpleUserDto, RunDto, RateLimitDto, ReleaseDto);

// ── AccountDtos.cs ────────────────────────────────────────────────

dto! {
    /// Simple User（E1 的回應、repo 的 owner、run 的 actor、PR 的 user）。
    SimpleUserDto {
        id: i64 = "id",
        login: String = "login",
        r#type: String = "type",
    }
}

dto! {
    /// Minimal Repository（run 的 head_repository、PR 的 head.repo）。
    MinimalRepositoryDto {
        id: i64 = "id",
        full_name: String = "full_name",
        html_url: String = "html_url",
    }
}

dto! {
    /// 錯誤回應的內容，只取 message。
    ErrorDto {
        message: String = "message",
    }
}

// ── RepoDto.cs ────────────────────────────────────────────────────

dto! {
    /// E2 `GET /user/repos` 的一個項目，只取 spec §4.2 E2 列出的欄位，加上第二階段 spec §4.1 的 permissions。
    RepoDto {
        id: i64 = "id",
        name: String = "name",
        full_name: String = "full_name",
        owner: SimpleUserDto = "owner",
        private: bool = "private",
        fork: bool = "fork",
        archived: bool = "archived",
        disabled: bool = "disabled",
        /// 可為 null（spec §4.2 E2）。時間一律先收成字串，由 dto_mapper 解析，單一欄位格式錯誤不影響整份回應。
        pushed_at: String = "pushed_at",
        default_branch: String = "default_branch",
        html_url: String = "html_url",
        /// 選填；沒有這個物件時不確定能不能寫（第二階段 spec §4.1）。
        permissions: RepoPermissionsDto = "permissions",
    }
}

dto! {
    /// repo 的 permissions 物件，只取 push（有這個物件時是必填的 boolean，第二階段 spec §4.1）。
    RepoPermissionsDto {
        push: bool = "push",
    }
}

// ── WorkflowDtos.cs ───────────────────────────────────────────────

dto! {
    /// E3 `GET /repos/{owner}/{repo}/actions/workflows`。
    WorkflowsPageDto {
        /// 沒有用到；留著是因為它的型別不對時，C# 版也不採用整份回應。
        #[allow(dead_code)]
        total_count: i32 = "total_count",
        workflows: Vec<Option<WorkflowDto>> = "workflows",
    }
}

dto! {
    WorkflowDto {
        id: i64 = "id",
        name: String = "name",
        path: String = "path",
        state: String = "state",
        html_url: String = "html_url",
    }
}

// ── RunDtos.cs ────────────────────────────────────────────────────

dto! {
    /// E4／E5 `GET …/actions/runs` 的回應。
    RunsPageDto {
        /// 沒有用到；留著是因為它的型別不對時，C# 版也不採用整份回應。
        #[allow(dead_code)]
        total_count: i32 = "total_count",
        workflow_runs: Vec<Option<RunDto>> = "workflow_runs",
    }
}

dto! {
    /// 一筆 workflow run（E4、E5 的項目，E6 的回應），只取 spec §4.2 E4 列出的欄位。
    RunDto {
        id: i64 = "id",
        name: String = "name",
        display_title: String = "display_title",
        run_number: i32 = "run_number",
        run_attempt: i32 = "run_attempt",
        event: String = "event",
        status: String = "status",
        conclusion: String = "conclusion",
        workflow_id: i64 = "workflow_id",
        head_branch: String = "head_branch",
        head_sha: String = "head_sha",
        path: String = "path",
        actor: SimpleUserDto = "actor",
        triggering_actor: SimpleUserDto = "triggering_actor",
        run_started_at: String = "run_started_at",
        created_at: String = "created_at",
        updated_at: String = "updated_at",
        html_url: String = "html_url",
        pull_requests: Vec<Option<RunPullRequestDto>> = "pull_requests",
        /// 必填的 Minimal Repository；不用頂層、非必填的 head_repository_id（spec §4.2 E4）。
        head_repository: MinimalRepositoryDto = "head_repository",
    }
}

dto! {
    /// run 的 pull_requests[] 項目，只取編號。
    RunPullRequestDto {
        number: i32 = "number",
    }
}

// ── PullRequestDtos.cs ────────────────────────────────────────────

dto! {
    /// E7 `GET /repos/{owner}/{repo}/pulls` 的一個項目。
    PullRequestDto {
        number: i32 = "number",
        html_url: String = "html_url",
        head: PullRequestRefDto = "head",
    }
}

dto! {
    PullRequestRefDto {
        r#ref: String = "ref",
        sha: String = "sha",
        /// 文件標必填，保守起見仍當成可為 null（來源 fork 被刪掉時）。
        repo: MinimalRepositoryDto = "repo",
    }
}

// ── JobDtos.cs ────────────────────────────────────────────────────

dto! {
    /// E8 `GET …/actions/runs/{run_id}/jobs` 的一頁。
    JobsPageDto {
        /// 沒有用到；留著是因為它的型別不對時，C# 版也不採用整份回應。
        #[allow(dead_code)]
        total_count: i32 = "total_count",
        jobs: Vec<Option<JobDto>> = "jobs",
    }
}

dto! {
    JobDto {
        id: i64 = "id",
        name: String = "name",
        status: String = "status",
        conclusion: String = "conclusion",
        started_at: String = "started_at",
        completed_at: String = "completed_at",
        html_url: String = "html_url",
    }
}

// ── RateLimitDtos.cs ──────────────────────────────────────────────

dto! {
    /// E10 `GET /rate_limit`。只讀 resources.core（2026-03-10 版已移除頂層的 rate，spec §4.1）。
    RateLimitDto {
        resources: RateLimitResourcesDto = "resources",
    }
}

dto! {
    RateLimitResourcesDto {
        core: RateLimitResourceDto = "core",
    }
}

dto! {
    RateLimitResourceDto {
        limit: i32 = "limit",
        remaining: i32 = "remaining",
        used: i32 = "used",
        /// UTC epoch 秒。
        reset: i64 = "reset",
    }
}

// ── ReleaseDtos.cs ────────────────────────────────────────────────

dto! {
    /// Release（E15），只取檢查新版本用到的兩個欄位。
    ReleaseDto {
        tag_name: String = "tag_name",
        html_url: String = "html_url",
    }
}
