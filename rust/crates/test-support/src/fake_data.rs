//! 手寫的假 API 資料（FakeData.cs）：假帳號、假 repo、假 sha，欄位名稱照 GitHub REST 的 snake_case。

use std::sync::Arc;

use iigy_core::time::DateTimeOffset;
use parking_lot::Mutex;
use serde_json::{Value, json};

pub const MY_ID: i64 = 1001;
pub const MY_LOGIN: &str = "alice";

pub const ORG_ID: i64 = 3001;
pub const ORG_LOGIN: &str = "octo-org";

pub const REPO_ID: i64 = 2001;
pub const REPO_NAME: &str = "octo-org/sample-app";

pub const WORKFLOW_ID: i64 = 161335;
pub const WORKFLOW_NAME: &str = "CI";
pub const WORKFLOW_PATH: &str = ".github/workflows/ci.yml";

pub const MAIN_SHA: &str = "dcf27ad0c1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6";
pub const FEATURE_SHA: &str = "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d";

/// 假資料的一個 JSON 物件。複製的是同一個物件（C# 的 `JsonObject` 是參考型別）：加進假 GitHub 之後還可以改，
/// 之後的回應就是改過的內容。
///
/// C# 建立函式的選用參數在這裡是接在後面的方法，例如 `run(9001, 42, "completed", Some("failure"), at).attempt(2)`。
#[derive(Clone, Debug)]
pub struct Item(Arc<Mutex<Value>>);

impl Item {
    pub fn new(value: Value) -> Self {
        assert!(value.is_object(), "fake data must be a JSON object");
        Self(Arc::new(Mutex::new(value)))
    }

    pub fn get(&self, key: &str) -> Value {
        self.0.lock()[key].clone()
    }

    /// 換掉一個欄位（`run["status"] = …`）。
    pub fn set(&self, key: &str, value: impl Into<Value>) {
        self.0.lock()[key] = value.into();
    }

    /// 同 [`Self::set`]，建立時接在後面用。
    pub fn with(self, key: &str, value: impl Into<Value>) -> Self {
        self.set(key, value);
        self
    }

    /// 目前內容的一份複本，用來組回應。
    pub fn to_value(&self) -> Value {
        self.0.lock().clone()
    }

    pub fn id(&self) -> i64 {
        self.get("id").as_i64().expect("id")
    }

    pub(crate) fn text(&self, key: &str) -> Option<String> {
        self.get(key).as_str().map(str::to_owned)
    }

    /// 是不是同一個物件（不是內容相同）；從清單移除某一筆時用。
    pub fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// `yyyy-MM-ddTHH:mm:ssZ`，不足一秒的部分捨去。
pub fn time(value: DateTimeOffset) -> String {
    let at = value.to_utc().civil();
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", at.year, at.month, at.day, at.hour, at.minute, at.second)
}

pub fn user() -> Item {
    user_of(MY_ID, MY_LOGIN)
}

pub fn user_of(id: i64, login: &str) -> Item {
    Item::new(json!({ "login": login, "id": id, "type": "User" }))
}

/// 組織 `octo-org` 的公開 repo；不輸出 `permissions` 物件（要的時候用 [`Item::push`]）。
pub fn repo(id: i64, full_name: &str, pushed_at: Option<DateTimeOffset>) -> Item {
    let (owner, name) = full_name.split_once('/').expect("owner/name");
    Item::new(json!({
        "id": id,
        "name": name,
        "full_name": full_name,
        "owner": { "login": owner, "id": ORG_ID, "type": "Organization" },
        "private": false,
        "visibility": "public",
        "fork": false,
        "archived": false,
        "disabled": false,
        "pushed_at": pushed_at.map(time),
        "default_branch": "main",
        "html_url": format!("https://github.com/{full_name}"),
    }))
}

/// [`repo`] 的選用參數。
impl Item {
    pub fn owner(self, id: i64, owner_type: &str) -> Self {
        {
            let mut value = self.0.lock();
            value["owner"]["id"] = id.into();
            value["owner"]["type"] = owner_type.into();
        }
        self
    }

    pub fn fork(self) -> Self {
        self.with("fork", true)
    }

    pub fn archived(self) -> Self {
        self.with("archived", true)
    }

    pub fn private(self) -> Self {
        self.with("private", true).with("visibility", "private")
    }

    pub fn default_branch(self, branch: &str) -> Self {
        self.with("default_branch", branch)
    }

