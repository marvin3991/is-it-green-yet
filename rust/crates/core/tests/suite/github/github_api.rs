use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::cancel::Cancel;
use iigy_core::github::{
    ActionsWriter, ApiOutcome, GitHubApi, HttpCacheEntry, RateLimitSnapshot, WriteAction, WriteRejectReason,
};
use iigy_core::http::Method;
use iigy_core::models::{
    AccountInfo, JobInfo, PullRequestInfo, ReleaseInfo, RepoCategory, RepoInfo, RunInfo, WorkflowInfo,
};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::uri::Uri;
use iigy_test_support::{FakeHttp, Reply, fixture};
use parking_lot::Mutex;

use super::{DATE, FakeCacheStore, Setup, TOKEN, cache_entry, json, now, redirect, status};

const API: &str = "https://api.github.com";

const RUNS_URL: &str = "https://api.github.com/repos/octo-org/sample-app/actions/runs?per_page=30";

const SINGLE_RUN_URL: &str = "https://api.github.com/repos/octo-org/sample-app/actions/runs/9002";

const WORKFLOWS_URL: &str = "https://api.github.com/repos/octo-org/sample-app/actions/workflows?per_page=100";

const JOBS_PAGE1: &str =
    "https://api.github.com/repos/octo-org/sample-app/actions/runs/9006/jobs?filter=latest&per_page=100";

const JOBS_PAGE2: &str =
    "https://api.github.com/repositories/2001/actions/runs/9006/jobs?filter=latest&per_page=100&page=2";

const RATE_LIMIT_URL: &str = "https://api.github.com/rate_limit";

const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/marvin3991/is-it-green-yet/releases/latest";

const RELEASE_ETAG: (&str, &str) = ("ETag", "W/\"rel\"");

fn utc(date: (i32, u32, u32), time: (u32, u32, u32)) -> DateTimeOffset {
    DateTimeOffset::new(date, time, TimeSpan::ZERO)
}

fn repo() -> RepoInfo {
    RepoInfo {
        id: 2001,
        full_name: "octo-org/sample-app".to_owned(),
        name: "sample-app".to_owned(),
        owner_id: 3001,
        owner_login: "octo-org".to_owned(),
        owner_type: "Organization".to_owned(),
        is_private: false,
        is_fork: false,
        is_archived: false,
        is_disabled: false,
        default_branch: "main".to_owned(),
        html_url: "https://github.com/octo-org/sample-app".to_owned(),
        pushed_at: None,
        category: RepoCategory::Organization,
    }
}

/// 一筆屬於 [`repo`] 的 run，欄位是最常見的值；測試再寫出不同的欄位。
fn run(id: i64) -> RunInfo {
    RunInfo {
        id,
        repo_id: 2001,
        workflow_id: 161_335,
        workflow_name: Some("CI".to_owned()),
        path: ".github/workflows/ci.yml".to_owned(),
        run_number: 0,
        run_attempt: 1,
        display_title: String::new(),
        event: "push".to_owned(),
        status: Some("completed".to_owned()),
        conclusion: Some("success".to_owned()),
        head_branch: Some("main".to_owned()),
        head_sha: "dcf27ad0c1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6".to_owned(),
        head_repo_id: 2001,
        head_repo_full_name: Some("octo-org/sample-app".to_owned()),
        head_repo_html_url: Some("https://github.com/octo-org/sample-app".to_owned()),
        actor_id: Some(1001),
        actor_login: Some("alice".to_owned()),
        triggering_actor_login: Some("alice".to_owned()),
        pull_request_numbers: vec![],
        run_started_at: None,
        created_at: DateTimeOffset::MIN,
        updated_at: DateTimeOffset::MIN,
        html_url: format!("https://github.com/octo-org/sample-app/actions/runs/{id}"),
    }
}

struct Api {
    api: GitHubApi,
    http: Arc<FakeHttp>,
    cache: Arc<FakeCacheStore>,
    /// 擁有 api.log 的暫存資料夾。
    _setup: Setup,
}

impl Api {
    fn new(http: Arc<FakeHttp>, cache: Arc<FakeCacheStore>) -> Self {
        let setup = Setup::with_cache(http.clone(), cache.clone());
        Self { api: GitHubApi::new(setup.client.clone()), http, cache, _setup: setup }
    }

    /// 依完整網址回應；沒列到的網址直接 panic，讓測試看出送了不該送的請求。
    fn routes<const N: usize>(routes: [(&str, Reply); N]) -> Self {
        Self::routes_with_cache(routes, [])
    }

    fn routes_with_cache<const N: usize, const M: usize>(
        routes: [(&str, Reply); N],
        cache: [HttpCacheEntry; M],
    ) -> Self {
        let routes = routes.map(|(url, reply)| (url.to_owned(), reply));
        let http = FakeHttp::new(move |request| {
            let url = request.url.to_string();
            let route = routes.iter().find(|(known, _)| *known == url);
            Ok(route.unwrap_or_else(|| panic!("沒有預期的請求：{url}")).1.clone())
        });
        Self::new(http, FakeCacheStore::with(cache))
    }

    fn requested_urls(&self) -> Vec<String> {
        self.http.requests().iter().map(|request| request.url.to_string()).collect()
    }
}

fn repo_list_url() -> String {
    GitHubApi::repo_list_url(false, false)
}

fn link_next(url: &str) -> String {
    format!("<{url}>; rel=\"next\"")
}

#[test]
fn 四種repo清單URL() {
    for (collaborator, probe, expected) in [
        (false, false, "/user/repos?affiliation=owner,organization_member&per_page=100"),
        (true, false, "/user/repos?affiliation=collaborator&per_page=100"),
        (false, true, "/user/repos?affiliation=owner,organization_member&sort=pushed&per_page=100"),
        (true, true, "/user/repos?affiliation=collaborator&sort=pushed&per_page=100"),
    ] {
        assert_eq!(expected, GitHubApi::repo_list_url(collaborator, probe));
    }
}

