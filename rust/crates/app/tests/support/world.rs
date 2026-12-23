//! 假的 GitHub，內容像參考圖的 `docs`：每 11 筆一輪，狀態、觸發方式、分支與時間都一樣。
//! 真的引擎接上它，整個 App 就能在沒有網路、沒有帳號的情況下跑。

use std::collections::BTreeSet;
use std::sync::Arc;

use iigy_core::auth::{ProcessResult, ProcessRunner};
use iigy_core::cancel::Cancel;
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::{BoxFuture, Result};
use iigy_test_support::{FAKE_TOKEN, FakeGitHub, fake_data};

/// 已經登入的 gh，給的是假的 token。
pub struct SignedInGh;

impl ProcessRunner for SignedInGh {
    fn run<'a>(
        &'a self,
        _: &'a str,
        _: &'a [&'a str],
        _: &'a BTreeSet<&'a str>,
        _: TimeSpan,
        _: &'a Cancel,
    ) -> BoxFuture<'a, Result<ProcessResult>> {
        let standard_output = format!("{FAKE_TOKEN}\n");
        let result = ProcessResult { started: true, exit_code: 0, standard_output, timed_out: false };
        Box::pin(std::future::ready(Ok(result)))
    }
}

struct Template {
    title: &'static str,
    workflow: &'static str,
    event: &'static str,
    status: &'static str,
    conclusion: Option<&'static str>,
    branch: &'static str,
    /// 幾分鐘前開始。
    age: i64,
}

const fn completed(
    title: &'static str,
    workflow: &'static str,
    event: &'static str,
    conclusion: &'static str,
    branch: &'static str,
    age: i64,
) -> Template {
    Template { title, workflow, event, status: "completed", conclusion: Some(conclusion), branch, age }
}

const TEMPLATES: [Template; 11] = [
    completed("Fix login flow for SSO users", "CI", "pull_request", "failure", "feature/login", 3),
    Template {
        title: "Update dependencies",
        workflow: "Lint",
        event: "push",
        status: "in_progress",
        conclusion: None,
        branch: "main",
        age: 10,
    },
    Template {
        title: "Deploy to production",
        workflow: "Deploy",
        event: "workflow_dispatch",
        status: "waiting",
        conclusion: None,
        branch: "release/2.0",
        age: 2,
    },
    completed("Nightly build", "Nightly", "schedule", "startup_failure", "main", 90),
    completed("Bump eslint from 9.12.0 to 9.13.0", "Dependabot Updates", "dynamic", "neutral", "main", 1200),
    completed("Add contributor guide", "CI", "pull_request", "success", "patch-1", 30),
    Template {
        title: "Queue test",
        workflow: "CI",
        event: "push",
        status: "queued",
        conclusion: None,
        branch: "main",
        age: 1,
    },
    completed("Release v1.0.0", "Release", "release", "cancelled", "v1.0.0", 2000),
    completed("更新說明文件", "CI", "push", "success", "main", 45),
    completed("Weekly scan", "CodeQL", "schedule", "stale", "main", 2880),
    completed("Old build", "CI", "push", "timed_out", "main", 4320),
];

/// 每個 repo 放幾筆：引擎只看第 1 頁的 30 筆。
const RUNS_PER_REPO: usize = 25;

/// 一共 `runs` 筆，分在好幾個 repo。
pub fn github(time: Arc<dyn TimeProvider>, runs: usize) -> Arc<FakeGitHub> {
    let now = time.utc_now();
    let github = FakeGitHub::new(time);
    for (repo_index, first) in (0..runs).step_by(RUNS_PER_REPO).enumerate() {
        let repo_id = fake_data::REPO_ID + i64::try_from(repo_index).expect("a few repos");
        let name = match repo_index {
            0 => fake_data::REPO_NAME.to_owned(),
            index => format!("octo-org/service-{index:02}"),
        };
        let repo = github.add_repo(fake_data::repo(repo_id, &name, Some(now)));
        for index in first..runs.min(first + RUNS_PER_REPO) {
            let template = &TEMPLATES[index % TEMPLATES.len()];
            let round = i64::try_from(index / TEMPLATES.len()).expect("a small number");
            let number = i32::try_from(index).expect("a small number") + 1;
            let started = now - TimeSpan::from_mins(template.age + round);
            let run =
                fake_data::run(9_000_000 + i64::from(number), number, template.status, template.conclusion, started)
                    .in_repo(repo_id, &name)
                    .title(template.title)
                    .name(Some(template.workflow))
                    .event(template.event)
                    .branch(template.branch)
                    .updated(started + TimeSpan::from_mins(1));
            repo.runs.lock().push(run);
        }
    }
    github
}