    /// 輸出 `permissions` 物件（第二階段 spec §4.1）。
    pub fn push(self, can_push: bool) -> Self {
        self.with("permissions", json!({ "admin": false, "push": can_push, "pull": true }))
    }
}

/// 預設 repo 的 active 的 CI workflow。其他欄位用 [`Item::with`] 換掉。
pub fn workflow() -> Item {
    workflow_of(WORKFLOW_ID, WORKFLOW_NAME, WORKFLOW_PATH, REPO_NAME)
}

pub fn workflow_of(id: i64, name: &str, path: &str, repo: &str) -> Item {
    Item::new(json!({
        "id": id,
        "name": name,
        "path": path,
        "state": "active",
        "html_url": format!("https://github.com/{repo}/blob/main/{path}"),
    }))
}

/// 預設 repo 的 main 分支、push 事件、由 alice 觸發的 run；`updated_at` 同 `created_at`。
pub fn run(id: i64, number: i32, status: &str, conclusion: Option<&str>, created: DateTimeOffset) -> Item {
    let created = time(created);
    let actor = json!({ "login": MY_LOGIN, "id": MY_ID, "type": "User" });
    let run = Item::new(json!({
        "id": id,
        "name": WORKFLOW_NAME,
        "display_title": "Fix login button",
        "run_number": number,
        "run_attempt": 1,
        "event": "push",
        "status": status,
        "conclusion": conclusion,
        "workflow_id": WORKFLOW_ID,
        "head_branch": "main",
        "head_sha": MAIN_SHA,
        "path": WORKFLOW_PATH,
        "actor": actor,
        "triggering_actor": actor,
        "run_started_at": created,
        "created_at": created,
        "updated_at": created,
        "html_url": "",
        "pull_requests": [],
        "head_repository": {},
    }));
    run.in_repo(REPO_ID, REPO_NAME)
}

/// [`run`] 的選用參數。
impl Item {
    pub fn updated(self, at: DateTimeOffset) -> Self {
        self.with("updated_at", time(at))
    }

    pub fn branch(self, branch: &str) -> Self {
        self.with("head_branch", branch)
    }

    pub fn sha(self, sha: &str) -> Self {
        self.with("head_sha", sha)
    }

    pub fn event(self, name: &str) -> Self {
        self.with("event", name)
    }

    pub fn workflow_id(self, id: i64) -> Self {
        self.with("workflow_id", id)
    }

    /// run 的 `name`（workflow 名稱）。
    pub fn name(self, name: Option<&str>) -> Self {
        self.with("name", name)
    }

    pub fn actor(self, id: i64, login: &str) -> Self {
        let actor = json!({ "login": login, "id": id, "type": "User" });
        self.with("actor", actor.clone()).with("triggering_actor", actor)
    }

    pub fn attempt(self, attempt: i32) -> Self {
        self.with("run_attempt", attempt)
    }

    pub fn pull_requests(self, numbers: &[i32]) -> Self {
        let pulls: Vec<Value> = numbers.iter().map(|number| json!({ "number": number })).collect();
        self.with("pull_requests", pulls)
    }

    pub fn title(self, title: &str) -> Self {
        self.with("display_title", title)
    }

    /// run 所屬的 repo，同時是它的來源 repo（C# 的 `headRepoId` 與 `repo`）。
    pub fn in_repo(self, head_repo_id: i64, full_name: &str) -> Self {
        let id = self.id();
        self.with("html_url", format!("https://github.com/{full_name}/actions/runs/{id}")).with(
            "head_repository",
            json!({ "id": head_repo_id, "full_name": full_name, "html_url": format!("https://github.com/{full_name}") }),
        )
    }
}

/// 把 run 改成完成狀態（status、conclusion、updated_at）。
pub fn complete(run: &Item, conclusion: &str, updated: DateTimeOffset) {
    run.set("status", "completed");
    run.set("conclusion", conclusion);
    run.set("updated_at", time(updated));
}

pub fn pull(number: i32, head_ref: &str, head_sha: &str) -> Item {
    pull_of(number, head_ref, head_sha, REPO_ID, REPO_NAME)
}

pub fn pull_of(number: i32, head_ref: &str, head_sha: &str, head_repo_id: i64, repo: &str) -> Item {
    Item::new(json!({
        "number": number,
        "html_url": format!("https://github.com/{repo}/pull/{number}"),
        "head": {
            "ref": head_ref,
            "sha": head_sha,
            "repo": { "id": head_repo_id, "full_name": repo, "html_url": format!("https://github.com/{repo}") },
        },
        "user": { "login": MY_LOGIN, "id": MY_ID, "type": "User" },
    }))
}

/// 已完成的 job；還沒完成的另外把 `status` 與 `completed_at` 換掉。
pub fn job(id: i64, name: &str, conclusion: Option<&str>) -> Item {
    Item::new(json!({
        "id": id,
        "name": name,
        "status": "completed",
        "conclusion": conclusion,
        "started_at": "2026-10-24T01:50:00Z",
        "completed_at": "2026-10-24T01:55:00Z",
        "html_url": format!("https://github.com/{REPO_NAME}/actions/runs/9001/job/{id}"),
    }))
}

pub fn log_lines(prefix: &str, count: usize) -> Vec<String> {
    (1..=count).map(|number| format!("{prefix} line {number}")).collect()
}