#[tokio::test]
async fn user對應到AccountInfo() {
    let api = Api::routes([(&format!("{API}/user"), json(200, &fixture("user.json"), &[]))]);

    let result = api.api.get_user(TOKEN, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!(Some(AccountInfo { user_id: 1001, login: "alice".to_owned() }), result.value);
    assert_eq!([format!("{API}/user")], *api.requested_urls());
}

#[tokio::test]
async fn user缺必要欄位回ParseError() {
    for body in [r#"{"id":1001}"#, r#"{"login":"alice"}"#, r#"{"id":1001,"login":"  "}"#] {
        let api = Api::routes([(&format!("{API}/user"), json(200, body, &[("ETag", "W/\"u1\"")]))]);

        let result = api.api.get_user(TOKEN, &Cancel::none()).await.unwrap();

        assert_eq!(ApiOutcome::ParseError, result.outcome, "{body}");
        assert_eq!(None, result.value);
        assert_eq!(None, result.cache_entry);
    }
}

#[tokio::test]
async fn repo清單對應到RepoInfo各欄位() {
    let url = repo_list_url();
    let reply = json(200, &fixture("repos-page1.json"), &[("ETag", "W/\"p1\"")]);
    let api = Api::routes([(&format!("{API}{url}"), reply)]);

    let result = api.api.get_repo_page(TOKEN, &url, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    let expected = [
        RepoInfo { pushed_at: Some(utc((2026, 10, 24), (1, 58, 12))), category: RepoCategory::Own, ..repo() },
        RepoInfo {
            id: 2002,
            full_name: "alice/sample-notes".to_owned(),
            name: "sample-notes".to_owned(),
            owner_id: 1001,
            owner_login: "alice".to_owned(),
            owner_type: "User".to_owned(),
            is_private: true,
            is_fork: false,
            is_archived: true,
            is_disabled: false,
            default_branch: "trunk".to_owned(),
            html_url: "https://github.com/alice/sample-notes".to_owned(),
            pushed_at: None,
            category: RepoCategory::Own,
        },
    ];
    assert_eq!(expected, *result.value.unwrap().repos);
    assert_eq!(Some(vec![2001, 2002]), result.cache_entry.unwrap().item_ids);
}

#[tokio::test]
async fn repo清單帶出push權限() {
    // permissions 物件本身是選填，有出現時 push 是必填的 boolean；沒有 permissions 的 repo 是不確定（第二階段 spec §4.1）。
    let url = repo_list_url();
    let body = r#"
        [
          {"id":2001,"name":"sample-app","full_name":"octo-org/sample-app","owner":{"id":3001,"login":"octo-org","type":"Organization"},
           "private":false,"fork":false,"archived":false,"disabled":false,"default_branch":"main","html_url":"https://github.com/octo-org/sample-app",
           "permissions":{"admin":false,"maintain":false,"push":true,"triage":true,"pull":true}},
          {"id":2002,"name":"sample-notes","full_name":"octo-org/sample-notes","owner":{"id":3001,"login":"octo-org","type":"Organization"},
           "private":true,"fork":false,"archived":false,"disabled":false,"default_branch":"main","html_url":"https://github.com/octo-org/sample-notes",
           "permissions":{"admin":false,"maintain":false,"push":false,"triage":false,"pull":true}},
          {"id":2003,"name":"sample-docs","full_name":"octo-org/sample-docs","owner":{"id":3001,"login":"octo-org","type":"Organization"},
           "private":false,"fork":false,"archived":false,"disabled":false,"default_branch":"main","html_url":"https://github.com/octo-org/sample-docs"}
        ]"#;
    let api = Api::routes([(&format!("{API}{url}"), json(200, body, &[("ETag", "W/\"p1\"")]))]);

    let result = api.api.get_repo_page(TOKEN, &url, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    let page = result.value.unwrap();
    assert_eq!([2001, 2002, 2003], *page.repos.iter().map(|repo| repo.id).collect::<Vec<_>>());
    assert_eq!(3, page.can_push.len());
    assert_eq!(Some(true), page.can_push[&2001]);
    assert_eq!(Some(false), page.can_push[&2002]);
    assert_eq!(None, page.can_push[&2003]);
    assert_eq!(Some(vec![2001, 2002, 2003]), result.cache_entry.unwrap().item_ids);
}

#[tokio::test]
async fn 多頁repo清單304時沿用存下的next() {
    let page1 = format!("{API}{}", repo_list_url());
    let page2 = format!("{API}/user/repos?affiliation=owner%2Corganization_member&per_page=100&page=2");
    let second_round = Arc::new(Mutex::new(false));
    let http = {
        let (page1, page2, second_round) = (page1.clone(), page2.clone(), second_round.clone());
        FakeHttp::new(move |request| {
            Ok(if *second_round.lock() {
                // 第二輪：兩頁都沒變，304 不帶 Link。
                status(304, &[])
            } else if request.url.to_string() == page1 {
                let link = format!("{}, <{page2}>; rel=\"last\"", link_next(&page2));
                json(200, &fixture("repos-page1.json"), &[("ETag", "W/\"p1\""), ("Link", &link)])
            } else {
                json(200, &fixture("repos-page2.json"), &[("ETag", "W/\"p2\"")])
            })
        })
    };
    let api = Api::new(http.clone(), FakeCacheStore::with([]));
    let none = Cancel::none();

    // 第一輪：200 回新的快取項（含 next 與 ids），呼叫端存起來。
    let first = api.api.get_repo_page(TOKEN, &repo_list_url(), &none).await.unwrap();
    assert_eq!(ApiOutcome::Ok, first.outcome);
    let first_entry = first.cache_entry.unwrap();
    assert_eq!(Some(page2.as_str()), first_entry.next_url.as_deref());
    api.cache.put(first_entry.clone());
    let second = api.api.get_repo_page(TOKEN, &page2, &none).await.unwrap();
    assert_eq!([2003, 2004], *second.value.unwrap().repos.iter().map(|repo| repo.id).collect::<Vec<_>>());
    let second_entry = second.cache_entry.unwrap();
    assert_eq!(None, second_entry.next_url);
    api.cache.put(second_entry.clone());

    // 第二輪：第 1 頁 304 沒有 Link，用存下的 next 繼續抓第 2 頁。
    *second_round.lock() = true;
    let again = api.api.get_repo_page(TOKEN, &repo_list_url(), &none).await.unwrap();
    assert_eq!(ApiOutcome::NotModified, again.outcome);
    assert_eq!(None, again.value);
    assert_eq!(Some(&first_entry), again.cache_entry.as_ref());
    assert_eq!(Some(vec![2001, 2002]), first_entry.item_ids);
    let next = again.cache_entry.unwrap().next_url.unwrap();
    let again_second = api.api.get_repo_page(TOKEN, &next, &none).await.unwrap();
    assert_eq!(ApiOutcome::NotModified, again_second.outcome);
    assert_eq!(Some(second_entry), again_second.cache_entry);

    let requests = http.requests();
    assert_eq!([&page1, &page2, &page1, &page2].map(String::as_str), *api.requested_urls());
    assert_eq!(None, requests[0].header("If-None-Match"));
    assert_eq!(Some("W/\"p1\""), requests[2].header("If-None-Match"));
    assert_eq!(Some("W/\"p2\""), requests[3].header("If-None-Match"));
}

#[tokio::test]
async fn repo項目缺必要欄位時整頁回ParseError() {
    // 略過一筆會讓它被當成「從清單消失」，所以整頁不採用、也不更新 ETag（spec §5.4 不誤刪）。
    let url = repo_list_url();
    let owner = r#""owner":{"id":3001,"login":"octo-org","type":"Organization"}"#;
    let flags = r#""archived":false,"disabled":false"#;
    let rest = r#""default_branch":"main","html_url":"https://github.com/octo-org/x""#;
    for broken in [
        format!(r#"{{"id":2005,"name":"x",{owner},"private":false,"fork":false,{flags},{rest}}}"#),
        format!(r#"{{"id":2005,"name":"x","full_name":"octo-org/x","private":false,"fork":false,{flags},{rest}}}"#),
        format!(r#"{{"id":2005,"name":"x","full_name":"octo-org/x",{owner},"fork":false,{flags},{rest}}}"#),
        format!(r#"{{"id":2005,"name":"x","full_name":"x",{owner},"private":false,"fork":false,{flags},{rest}}}"#),
        format!(r#"{{"name":"x","full_name":"octo-org/x",{owner},"private":false,"fork":false,{flags},{rest}}}"#),
        format!(
            r#"{{"id":2005,"name":"x","full_name":"octo-org/x",{owner},"private":false,"fork":false,{flags},"html_url":"https://github.com/octo-org/x"}}"#
        ),
        "null".to_owned(),
    ] {
        let page = fixture("repos-page1.json");
        let body = format!("{},{broken}]", page.trim_end().trim_end_matches(']'));
        let api = Api::routes([(&format!("{API}{url}"), json(200, &body, &[("ETag", "W/\"p1\"")]))]);

        let result = api.api.get_repo_page(TOKEN, &url, &Cancel::none()).await.unwrap();

        assert_eq!(ApiOutcome::ParseError, result.outcome, "{broken}");
        assert_eq!(Some("repo 清單有項目缺少必要欄位"), result.message.as_deref());
        assert_eq!(None, result.value);
        assert_eq!(None, result.cache_entry);
    }
}

#[tokio::test]
async fn workflows對應到WorkflowInfo() {
    let api = Api::routes([(WORKFLOWS_URL, json(200, &fixture("workflows.json"), &[("ETag", "W/\"wf\"")]))]);

    let result = api.api.get_workflows(TOKEN, &repo(), &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    let expected = [
        (161_335, "CI", "ci.yml", "active"),
        (161_336, "Release", "release.yml", "disabled_manually"),
        (161_337, "Nightly", "nightly.yml", "disabled_inactivity"),
    ]
    .map(|(id, name, file, state)| WorkflowInfo {
        repo_id: 2001,
        id,
        name: name.to_owned(),
        path: format!(".github/workflows/{file}"),
        state: state.to_owned(),
        html_url: format!("https://github.com/octo-org/sample-app/blob/main/.github/workflows/{file}"),
    });
    assert_eq!(expected, *result.value.unwrap());
    assert_eq!(
        Some(cache_entry(WORKFLOWS_URL, Some("W/\"wf\""), None, Some(&[161_335, 161_336, 161_337]))),
        result.cache_entry
    );
}

#[tokio::test]
async fn workflows缺必要欄位的那一筆略過() {
    let body = r#"
        {"total_count":4,"workflows":[
          {"id":1,"name":"CI","path":".github/workflows/ci.yml","state":"active","html_url":"https://github.com/octo-org/sample-app/blob/main/.github/workflows/ci.yml"},
          {"id":2,"name":"No state","path":".github/workflows/b.yml","html_url":"https://github.com/octo-org/sample-app/blob/main/.github/workflows/b.yml"},
          {"name":"No id","path":".github/workflows/c.yml","state":"active","html_url":"https://github.com/octo-org/sample-app/blob/main/.github/workflows/c.yml"},
          null
        ]}"#;
    let api = Api::routes([(WORKFLOWS_URL, json(200, body, &[]))]);

    let result = api.api.get_workflows(TOKEN, &repo(), &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!([1], *result.value.unwrap().iter().map(|workflow| workflow.id).collect::<Vec<_>>());
    assert_eq!(Some(vec![1]), result.cache_entry.unwrap().item_ids);
}

#[tokio::test]
async fn workflows回204或空body當成0筆() {
    for (code, body) in
        [(204, ""), (200, ""), (200, r#"{"total_count":0}"#), (200, r#"{"total_count":0,"workflows":null}"#)]
    {
        let api = Api::routes([(WORKFLOWS_URL, json(code, body, &[]))]);

        let result = api.api.get_workflows(TOKEN, &repo(), &Cancel::none()).await.unwrap();

        assert_eq!(ApiOutcome::Ok, result.outcome);
        assert_eq!(Some(vec![]), result.value);
        assert_eq!(Some(vec![]), result.cache_entry.unwrap().item_ids);
    }
}

#[tokio::test]
async fn runs對應到RunInfo各欄位() {
    let api = Api::routes([(RUNS_URL, json(200, &fixture("runs.json"), &[("ETag", "W/\"runs\"")]))]);

    let result = api.api.get_runs(TOKEN, &repo(), &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!([RUNS_URL], *api.requested_urls());
    let runs = result.value.unwrap();
    assert_eq!(6, runs.len());
    let entry = result.cache_entry.unwrap();
    assert_eq!(Some(vec![9001, 9002, 9003, 9004, 9005, 9006]), entry.item_ids);
    assert_eq!(Some("W/\"runs\""), entry.etag.as_deref());

    assert_eq!(
        RunInfo {
            run_number: 42,
            display_title: "Fix login button".to_owned(),
            run_started_at: Some(utc((2026, 10, 24), (1, 58, 20))),
            created_at: utc((2026, 10, 24), (1, 58, 15)),
            updated_at: utc((2026, 10, 24), (2, 1, 32)),
            ..run(9001)
        },
        runs[0]
    );

    // name 為 null、display_title 多行（單行化交給 display_formatter）、run_attempt 缺值當 1、帶 PR 編號。
    assert_eq!(
        RunInfo {
            workflow_name: None,
            run_number: 43,
            display_title: "Add dark mode\n\nAlso tidies the settings page".to_owned(),
            event: "pull_request".to_owned(),
            status: Some("in_progress".to_owned()),
            conclusion: None,
            head_branch: Some("feature/dark-mode".to_owned()),
            head_sha: "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d".to_owned(),
            actor_id: Some(1002),
            actor_login: Some("bob".to_owned()),
            triggering_actor_login: Some("bob".to_owned()),
            pull_request_numbers: vec![17],
            run_started_at: Some(utc((2026, 10, 24), (2, 5, 1))),
            created_at: utc((2026, 10, 24), (2, 4, 58)),
            updated_at: utc((2026, 10, 24), (2, 6, 40)),
            ..run(9002)
        },
        runs[1]
    );

    // actor 與 triggering_actor 缺席、head_branch 為 null、還沒開始。
    assert_eq!(
        RunInfo {
            workflow_id: 161_337,
            workflow_name: Some("Nightly".to_owned()),
            path: ".github/workflows/nightly.yml".to_owned(),
            run_number: 7,
            display_title: "Nightly".to_owned(),
            event: "schedule".to_owned(),
            status: Some("queued".to_owned()),
            conclusion: None,
            head_branch: None,
            actor_id: None,
            actor_login: None,
            triggering_actor_login: None,
            created_at: utc((2026, 10, 24), (2, 0, 3)),
            updated_at: utc((2026, 10, 24), (2, 0, 3)),
            ..run(9003)
        },
        runs[2]
    );

    // fork 的 PR：head_repo_id 取 head_repository.id（不是頂層的 head_repository_id），pull_requests 為空。
    assert_eq!(
        RunInfo {
            run_number: 40,
            display_title: "Fix typo in README".to_owned(),
            event: "pull_request".to_owned(),
            conclusion: Some("failure".to_owned()),
            head_branch: Some("patch-1".to_owned()),
            head_sha: "f00dbabe0123456789abcdef0123456789abcdef".to_owned(),
            head_repo_id: 4001,
            head_repo_full_name: Some("fork-user/sample-app".to_owned()),
            head_repo_html_url: Some("https://github.com/fork-user/sample-app".to_owned()),
            actor_id: Some(5001),
            actor_login: Some("fork-user".to_owned()),
            triggering_actor_login: Some("fork-user".to_owned()),
            run_started_at: Some(utc((2026, 10, 23), (23, 10, 0))),
            created_at: utc((2026, 10, 23), (23, 9, 55)),
            updated_at: utc((2026, 10, 23), (23, 14, 12)),
            ..run(9004)
        },
        runs[3]
    );

    // dynamic 事件照原字串保留。
    assert_eq!(
        RunInfo {
            workflow_id: 161_338,
            workflow_name: Some("Dependabot Updates".to_owned()),
            path: "dynamic/dependabot/dependabot-updates".to_owned(),
            run_number: 12,
            display_title: "Dependabot Updates".to_owned(),
            event: "dynamic".to_owned(),
            actor_id: Some(6001),
            actor_login: Some("dependabot[bot]".to_owned()),
            triggering_actor_login: Some("dependabot[bot]".to_owned()),
            run_started_at: Some(utc((2026, 10, 23), (20, 0, 10))),
            created_at: utc((2026, 10, 23), (20, 0, 5)),
            updated_at: utc((2026, 10, 23), (20, 2, 0)),
            ..run(9005)
        },
        runs[4]
    );

    // 重跑的第 2 次 attempt：觸發者是重跑的人。
    assert_eq!(
        RunInfo {
            run_number: 41,
            run_attempt: 2,
            display_title: "Bump version".to_owned(),
            conclusion: Some("failure".to_owned()),
            head_sha: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            triggering_actor_login: Some("bob".to_owned()),
            run_started_at: Some(utc((2026, 10, 24), (1, 40, 0))),
            created_at: utc((2026, 10, 24), (1, 20, 0)),
            updated_at: utc((2026, 10, 24), (1, 45, 10)),
            ..run(9006)
        },
        runs[5]
    );
}

/// 一筆欄位齊全的 run；`change` 指定要拿掉的欄位（`None`），或換成的 JSON。
fn run_json(id: i64, change: Option<(&str, Option<&str>)>) -> String {
    let id_text = id.to_string();
    let html_url = format!("\"https://github.com/octo-org/sample-app/actions/runs/{id}\"");
    let fields = [
        ("id", id_text.as_str()),
        ("name", "\"CI\""),
        ("display_title", "\"Title\""),
        ("run_number", "5"),
        ("run_attempt", "1"),
        ("event", "\"push\""),
        ("status", "\"completed\""),
        ("conclusion", "\"success\""),
        ("workflow_id", "161335"),
        ("head_branch", "\"main\""),
        ("head_sha", "\"dcf27ad0c1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6\""),
        ("path", "\".github/workflows/ci.yml\""),
        ("run_started_at", "\"2026-10-24T01:00:05Z\""),
        ("created_at", "\"2026-10-24T01:00:00Z\""),
        ("updated_at", "\"2026-10-24T01:05:00Z\""),
        ("html_url", html_url.as_str()),
        ("pull_requests", "[]"),
        (
            "head_repository",
            r#"{"id":2001,"full_name":"octo-org/sample-app","html_url":"https://github.com/octo-org/sample-app"}"#,
        ),
    ];
    let parts: Vec<String> = fields
        .into_iter()
        .filter_map(|(name, value)| match change {
            Some((changed, replacement)) if changed == name => replacement.map(|value| (name, value)),
            _ => Some((name, value)),
        })
        .map(|(name, value)| format!("\"{name}\":{value}"))
        .collect();
    format!("{{{}}}", parts.join(","))
}

async fn runs_of(body: &str) -> (Vec<RunInfo>, Vec<i64>) {
    let api = Api::routes([(RUNS_URL, json(200, body, &[]))]);
    let result = api.api.get_runs(TOKEN, &repo(), &Cancel::none()).await.unwrap();
    assert_eq!(ApiOutcome::Ok, result.outcome);
    (result.value.unwrap(), result.cache_entry.unwrap().item_ids.unwrap())
}

#[tokio::test]
async fn runs缺必要欄位的那一筆略過() {
    for missing in [
        "id",
        "workflow_id",
        "run_number",
        "head_sha",
        "event",
        "display_title",
        "path",
        "created_at",
        "updated_at",
        "html_url",
        "head_repository",
    ] {
        let good = run_json(9101, None);
        let broken = run_json(9102, Some((missing, None)));

        let (runs, ids) = runs_of(&format!(r#"{{"total_count":2,"workflow_runs":[{good},{broken}]}}"#)).await;

        assert_eq!([9101], *runs.iter().map(|run| run.id).collect::<Vec<_>>(), "{missing}");
        assert_eq!([9101], *ids);
    }
}

#[tokio::test]
async fn runs的選填欄位格式不對時用預設值() {
    let one = async |field, value| {
        let run = run_json(9101, Some((field, Some(value))));
        let (mut runs, _) = runs_of(&format!(r#"{{"total_count":1,"workflow_runs":[{run}]}}"#)).await;
        assert_eq!(1, runs.len());
        runs.remove(0)
    };

    assert_eq!(None, one("run_started_at", "\"not a time\"").await.run_started_at);
    // run_attempt 從 1 開始；不合理的值和缺值一樣當 1。
    assert_eq!(1, one("run_attempt", "0").await.run_attempt);
    assert!(one("pull_requests", "null").await.pull_request_numbers.is_empty());
}

#[tokio::test]
async fn repo的pushed_at格式不對時當成null() {
    let url = repo_list_url();
    let body = fixture("repos-page1.json").replace("\"2026-10-24T01:58:12Z\"", "\"yesterday\"");
    let api = Api::routes([(&format!("{API}{url}"), json(200, &body, &[]))]);

    let result = api.api.get_repo_page(TOKEN, &url, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!(None, result.value.unwrap().repos[0].pushed_at);
}

#[tokio::test]
async fn 時間一律轉成UTC() {
    let api = Api::routes([(SINGLE_RUN_URL, json(200, &fixture("run-single.json"), &[]))]);

    let run = api.api.get_run(TOKEN, &repo(), 9002, &Cancel::none()).await.unwrap().value.unwrap();

    // run-single.json 的 run_started_at 是 +08:00 的寫法。
    assert_eq!(Some(utc((2026, 10, 24), (2, 5, 1))), run.run_started_at);
    assert_eq!(TimeSpan::ZERO, run.run_started_at.unwrap().offset());
    assert_eq!(TimeSpan::ZERO, run.created_at.offset());
    assert_eq!(TimeSpan::ZERO, run.updated_at.offset());
}

#[tokio::test]
async fn 單筆run對應() {
    let api = Api::routes([(SINGLE_RUN_URL, json(200, &fixture("run-single.json"), &[("ETag", "W/\"r\"")]))]);

    let result = api.api.get_run(TOKEN, &repo(), 9002, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!(
        Some(RunInfo {
            run_number: 43,
            display_title: "Add dark mode".to_owned(),
            event: "pull_request".to_owned(),
            head_branch: Some("feature/dark-mode".to_owned()),
            head_sha: "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d".to_owned(),
            actor_id: Some(1002),
            actor_login: Some("bob".to_owned()),
            triggering_actor_login: Some("bob".to_owned()),
            pull_request_numbers: vec![17],
            run_started_at: Some(utc((2026, 10, 24), (2, 5, 1))),
            created_at: utc((2026, 10, 24), (2, 4, 58)),
            updated_at: utc((2026, 10, 24), (2, 9, 30)),
            ..run(9002)
        }),
        result.value
    );
    assert_eq!(Some(cache_entry(SINGLE_RUN_URL, Some("W/\"r\""), None, None)), result.cache_entry);
}

#[tokio::test]
async fn 單筆run缺必要欄位回ParseError() {
    let url = format!("{API}/repos/octo-org/sample-app/actions/runs/9102");
    let body = run_json(9102, Some(("head_sha", None)));
    let api = Api::routes([(&url, json(200, &body, &[("ETag", "W/\"r\"")]))]);

    let result = api.api.get_run(TOKEN, &repo(), 9102, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::ParseError, result.outcome);
    assert_eq!(None, result.value);
    assert_eq!(None, result.cache_entry);
}

#[tokio::test]
async fn head_sha補抓的URL() {
    const SHA: &str = "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d";
    let url = format!("{API}/repos/octo-org/sample-app/actions/runs?head_sha={SHA}&per_page=30");
    let api = Api::routes([(&url, json(200, &fixture("runs.json"), &[]))]);

    let result = api.api.get_runs_for_sha(TOKEN, &repo(), SHA, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!([url.as_str()], *api.requested_urls());
    assert_eq!(url, result.cache_entry.unwrap().url);
}

#[tokio::test]
async fn 分支名稱含斜線與中文時branch參數正確編碼() {
    for (branch, encoded) in [
        ("main", "main"),
        ("feature/a#1", "feature%2Fa%231"),
        ("release/v1 50%", "release%2Fv1%2050%25"),
        ("功能/登入", "%E5%8A%9F%E8%83%BD%2F%E7%99%BB%E5%85%A5"),
        ("a+b&c=d", "a%2Bb%26c%3Dd"),
        ("fix/100%-done #2 測試", "fix%2F100%25-done%20%232%20%E6%B8%AC%E8%A9%A6"),
    ] {
        let expected =
            format!("{API}/repos/octo-org/sample-app/actions/workflows/161335/runs?branch={encoded}&per_page=5");
        let api = Api::routes([(&expected, json(200, &fixture("runs.json"), &[]))]);
        let repo = RepoInfo { default_branch: branch.to_owned(), ..repo() };

        let result = api.api.get_default_branch_runs(TOKEN, &repo, 161_335, &Cancel::none()).await.unwrap();

        assert_eq!(ApiOutcome::Ok, result.outcome);
        assert_eq!([expected.as_str()], *api.requested_urls());
        assert_eq!(expected, result.cache_entry.unwrap().url);
    }
}

#[tokio::test]
async fn 開啟中PR對應() {
    let url = format!("{API}/repos/octo-org/sample-app/pulls?state=open&per_page=100");
    let api = Api::routes([(&url, json(200, &fixture("pulls.json"), &[("ETag", "W/\"pulls\"")]))]);

    let result = api.api.get_open_pull_requests(TOKEN, &repo(), &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    let expected = [
        (17, Some((2001, "octo-org/sample-app")), "feature/dark-mode", "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d"),
        (18, Some((4001, "fork-user/sample-app")), "patch-1", "f00dbabe0123456789abcdef0123456789abcdef"),
        // 來源 fork 已刪除：head.repo 為 null。
        (19, None, "old-idea", "abcdefabcdefabcdefabcdefabcdefabcdefabcd"),
    ]
    .map(|(number, head_repo, head_ref, head_sha)| PullRequestInfo {
        repo_id: 2001,
        number,
        head_repo_id: head_repo.map(|(id, _)| id),
        head_repo_full_name: head_repo.map(|(_, name)| name.to_owned()),
        head_ref: head_ref.to_owned(),
        head_sha: head_sha.to_owned(),
        html_url: format!("https://github.com/octo-org/sample-app/pull/{number}"),
    });
    assert_eq!(expected, *result.value.unwrap());
    assert_eq!(Some(vec![17, 18, 19]), result.cache_entry.unwrap().item_ids);
}

#[tokio::test]
async fn jobs跟Link抓完兩頁() {
    let link = format!("{}, <{JOBS_PAGE2}>; rel=\"last\"", link_next(JOBS_PAGE2));
    let api = Api::routes_with_cache(
        [
            (JOBS_PAGE1, json(200, &fixture("jobs.json"), &[("Link", &link)])),
            (JOBS_PAGE2, json(200, &fixture("jobs-page2.json"), &[("x-ratelimit-remaining", "4990")])),
        ],
        [
            cache_entry(JOBS_PAGE1, Some("W/\"j1\""), Some(JOBS_PAGE2), Some(&[7001, 7002])),
            cache_entry(JOBS_PAGE2, Some("W/\"j2\""), None, Some(&[7003])),
        ],
    );

    let result = api.api.get_jobs(TOKEN, &repo(), 9006, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!([JOBS_PAGE1, JOBS_PAGE2], *api.requested_urls());
    // 一次性的請求，不帶 If-None-Match（不然 304 時拿不到內容）。
    assert!(api.http.requests().iter().all(|request| request.header("If-None-Match").is_none()));
    let job = |id, name: &str| JobInfo {
        id,
        name: name.to_owned(),
        status: "completed".to_owned(),
        conclusion: Some("success".to_owned()),
        started_at: None,
        completed_at: None,
        html_url: Some(format!("https://github.com/octo-org/sample-app/actions/runs/9006/job/{id}")),
    };
    let expected = [
        JobInfo {
            started_at: Some(utc((2026, 10, 24), (1, 40, 5))),
            completed_at: Some(utc((2026, 10, 24), (1, 42, 0))),
            ..job(7001, "build")
        },
        JobInfo {
            conclusion: Some("failure".to_owned()),
            started_at: Some(utc((2026, 10, 24), (1, 42, 5))),
            completed_at: Some(utc((2026, 10, 24), (1, 45, 0))),
            ..job(7002, "test (ubuntu-latest)")
        },
        JobInfo {
            status: "in_progress".to_owned(),
            conclusion: None,
            started_at: Some(utc((2026, 10, 24), (1, 42, 6))),
            html_url: None,
            ..job(7003, "test (windows-latest)")
        },
    ];
    assert_eq!(expected, *result.value.unwrap());
    assert_eq!(Some(4990), result.rate_limit.unwrap().remaining);
    assert_eq!(None, result.cache_entry);
}

#[tokio::test]
async fn jobs中途失敗時回傳該頁的錯誤() {
    let api = Api::routes([
        (JOBS_PAGE1, json(200, &fixture("jobs.json"), &[("Link", &link_next(JOBS_PAGE2))])),
        (JOBS_PAGE2, json(500, r#"{"message":"Server Error"}"#, &[])),
    ]);

    let result = api.api.get_jobs(TOKEN, &repo(), 9006, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::ServerError, result.outcome);
    assert_eq!(None, result.value);
}

#[tokio::test]
async fn jobs的Link繞回已抓過的頁時停止() {
    let api = Api::routes([
        (JOBS_PAGE1, json(200, &fixture("jobs.json"), &[("Link", &link_next(JOBS_PAGE2))])),
        (JOBS_PAGE2, json(200, &fixture("jobs.json"), &[("Link", &link_next(JOBS_PAGE1))])),
    ]);

    let result = api.api.get_jobs(TOKEN, &repo(), 9006, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!(2, api.http.requests().len());
    // 兩頁內容重複時同一個 job 只留一筆。
    assert_eq!([7001, 7002], *result.value.unwrap().iter().map(|job| job.id).collect::<Vec<_>>());
}

/// 前面的頁帶的 Deprecation 與 301，不因為後面的頁沒有就消失（C# 版沒有測試）。
#[tokio::test]
async fn jobs把各頁的Deprecated與MovedTo合在一起() {
    const MOVED: &str = "https://api.github.com/repositories/2001/actions/runs/9006/jobs";
    let first = json(200, &fixture("jobs.json"), &[("Link", &link_next(JOBS_PAGE2)), ("Deprecation", "@1")]);
    let api = Api::routes([
        (JOBS_PAGE1, redirect(301, MOVED)),
        (MOVED, first),
        (JOBS_PAGE2, json(200, &fixture("jobs-page2.json"), &[])),
    ]);

    let result = api.api.get_jobs(TOKEN, &repo(), 9006, &Cancel::none()).await.unwrap();

    assert_eq!(3, result.value.unwrap().len());
    assert!(result.deprecated);
    assert_eq!(Uri::parse(MOVED), result.moved_to);
}

#[tokio::test]
async fn rate_limit只讀core() {
    let api = Api::routes_with_cache(
        [(RATE_LIMIT_URL, json(200, &fixture("rate-limit.json"), &[("Date", DATE)]))],
        [cache_entry(RATE_LIMIT_URL, Some("W/\"rl\""), None, None)],
    );

    let result = api.api.get_rate_limit(TOKEN, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!(
        Some(RateLimitSnapshot {
            limit: Some(5000),
            remaining: Some(4870),
            used: Some(130),
            reset_epoch: Some(1_792_809_000),
            resource: Some("core".to_owned()),
            server_date: Some(now()),
        }),
        result.value
    );
    // 要的是當下的數字，304 沒有用。
    assert_eq!(None, api.http.requests()[0].header("If-None-Match"));
}

#[tokio::test]
async fn rate_limit沒有core回ParseError() {
    let api = Api::routes([(RATE_LIMIT_URL, json(200, r#"{"resources":{"search":{"limit":30}}}"#, &[]))]);

    let result = api.api.get_rate_limit(TOKEN, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::ParseError, result.outcome);
}

#[tokio::test]
async fn GetLatestRelease對應到ReleaseInfo() {
    const HTML_URL: &str = "https://github.com/marvin3991/is-it-green-yet/releases/tag/v0.3.0";
    let body = format!(r#"{{"tag_name":"v0.3.0","html_url":"{HTML_URL}","name":"不用的欄位"}}"#);
    let api = Api::routes([(LATEST_RELEASE_URL, json(200, &body, &[RELEASE_ETAG]))]);

    let result = api.api.get_latest_release(TOKEN, true, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!(
        Some(ReleaseInfo { tag_name: Some("v0.3.0".to_owned()), html_url: Some(HTML_URL.to_owned()) }),
        result.value
    );
    assert_eq!(Some(cache_entry(LATEST_RELEASE_URL, Some("W/\"rel\""), None, None)), result.cache_entry);
    assert_eq!([LATEST_RELEASE_URL], *api.requested_urls());
}

#[tokio::test]
async fn GetLatestRelease缺tag_name回Ok而TagName是null() {
    // 需求：200 就算檢查完成；tag 解析不了（包括缺少）當成沒有新版，由 update_check_rules 判斷，這裡不能轉成 ParseError。
    let api = Api::routes([(LATEST_RELEASE_URL, json(200, "{}", &[RELEASE_ETAG]))]);

    let result = api.api.get_latest_release(TOKEN, true, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!(Some(ReleaseInfo { tag_name: None, html_url: None }), result.value);
    assert_eq!(Some("W/\"rel\""), result.cache_entry.unwrap().etag.as_deref());
}

#[tokio::test]
async fn GetLatestRelease的JSON壞掉回ParseError不帶快取項() {
    for body in ["{ 壞掉", "null", "", r#"{"tag_name":123}"#] {
        let api = Api::routes([(LATEST_RELEASE_URL, json(200, body, &[RELEASE_ETAG]))]);

        let result = api.api.get_latest_release(TOKEN, true, &Cancel::none()).await.unwrap();

        assert_eq!(ApiOutcome::ParseError, result.outcome, "{body}");
        assert_eq!(None, result.value);
        assert_eq!(None, result.cache_entry);
    }
}

#[tokio::test]
async fn GetLatestRelease的404原樣傳回() {
    let api = Api::routes([(LATEST_RELEASE_URL, json(404, r#"{"message":"Not Found"}"#, &[]))]);

    let result = api.api.get_latest_release(TOKEN, true, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::NotFound, result.outcome);
    assert_eq!(None, result.value);
    assert_eq!(None, result.cache_entry);
}

#[tokio::test]
async fn conditional為false時不帶IfNoneMatch() {
    let api = Api::routes_with_cache(
        [(LATEST_RELEASE_URL, json(200, "{}", &[]))],
        [cache_entry(LATEST_RELEASE_URL, Some("W/\"rel\""), None, None)],
    );

    api.api.get_latest_release(TOKEN, false, &Cancel::none()).await.unwrap();

    assert_eq!(None, api.http.requests()[0].header("If-None-Match"));
    assert!(api.cache.lookups().is_empty());
}

#[tokio::test]
async fn conditional為true時帶存下的ETag() {
    let cached = cache_entry(LATEST_RELEASE_URL, Some("W/\"rel\""), None, None);
    let api = Api::routes_with_cache([(LATEST_RELEASE_URL, status(304, &[]))], [cached.clone()]);

    let result = api.api.get_latest_release(TOKEN, true, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::NotModified, result.outcome);
    assert_eq!(None, result.value);
    assert_eq!(Some(cached), result.cache_entry);
    assert_eq!(Some("W/\"rel\""), api.http.requests()[0].header("If-None-Match"));
}

#[tokio::test]
async fn _304時Value為null並帶原快取項() {
    let cached = cache_entry(RUNS_URL, Some("W/\"runs\""), None, Some(&[9001, 9002]));
    let api = Api::routes_with_cache([(RUNS_URL, status(304, &[]))], [cached.clone()]);

    let result = api.api.get_runs(TOKEN, &repo(), &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::NotModified, result.outcome);
    assert_eq!(None, result.value);
    assert_eq!(Some(cached), result.cache_entry);
    assert_eq!(Some("W/\"runs\""), api.http.requests()[0].header("If-None-Match"));
}

#[tokio::test]
async fn 錯誤結果原樣傳回() {
    let reply = json(404, r#"{"message":"Not Found"}"#, &[("x-ratelimit-remaining", "4321")]);
    let api = Api::routes([(WORKFLOWS_URL, reply)]);

    let result = api.api.get_workflows(TOKEN, &repo(), &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::NotFound, result.outcome);
    assert_eq!(404, result.status_code);
    assert_eq!(Some("Not Found"), result.message.as_deref());
    assert_eq!(Some(4321), result.rate_limit.unwrap().remaining);
    assert_eq!(None, result.value);
    assert_eq!(None, result.cache_entry);
}

#[tokio::test]
async fn _301的MovedTo會傳回呼叫端() {
    const MOVED: &str = "https://api.github.com/repositories/2001/actions/runs?per_page=30";
    let api = Api::routes([(RUNS_URL, redirect(301, MOVED)), (MOVED, json(200, &fixture("runs.json"), &[]))]);

    let result = api.api.get_runs(TOKEN, &repo(), &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::Ok, result.outcome);
    assert_eq!(Uri::parse(MOVED), result.moved_to);
    assert_eq!(RUNS_URL, result.cache_entry.unwrap().url);
}

fn repo_named(full_name: &str) -> RepoInfo {
    RepoInfo { full_name: full_name.to_owned(), ..repo() }
}

#[tokio::test]
async fn repo的full_name格式不對時丟出ArgumentException() {
    for full_name in ["sample-app", "octo-org/", "octo-org/sample-app/extra"] {
        let api = Api::routes([]);

        let result = api.api.get_runs(TOKEN, &repo_named(full_name), &Cancel::none()).await;

        assert!(matches!(result, Err(CoreError::Argument(_))), "{full_name}");
        assert!(api.http.requests().is_empty());
    }
}

/// C# 版用 `ArgumentException.ThrowIfNullOrWhiteSpace` 擋下，沒有測試。
#[tokio::test]
async fn head_sha或預設分支是空白時不送請求() {
    let api = Api::routes([]);
    let no_branch = RepoInfo { default_branch: " ".to_owned(), ..repo() };

    let sha = api.api.get_runs_for_sha(TOKEN, &repo(), " ", &Cancel::none()).await;
    let branch = api.api.get_default_branch_runs(TOKEN, &no_branch, 1, &Cancel::none()).await;

    assert!(matches!(sha, Err(CoreError::Argument(_))));
    assert!(matches!(branch, Err(CoreError::Argument(_))));
    assert!(api.http.requests().is_empty());
}

#[tokio::test]
async fn 四個寫入端點的網址與方法() {
    let suffixes = ["/rerun-failed-jobs", "/rerun", "/cancel", "/force-cancel"];
    for (action, suffix) in WriteAction::ALL.into_iter().zip(suffixes) {
        let expected = format!("{API}/repos/octo-org/sample-app/actions/runs/123456789012{suffix}");
        let api = Api::routes([(&expected, status(202, &[("x-ratelimit-remaining", "4321")]))]);
        let writer: &dyn ActionsWriter = &api.api;

        let result = writer.write(TOKEN, action, &repo(), 123_456_789_012, &Cancel::none()).await.unwrap();

        assert_eq!(ApiOutcome::Ok, result.outcome);
        assert_eq!(Some(4321), result.rate_limit.unwrap().remaining);
        assert_eq!([expected.as_str()], *api.requested_urls());
        assert_eq!(Method::Post, api.http.requests()[0].method);
    }
}

#[tokio::test]
async fn 寫入時full_name格式不對丟ArgumentException而且沒有請求() {
    let names = ["sample-app", "octo-org/", "octo-org/sample-app/extra", "sample-app"];
    for (action, full_name) in WriteAction::ALL.into_iter().zip(names) {
        let api = Api::routes([]);

        let result = api.api.write(TOKEN, action, &repo_named(full_name), 9002, &Cancel::none()).await;

        assert!(matches!(result, Err(CoreError::Argument(_))));
        assert!(api.http.requests().is_empty());
    }
}

#[tokio::test]
async fn 寫入的錯誤結果原樣傳回() {
    let url = format!("{API}/repos/octo-org/sample-app/actions/runs/9002/cancel");
    let reply = json(
        409,
        r#"{"message":"Cannot cancel a workflow run that is completed."}"#,
        &[("x-ratelimit-remaining", "4321")],
    );
    let api = Api::routes([(&url, reply)]);

    let result = api.api.cancel_run(TOKEN, &repo(), 9002, &Cancel::none()).await.unwrap();

    assert_eq!(ApiOutcome::OtherError, result.outcome);
    assert_eq!(Some(WriteRejectReason::Conflict), result.write_rejected);
    assert_eq!(409, result.status_code);
    assert_eq!(Some("Cannot cancel a workflow run that is completed."), result.message.as_deref());
    assert_eq!(Some(4321), result.rate_limit.unwrap().remaining);
    assert!(result.dispatched);
}
