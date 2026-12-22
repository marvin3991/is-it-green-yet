//! CacheRepositoryTests.cs。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::data::{CacheRepository, PendingRerun, RepoPermissionsUpdate, RepoState, StatusSnapshotRow};
use iigy_core::github::HttpCacheEntry;
use iigy_core::models::{
    AccountInfo, PullRequestInfo, RepoCategory, RepoInfo, RepoOverride, RunAttemptRecord, RunInfo, WorkflowInfo,
};
use iigy_core::notifications::NotificationKind;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::{ManualClock, TAIPEI, TempWorkspace};

use super::support::{at, count, ensure, execute, scalar_integer, scalar_text};

const REPO_ID: i64 = 1001;
const OTHER_REPO_ID: i64 = 2002;
const WORKFLOW_ID: i64 = 501;
const REPO_FULL_NAME: &str = "octo-org/sample-app";
const OTHER_REPO_FULL_NAME: &str = "octo-org/other-app";
const RUNS_URL: &str = "https://api.github.com/repos/octo-org/sample-app/actions/runs?per_page=30";
const MY_USER_ID: i64 = 42;
const OTHER_USER_ID: i64 = 4001;

// ── 共用假資料 ────────────────────────────────────────────────────

fn now() -> DateTimeOffset {
    at((2026, 10, 24), (2, 0, 0))
}

fn taipei(time: (u32, u32, u32)) -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), time, TAIPEI)
}

fn hours(hours: i64) -> TimeSpan {
    TimeSpan::from_hours(hours)
}

fn minutes(minutes: i64) -> TimeSpan {
    TimeSpan::from_mins(minutes)
}

fn seconds(seconds: i64) -> TimeSpan {
    TimeSpan::from_secs(seconds)
}

fn days(days: i64) -> TimeSpan {
    TimeSpan::from_days(days)
}

fn create_repository(workspace: &TempWorkspace) -> CacheRepository {
    create_repository_at(workspace, ManualClock::new(now()))
}

fn create_repository_at(workspace: &TempWorkspace, clock: Arc<ManualClock>) -> CacheRepository {
    ensure(workspace);
    CacheRepository::new(database(workspace), clock)
}

fn database(workspace: &TempWorkspace) -> PathBuf {
    workspace.paths().cache_db_path()
}

fn repo() -> RepoInfo {
    repo_with(REPO_ID, REPO_FULL_NAME)
}

fn other_repo() -> RepoInfo {
    repo_with(OTHER_REPO_ID, OTHER_REPO_FULL_NAME)
}

fn repo_with(id: i64, full_name: &str) -> RepoInfo {
    RepoInfo {
        id,
        full_name: full_name.to_owned(),
        name: full_name.split('/').nth(1).unwrap().to_owned(),
        owner_id: 9001,
        owner_login: "octo-org".to_owned(),
        owner_type: "Organization".to_owned(),
        is_private: true,
        is_fork: false,
        is_archived: false,
        is_disabled: false,
        default_branch: "main".to_owned(),
        html_url: format!("https://github.com/{full_name}"),
        pushed_at: Some(now() - hours(1)),
        category: RepoCategory::Organization,
    }
}

fn run(id: i64) -> RunInfo {
    run_created(id, now() - minutes(10))
}

fn run_created(id: i64, created_at: DateTimeOffset) -> RunInfo {
    RunInfo {
        id,
        repo_id: REPO_ID,
        workflow_id: WORKFLOW_ID,
        workflow_name: Some("CI".to_owned()),
        path: ".github/workflows/ci.yml".to_owned(),
        run_number: (id % 100_000) as i32,
        run_attempt: 1,
        display_title: format!("修正 #{id}"),
        event: "push".to_owned(),
        status: Some("completed".to_owned()),
        conclusion: Some("success".to_owned()),
        head_branch: Some("main".to_owned()),
        head_sha: "dcf27ad0000000000000000000000000000000aa".to_owned(),
        head_repo_id: REPO_ID,
        head_repo_full_name: Some(REPO_FULL_NAME.to_owned()),
        head_repo_html_url: Some(format!("https://github.com/{REPO_FULL_NAME}")),
        actor_id: Some(42),
        actor_login: Some("octocat".to_owned()),
        triggering_actor_login: Some("octocat".to_owned()),
        pull_request_numbers: Vec::new(),
        run_started_at: Some(created_at + seconds(5)),
        created_at,
        updated_at: created_at + minutes(3),
        html_url: format!("https://github.com/{REPO_FULL_NAME}/actions/runs/{id}"),
    }
}

fn run_in(repo_id: i64, id: i64) -> RunInfo {
    RunInfo { repo_id, head_repo_id: repo_id, ..run(id) }
}

fn in_progress(id: i64) -> RunInfo {
    RunInfo { status: Some("in_progress".to_owned()), conclusion: None, ..run(id) }
}

fn cache(url: &str, etag: &str, item_ids: &[i64]) -> HttpCacheEntry {
    HttpCacheEntry {
        url: url.to_owned(),
        etag: Some(etag.to_owned()),
        next_url: None,
        item_ids: Some(item_ids.to_vec()),
    }
}

fn cache_without_ids(url: &str, etag: &str) -> HttpCacheEntry {
    HttpCacheEntry { url: url.to_owned(), etag: Some(etag.to_owned()), next_url: None, item_ids: None }
}

fn permissions(user_id: i64, can_push: &[(i64, Option<bool>)]) -> RepoPermissionsUpdate {
    RepoPermissionsUpdate { user_id, can_push: can_push.iter().copied().collect() }
}

fn workflow(repo_id: i64, id: i64, name: &str, state: &str) -> WorkflowInfo {
    WorkflowInfo {
        repo_id,
        id,
        name: name.to_owned(),
        path: format!(".github/workflows/{id}.yml"),
        state: state.to_owned(),
        html_url: format!("https://github.com/octo-org/actions/workflows/{id}.yml"),
    }
}

fn pull_request(repo_id: i64, number: i32, head_ref: &str) -> PullRequestInfo {
    PullRequestInfo {
        repo_id,
        number,
        head_repo_id: Some(repo_id),
        head_repo_full_name: Some(REPO_FULL_NAME.to_owned()),
        head_ref: head_ref.to_owned(),
        head_sha: "bbb222".to_owned(),
        html_url: format!("https://github.com/octo-org/sample-app/pull/{number}"),
    }
}

fn attempt_of(run: &RunInfo) -> RunAttemptRecord {
    RunAttemptRecord {
        run_id: run.id,
        attempt: run.run_attempt,
        status: run.status.clone(),
        conclusion: run.conclusion.clone(),
        run_started_at: run.run_started_at,
        updated_at: run.updated_at,
    }
}

fn run_ids(repository: &CacheRepository, repo_id: i64) -> Vec<i64> {
    repository.get_runs(repo_id).unwrap().iter().map(|run| run.id).collect()
}

fn attempt_ids(repository: &CacheRepository, repo_id: i64) -> Vec<i64> {
    sorted(repository.get_attempts(repo_id).unwrap().into_keys())
}

fn sorted<T: Ord>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut items: Vec<T> = items.into_iter().collect();
    items.sort();
    items
}

fn etag(repository: &CacheRepository, url: &str) -> Option<String> {
    repository.get(url).unwrap().and_then(|entry| entry.etag)
}

fn is_cached(repository: &CacheRepository, url: &str) -> bool {
    repository.get(url).unwrap().is_some()
}

/// C# 的測試把 NOT NULL 的欄位設成 null 模擬寫到一半失敗；Rust 的型別不允許，改用觸發器在同一個地方失敗。
fn fail_on_insert(workspace: &TempWorkspace, table: &str, condition: &str) {
    execute(
        &database(workspace),
        &format!(
            "CREATE TRIGGER broken_{table} BEFORE INSERT ON {table} WHEN {condition}
             BEGIN SELECT RAISE(ABORT, 'broken'); END;"
        ),
    );
}

// ── 空資料庫 ──────────────────────────────────────────────────────

#[test]
fn 空資料庫的查詢回傳空結果而不是丟例外() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);

    assert_eq!(repository.get_account().unwrap(), None);
    assert!(repository.get_repos().unwrap().is_empty());
    assert!(repository.get_repo_states().unwrap().is_empty());
    assert!(repository.get_overrides().unwrap().is_empty());
    assert!(repository.get_workflows(REPO_ID).unwrap().is_empty());
    assert!(repository.get_runs(REPO_ID).unwrap().is_empty());
    assert!(repository.get_attempts(REPO_ID).unwrap().is_empty());
    assert!(repository.get_duration_samples(REPO_ID, WORKFLOW_ID).unwrap().is_empty());
    assert!(repository.get_pull_requests(REPO_ID).unwrap().is_empty());
    assert!(!repository.pr_seed_checked(REPO_ID, "abc").unwrap());
    assert!(repository.get_watched().unwrap().is_empty());
    assert_eq!(repository.get(RUNS_URL).unwrap(), None);
    assert!(!repository.contains(1, 1, "failure").unwrap());
    assert!(repository.get_repo_permissions(MY_USER_ID).unwrap().is_empty());
    assert!(repository.get_pending_reruns(|_, _| ()).unwrap().is_empty());
    assert_eq!(repository.get_status_snapshot().unwrap(), None);

    // 沒有任何資料時清理也不能出錯
    repository.cleanup(now(), &HashSet::new()).unwrap();
    repository.delete_repo(REPO_ID).unwrap();
    repository.mark_run_gone(1).unwrap();
    repository.delete_pending_rerun(1).unwrap();
}

/// C# 版在建構時丟例外；Rust 版的建構子不回傳 `Result`，第一次使用時才回錯誤。
#[test]
fn 路徑為空白時丟出參數例外() {
    let repository = CacheRepository::new("  ", ManualClock::new(now()));

    assert!(matches!(repository.get_account(), Err(CoreError::Argument(_))));
    assert!(matches!(repository.set_watched(1, true), Err(CoreError::Argument(_))));
}

// ── 每組 Get/Save 往返 ─────────────────────────────────────────────

#[test]
fn 帳號get與save往返且只保留一筆() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);

    repository.save_account(&AccountInfo { user_id: 42, login: "octocat".to_owned() }).unwrap();
    let renamed = AccountInfo { user_id: 43, login: "octocat-renamed".to_owned() };
    repository.save_account(&renamed).unwrap();

    assert_eq!(repository.get_account().unwrap(), Some(renamed));
    assert_eq!(count(&database(&workspace), "account"), 1);
}

#[test]
fn repo清單get與upsert往返() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let collaborator = RepoInfo {
        category: RepoCategory::Collaborator,
        is_fork: true,
        is_archived: true,
        is_disabled: true,
        is_private: false,
        pushed_at: None,
        ..other_repo()
    };

    repository.upsert_repos(&[repo(), collaborator.clone()], &[], None).unwrap();

    let repos: HashMap<i64, RepoInfo> =
        repository.get_repos().unwrap().into_iter().map(|repo| (repo.id, repo)).collect();
    assert_eq!(repos.len(), 2);
    assert_eq!(repos[&REPO_ID], repo());
    assert_eq!(repos[&OTHER_REPO_ID], collaborator);
}

#[test]
fn upsert同一個id會更新名稱且不動監看狀態() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    repository.upsert_repos(&[repo()], &[], None).unwrap();
    let state = RepoState {
        repo_id: REPO_ID,
        workflows_total: Some(3),
        workflows_active: Some(2),
        workflows_checked_at: Some(now()),
        skip_reason: Some("Stale".to_owned()),
        problem_note: Some("Actions 端點回 404".to_owned()),
        last_success_at: Some(now() - minutes(1)),
        missing_rounds: 1,
        baseline_t0: Some(now() - hours(2)),
    };
    repository.save_repo_state(&state).unwrap();

    let renamed = repo_with(REPO_ID, "octo-org/renamed-app");
    repository.upsert_repos(std::slice::from_ref(&renamed), &[], None).unwrap();

    assert_eq!(repository.get_repos().unwrap(), [renamed]);
    assert_eq!(repository.get_repo_states().unwrap()[&REPO_ID], state);
}

#[test]
fn upsert_repos在同一交易寫入快取項() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    const LIST_URL: &str = "/user/repos?affiliation=owner,organization_member&per_page=100";
    let entry = HttpCacheEntry {
        next_url: Some("https://api.github.com/user/repos?page=2".to_owned()),
        ..cache(LIST_URL, "W/\"page1\"", &[REPO_ID, OTHER_REPO_ID])
    };

    repository.upsert_repos(&[repo(), other_repo()], std::slice::from_ref(&entry), None).unwrap();

    assert_eq!(repository.get(LIST_URL).unwrap(), Some(entry));

    // 寫到一半失敗時，repo 與快取項都不能留下
    fail_on_insert(&workspace, "repos", "NEW.repo_id = 3003");
    let newer = cache(LIST_URL, "W/\"page1-new\"", &[3003]);
    let failed = repository.upsert_repos(
        &[repo_with(4004, "octo-org/fourth"), repo_with(3003, "octo-org/broken")],
        &[newer],
        None,
    );
    assert!(matches!(failed, Err(CoreError::Sqlite(_))));
    assert_eq!(repository.get_repos().unwrap().len(), 2);
    assert_eq!(etag(&repository, LIST_URL).as_deref(), Some("W/\"page1\""));

    // 快取項自己失敗時，已經寫進去的 repo 一樣回復
    fail_on_insert(&workspace, "http_cache", "NEW.etag = 'broken'");
    let failed =
        repository.upsert_repos(&[repo_with(4004, "octo-org/fourth")], &[cache(LIST_URL, "broken", &[4004])], None);
    assert!(matches!(failed, Err(CoreError::Sqlite(_))));
    assert_eq!(repository.get_repos().unwrap().len(), 2);
}

#[test]
fn repo狀態get與save往返() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    repository.upsert_repos(&[repo(), other_repo()], &[], None).unwrap();
    let state = RepoState {
        repo_id: REPO_ID,
        workflows_total: Some(4),
        workflows_active: Some(3),
        workflows_checked_at: Some(taipei((10, 0, 0))),
        skip_reason: Some("NoWorkflows".to_owned()),
        problem_note: Some("Actions 端點回 404：可能是 token 對這個 repo 沒有 Actions 權限".to_owned()),
        last_success_at: Some(now() - seconds(30)),
        missing_rounds: 1,
        baseline_t0: Some(now() - hours(3)),
    };

    repository.save_repo_state(&state).unwrap();

    let states = repository.get_repo_states().unwrap();
    assert_eq!(states[&REPO_ID], state);
    assert_eq!(states[&REPO_ID].workflows_checked_at.unwrap().offset(), TimeSpan::ZERO);
    // 沒存過狀態的 repo 回預設值
    assert_eq!(states[&OTHER_REPO_ID], RepoState::empty(OTHER_REPO_ID));

    // 存回空值會清掉
    repository.save_repo_state(&RepoState::empty(REPO_ID)).unwrap();
    assert_eq!(repository.get_repo_states().unwrap()[&REPO_ID], RepoState::empty(REPO_ID));
}

#[test]
fn save_repo_state對不存在的repo不做事() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);

    repository.save_repo_state(&RepoState { workflows_total: Some(1), ..RepoState::empty(REPO_ID) }).unwrap();

    assert!(repository.get_repo_states().unwrap().is_empty());
    assert!(repository.get_repos().unwrap().is_empty());
}

#[test]
fn 靜音與強制納入get與set往返() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);

    repository.set_override(REPO_ID, RepoOverride { muted: true, force_included: false }).unwrap();
    repository.set_override(OTHER_REPO_ID, RepoOverride { muted: false, force_included: true }).unwrap();
    repository.set_override(REPO_ID, RepoOverride { muted: true, force_included: true }).unwrap();

    let overrides = repository.get_overrides().unwrap();
    assert_eq!(overrides.len(), 2);
    assert_eq!(overrides[&REPO_ID], RepoOverride { muted: true, force_included: true });
    assert_eq!(overrides[&OTHER_REPO_ID], RepoOverride { muted: false, force_included: true });
    assert_eq!(
        scalar_text(&database(&workspace), "SELECT updated_at FROM repo_overrides WHERE repo_id = 1001;").as_deref(),
        Some("2026-10-24T02:00:00.0000000+00:00")
    );
}

#[test]
fn workflow清單get與replace往返並移除不在清單的workflow() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    const URL: &str = "https://api.github.com/repos/octo-org/sample-app/actions/workflows?per_page=100";
    let ci = workflow(REPO_ID, WORKFLOW_ID, "CI", "active");
    let nightly = workflow(REPO_ID, 502, "Nightly", "disabled_manually");
    let other = workflow(OTHER_REPO_ID, 777, "Build", "active");
    repository.replace_workflows(OTHER_REPO_ID, std::slice::from_ref(&other), None).unwrap();

    repository
        .replace_workflows(REPO_ID, &[ci.clone(), nightly.clone()], Some(&cache(URL, "\"wf1\"", &[WORKFLOW_ID, 502])))
        .unwrap();
    assert_eq!(repository.get_workflows(REPO_ID).unwrap(), [ci.clone(), nightly]);

    // 補抓狀態不是 API 欄位，更新時保留
    execute(&database(&workspace), "UPDATE workflows SET seed_result = 'kept' WHERE workflow_id = 501;");
    let renamed = WorkflowInfo { name: "CI 主流程".to_owned(), state: "disabled_inactivity".to_owned(), ..ci };
    repository
        .replace_workflows(REPO_ID, std::slice::from_ref(&renamed), Some(&cache(URL, "\"wf2\"", &[WORKFLOW_ID])))
        .unwrap();

    assert_eq!(repository.get_workflows(REPO_ID).unwrap(), [renamed]);
    assert_eq!(etag(&repository, URL).as_deref(), Some("\"wf2\""));
    assert_eq!(repository.get_workflows(OTHER_REPO_ID).unwrap(), [other]);
    assert_eq!(
        scalar_text(&database(&workspace), "SELECT seed_result FROM workflows WHERE workflow_id = 501;").as_deref(),
        Some("kept")
    );

    // 空清單 = 這個 repo 已經沒有 workflow
    repository.replace_workflows(REPO_ID, &[], None).unwrap();
    assert!(repository.get_workflows(REPO_ID).unwrap().is_empty());
}

#[test]
fn run與attempt的get與save往返() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    // 測試各種空值、分支特殊字元、多行標題、跨時區時間與很大的 id
    let tricky = RunInfo {
        workflow_name: None,
        display_title: format!("第一行\n第二行 🚀 {}", "長".repeat(500)),
        event: "dynamic".to_owned(),
        status: Some("in_progress".to_owned()),
        conclusion: None,
        head_branch: Some("feature/中文 #1 %20".to_owned()),
        head_repo_id: 31337,
        head_repo_full_name: None,
        head_repo_html_url: None,
        actor_id: None,
        actor_login: None,
        triggering_actor_login: None,
        pull_request_numbers: vec![12, 7],
        run_started_at: None,
        created_at: taipei((9, 30, 0)),
        updated_at: taipei((9, 31, 0)) + TimeSpan::from_millis(123),
        ..run(9_000_000_000_000_000_001)
    };
    let normal = RunInfo { run_attempt: 2, conclusion: Some("failure".to_owned()), ..run(11) };

    repository.save_runs_page(REPO_ID, &[tricky.clone(), normal.clone()], true, None).unwrap();

    let runs: HashMap<i64, RunInfo> =
        repository.get_runs(REPO_ID).unwrap().into_iter().map(|run| (run.id, run)).collect();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[&tricky.id], RunInfo { pull_request_numbers: vec![7, 12], ..tricky.clone() });
    assert_eq!(runs[&normal.id], normal);
    assert_eq!(runs[&tricky.id].created_at.offset(), TimeSpan::ZERO);

    let attempts = repository.get_attempts(REPO_ID).unwrap();
    assert_eq!(attempts[&tricky.id], [attempt_of(&tricky)]);
    assert_eq!(attempts[&normal.id], [attempt_of(&normal)]);
    assert!(repository.get_runs(OTHER_REPO_ID).unwrap().is_empty());
    assert!(repository.get_attempts(OTHER_REPO_ID).unwrap().is_empty());
}

#[test]
fn 耗時樣本get與add往返且由新到舊() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let add = |run_id, workflow_id, secs, completed_at| {
        repository.add_duration_sample(run_id, 1, REPO_ID, workflow_id, seconds(secs), completed_at).unwrap();
    };

    add(1, WORKFLOW_ID, 100, now() - minutes(30));
    add(2, WORKFLOW_ID, 300, now() - minutes(10));
    add(3, WORKFLOW_ID, 200, now() - minutes(20));
    add(4, 999, 999, now());

    assert_eq!(
        repository.get_duration_samples(REPO_ID, WORKFLOW_ID).unwrap(),
        [seconds(300), seconds(200), seconds(100)]
    );
    assert_eq!(repository.get_duration_samples(REPO_ID, 999).unwrap(), [seconds(999)]);
    assert!(repository.get_duration_samples(OTHER_REPO_ID, WORKFLOW_ID).unwrap().is_empty());
}

#[test]
fn 同一個attempt的耗時樣本重複加入只留一筆() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);

    repository.add_duration_sample(1, 1, REPO_ID, WORKFLOW_ID, seconds(100), now()).unwrap();
    repository.add_duration_sample(1, 1, REPO_ID, WORKFLOW_ID, seconds(120), now()).unwrap();
    repository.add_duration_sample(1, 2, REPO_ID, WORKFLOW_ID, seconds(90), now() + minutes(5)).unwrap();

    assert_eq!(repository.get_duration_samples(REPO_ID, WORKFLOW_ID).unwrap(), [seconds(90), seconds(120)]);
}

#[test]
fn pr清單get與replace往返() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    const URL: &str = "https://api.github.com/repos/octo-org/sample-app/pulls?state=open&per_page=100";
    let from_fork =
        PullRequestInfo { head_repo_id: None, head_repo_full_name: None, ..pull_request(REPO_ID, 8, "patch-1") };
    let same_repo = pull_request(REPO_ID, 3, "feature/中文");
    let other = pull_request(OTHER_REPO_ID, 1, "fix");
    repository.replace_pull_requests(OTHER_REPO_ID, std::slice::from_ref(&other), None).unwrap();

    repository
        .replace_pull_requests(
            REPO_ID,
            &[from_fork.clone(), same_repo.clone()],
            Some(&cache(URL, "\"pr1\"", &[80, 30])),
        )
        .unwrap();
    assert_eq!(repository.get_pull_requests(REPO_ID).unwrap(), [same_repo, from_fork.clone()]);

    // 每次 E7 回 200 時整批替換：關掉的 PR 會消失
    repository
        .replace_pull_requests(REPO_ID, std::slice::from_ref(&from_fork), Some(&cache(URL, "\"pr2\"", &[80])))
        .unwrap();
    assert_eq!(repository.get_pull_requests(REPO_ID).unwrap(), [from_fork]);
    assert_eq!(etag(&repository, URL).as_deref(), Some("\"pr2\""));
    assert_eq!(repository.get_pull_requests(OTHER_REPO_ID).unwrap(), [other]);
}

#[test]
fn pr分支補抓紀錄往返() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);

    repository.mark_pr_seed_checked(REPO_ID, "aaa111", now()).unwrap();
    repository.mark_pr_seed_checked(REPO_ID, "aaa111", now() + minutes(1)).unwrap();

    assert!(repository.pr_seed_checked(REPO_ID, "aaa111").unwrap());
    assert!(!repository.pr_seed_checked(REPO_ID, "bbb222").unwrap());
    assert!(!repository.pr_seed_checked(OTHER_REPO_ID, "aaa111").unwrap());
    assert_eq!(count(&database(&workspace), "pr_seed"), 1);
    assert!(matches!(repository.pr_seed_checked(REPO_ID, " "), Err(CoreError::Argument(_))));
    assert!(matches!(repository.mark_pr_seed_checked(REPO_ID, "", now()), Err(CoreError::Argument(_))));
}

#[test]
fn 完成時通知我的標記get與set往返() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);

    repository.set_watched(10, true).unwrap();
    repository.set_watched(11, true).unwrap();
    repository.set_watched(10, true).unwrap();
    assert_eq!(sorted(repository.get_watched().unwrap()), [10, 11]);

    repository.set_watched(10, false).unwrap();
    repository.set_watched(999, false).unwrap();
    assert_eq!(sorted(repository.get_watched().unwrap()), [11]);
}

#[test]
fn http快取項get與put往返() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let with_all = HttpCacheEntry {
        next_url: Some("https://api.github.com/repositories/1001/actions/runs?page=2".to_owned()),
        ..cache(RUNS_URL, "W/\"abc\"", &[3, 1, i64::MAX])
    };
    let no_etag = HttpCacheEntry { url: "/user".to_owned(), etag: None, next_url: None, item_ids: None };
    let empty_page = cache("/repos/octo-org/sample-app/pulls?state=open&per_page=100", "\"empty\"", &[]);

    for entry in [&with_all, &no_etag, &empty_page] {
        repository.put_cache(entry).unwrap();
    }

    assert_eq!(repository.get(RUNS_URL).unwrap(), Some(with_all));
    assert_eq!(repository.get("/user").unwrap(), Some(no_etag));
    assert_eq!(repository.get(&empty_page.url).unwrap(), Some(empty_page));

    let updated = cache(RUNS_URL, "W/\"def\"", &[5]);
    repository.put_cache(&updated).unwrap();
    assert_eq!(repository.get(RUNS_URL).unwrap(), Some(updated));
    assert_eq!(repository.get(&format!("{RUNS_URL}&x=1")).unwrap(), None);
    assert!(matches!(repository.get(" "), Err(CoreError::Argument(_))));
}

#[test]
fn 快取項的item_ids格式錯誤時當成沒有快取() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    repository.put_cache(&cache(RUNS_URL, "\"abc\"", &[1])).unwrap();

    execute(&database(&workspace), "UPDATE http_cache SET item_ids = 'not json';");

    // 沒有可信的項目清單就不能送 ETag，否則 304 時會沒有對應的資料（spec §14.3）
    assert_eq!(repository.get(RUNS_URL).unwrap(), None);
}

#[test]
fn 通知去重紀錄contains與add往返() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let database = database(&workspace);

    repository.add(10, 1, "failure", Some(NotificationKind::TrackedFailure), false, now()).unwrap();
    repository.add(11, 1, "success", None, true, now()).unwrap();

    assert!(repository.contains(10, 1, "failure").unwrap());
    assert!(repository.contains(11, 1, "success").unwrap());
    // 重跑讓 run_attempt 遞增，就是新的一組（spec §9.2）
    assert!(!repository.contains(10, 2, "failure").unwrap());
    assert!(!repository.contains(10, 1, "success").unwrap());
    assert_eq!(
        scalar_text(&database, "SELECT kind FROM notified WHERE run_id = 10;").as_deref(),
        Some("TrackedFailure")
    );
    assert_eq!(scalar_text(&database, "SELECT kind FROM notified WHERE run_id = 11;"), None);
    assert_eq!(scalar_integer(&database, "SELECT suppressed FROM notified WHERE run_id = 11;"), Some(1));
}

#[test]
fn 同一組通知重複add時保留第一筆() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let database = database(&workspace);

    repository.add(10, 1, "failure", None, true, now()).unwrap();
    repository.add(10, 1, "failure", Some(NotificationKind::TrackedFailure), false, now() + minutes(1)).unwrap();

    assert_eq!(count(&database, "notified"), 1);
    assert_eq!(scalar_integer(&database, "SELECT suppressed FROM notified;"), Some(1));
    assert_eq!(
        scalar_text(&database, "SELECT notified_at FROM notified;").as_deref(),
        Some("2026-10-24T02:00:00.0000000+00:00")
    );
}

// ── SaveRunsPage ──────────────────────────────────────────────────

#[test]
fn save_runs_page在同一交易寫入etag() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    repository.save_runs_page(REPO_ID, &[run(1)], true, Some(&cache(RUNS_URL, "\"old\"", &[1]))).unwrap();

    // 第二筆寫入失敗，模擬處理到一半發生例外
    fail_on_insert(&workspace, "runs", "NEW.run_id = 3");
    let failed =
        repository.save_runs_page(REPO_ID, &[run(2), run(3)], true, Some(&cache(RUNS_URL, "\"new\"", &[2, 3])));

    assert!(matches!(failed, Err(CoreError::Sqlite(_))));
    assert_eq!(run_ids(&repository, REPO_ID), [1]);
    assert_eq!(attempt_ids(&repository, REPO_ID), [1]);
    assert_eq!(repository.get(RUNS_URL).unwrap(), Some(cache(RUNS_URL, "\"old\"", &[1])));
    // in_latest_page 的重設也一起回復
    assert_eq!(scalar_integer(&database(&workspace), "SELECT in_latest_page FROM runs WHERE run_id = 1;"), Some(1));
}

#[test]
fn save_runs_page的repo_id不符時丟例外且不寫入() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);

    let failed = repository.save_runs_page(
        REPO_ID,
        &[run(1), run_in(OTHER_REPO_ID, 2)],
        true,
        Some(&cache_without_ids(RUNS_URL, "\"x\"")),
    );

    assert!(matches!(failed, Err(CoreError::Argument(_))));
    assert!(repository.get_runs(REPO_ID).unwrap().is_empty());
    assert!(repository.get_runs(OTHER_REPO_ID).unwrap().is_empty());
    assert_eq!(repository.get(RUNS_URL).unwrap(), None);
}

#[test]
fn 第一頁換新時只有新一頁的run標成in_latest_page() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    repository.save_runs_page(OTHER_REPO_ID, &[run_in(OTHER_REPO_ID, 90)], true, None).unwrap();
    repository.save_runs_page(REPO_ID, &[run(1), run(2)], true, None).unwrap();

    repository.save_runs_page(REPO_ID, &[run(2), run(3)], true, None).unwrap();
    // 不是第一頁（例如 E5、E6、PR 分支補抓）不動既有的標記
    repository.save_runs_page(REPO_ID, &[run(2), run(4)], false, None).unwrap();

    for (run_id, expected) in [(1, 0), (2, 1), (3, 1), (4, 0), (90, 1)] {
        let sql = format!("SELECT in_latest_page FROM runs WHERE run_id = {run_id};");
        assert_eq!(scalar_integer(&database(&workspace), &sql), Some(expected), "run {run_id}");
    }
    assert_eq!(repository.get_runs(REPO_ID).unwrap().len(), 4);
}

#[test]
fn 第一頁回0筆時清掉該repo的in_latest_page() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    repository.save_runs_page(REPO_ID, &[run(1)], true, None).unwrap();

    repository.save_runs_page(REPO_ID, &[], true, Some(&cache(RUNS_URL, "\"empty\"", &[]))).unwrap();

    assert_eq!(scalar_integer(&database(&workspace), "SELECT in_latest_page FROM runs WHERE run_id = 1;"), Some(0));
    assert_eq!(repository.get(RUNS_URL).unwrap().unwrap().item_ids, Some(Vec::new()));
}

#[test]
fn pr_numbers只增不減() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);

    // PR 關閉後 API 不再回傳（最後一次是空的），本地仍要留著
    for numbers in [vec![5], vec![3, 5], vec![]] {
        repository.save_runs_page(REPO_ID, &[RunInfo { pull_request_numbers: numbers, ..run(1) }], true, None).unwrap();
    }

    let runs = repository.get_runs(REPO_ID).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].pull_request_numbers, [3, 5]);
}

#[test]
fn 重跑時保留舊attempt() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let first = RunInfo { conclusion: Some("failure".to_owned()), ..run(1) };
    repository.save_runs_page(REPO_ID, std::slice::from_ref(&first), true, None).unwrap();

    let rerun = RunInfo { run_attempt: 2, updated_at: now(), ..in_progress(1) };
    repository.save_runs_page(REPO_ID, std::slice::from_ref(&rerun), true, None).unwrap();

    let runs = repository.get_runs(REPO_ID).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].run_attempt, 2);
    assert_eq!(runs[0].status.as_deref(), Some("in_progress"));
    assert_eq!(repository.get_attempts(REPO_ID).unwrap()[&1], [attempt_of(&first), attempt_of(&rerun)]);
}

#[test]
fn attempt第一次被存成完成時記下觀察時間之後不改() {
    let workspace = TempWorkspace::new();
    let clock = ManualClock::new(now());
    let repository = create_repository_at(&workspace, clock.clone());
    let observed = || {
        let sql = "SELECT completed_observed_at FROM run_attempts WHERE run_id = 1 AND run_attempt = 1;";
        scalar_text(&database(&workspace), sql)
    };

    repository.save_runs_page(REPO_ID, &[in_progress(1)], true, None).unwrap();
    assert_eq!(observed(), None);

    clock.advance(minutes(1));
    repository.save_runs_page(REPO_ID, &[run(1)], true, None).unwrap();
    let first = Some((now() + minutes(1)).to_utc_round_trip());
    assert_eq!(observed(), first);

    clock.advance(minutes(1));
    repository.save_runs_page(REPO_ID, &[run(1)], true, None).unwrap();
    assert_eq!(observed(), first);
}

#[test]
fn 等待核准的attempt不算完成觀察() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);

    let waiting = RunInfo { conclusion: Some("action_required".to_owned()), ..run(1) };
    repository.save_runs_page(REPO_ID, &[waiting], true, None).unwrap();

    let sql = "SELECT completed_observed_at FROM run_attempts WHERE run_id = 1;";
    assert_eq!(scalar_text(&database(&workspace), sql), None);
}

// ── MarkRunGone ───────────────────────────────────────────────────

#[test]
fn mark_run_gone後移出清單但保留本地紀錄() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    repository.save_runs_page(REPO_ID, &[run(1), run(2)], true, None).unwrap();

    repository.mark_run_gone(1).unwrap();

    assert_eq!(run_ids(&repository, REPO_ID), [2]);
    assert_eq!(attempt_ids(&repository, REPO_ID), [2]);
    assert_eq!(scalar_integer(&database(&workspace), "SELECT gone FROM runs WHERE run_id = 1;"), Some(1));
    assert_eq!(count(&database(&workspace), "run_attempts WHERE run_id = 1"), 1);
}

#[test]
fn 已不存在的run又出現在回應裡時恢復() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    repository.save_runs_page(REPO_ID, &[run(1)], true, None).unwrap();
    repository.mark_run_gone(1).unwrap();

    repository.save_runs_page(REPO_ID, &[run(1)], false, None).unwrap();

    assert_eq!(run_ids(&repository, REPO_ID), [1]);
}

// ── 耗時樣本 ──────────────────────────────────────────────────────

#[test]
fn 耗時樣本只留20筆() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    const ADDED: i64 = 25;
    const KEPT: i64 = tuning::DURATION_SAMPLES_KEPT as i64;
    for number in 1..=ADDED {
        let completed_at = now() + minutes(number);
        repository.add_duration_sample(number, 1, REPO_ID, WORKFLOW_ID, seconds(number), completed_at).unwrap();
    }

    repository.add_duration_sample(999, 1, REPO_ID, 777, seconds(1), now()).unwrap();

    let expected: Vec<TimeSpan> = (ADDED - KEPT + 1..=ADDED).rev().map(seconds).collect();
    assert_eq!(repository.get_duration_samples(REPO_ID, WORKFLOW_ID).unwrap(), expected);
    assert_eq!(count(&database(&workspace), "duration_samples"), KEPT + 1);
    assert_eq!(repository.get_duration_samples(REPO_ID, 777).unwrap().len(), 1);
}

#[test]
fn 比現有20筆都舊的樣本不會擠掉新的() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    for number in 1..=tuning::DURATION_SAMPLES_KEPT as i64 {
        let completed_at = now() + minutes(number);
        repository.add_duration_sample(number, 1, REPO_ID, WORKFLOW_ID, seconds(number), completed_at).unwrap();
    }

    repository.add_duration_sample(500, 1, REPO_ID, WORKFLOW_ID, seconds(500), now() - days(1)).unwrap();

    let samples = repository.get_duration_samples(REPO_ID, WORKFLOW_ID).unwrap();
    assert_eq!(samples.len(), tuning::DURATION_SAMPLES_KEPT);
    assert!(!samples.contains(&seconds(500)));
}

// ── 清理 ──────────────────────────────────────────────────────────

#[test]
fn 清理不刪第一頁裡的run() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let old = now() - days(tuning::RUN_RETENTION_DAYS + 10);
    repository.save_runs_page(REPO_ID, &[run_created(1, old)], true, Some(&cache(RUNS_URL, "\"p1\"", &[1]))).unwrap();

    repository.cleanup(now(), &HashSet::new()).unwrap();
    assert_eq!(run_ids(&repository, REPO_ID), [1]);

    // 第一頁換新後，舊 run 不再受保護
    repository.save_runs_page(REPO_ID, &[run(2)], true, Some(&cache(RUNS_URL, "\"p2\"", &[2]))).unwrap();
    repository.cleanup(now(), &HashSet::new()).unwrap();

    assert_eq!(run_ids(&repository, REPO_ID), [2]);
    assert_eq!(count(&database(&workspace), "run_attempts WHERE run_id = 1"), 0);
}

#[test]
fn 清理不刪受保護的run() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let old = now() - days(tuning::RUN_RETENTION_DAYS + 1);
    let runs = [run_created(1, old), run_created(2, old), run_created(3, old)];
    repository.save_runs_page(REPO_ID, &runs, false, None).unwrap();
    let rerun = RunInfo { run_attempt: 2, ..run_created(1, old) };
    repository.save_runs_page(REPO_ID, &[rerun], false, None).unwrap();
    repository.set_watched(3, true).unwrap();

    repository.cleanup(now(), &HashSet::from([1])).unwrap();

    // 1：追蹤鍵的 latest／last_decisive；3：被標記「完成時通知我」
    assert_eq!(sorted(run_ids(&repository, REPO_ID)), [1, 3]);
    assert_eq!(repository.get_attempts(REPO_ID).unwrap()[&1].len(), 2);
    assert_eq!(count(&database(&workspace), "run_attempts WHERE run_id = 2"), 0);
}

#[test]
fn 清理只刪超過保留期的run() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let boundary = now() - days(tuning::RUN_RETENTION_DAYS);
    let runs =
        [run_created(1, boundary), run_created(2, boundary - TimeSpan::from_ticks(1)), run_created(3, now() + days(1))];
    repository.save_runs_page(REPO_ID, &runs, false, None).unwrap();

    // now 用台北時間傳入，結果必須和 UTC 相同
    repository.cleanup(now().to_offset(TAIPEI), &HashSet::new()).unwrap();

    // 剛好 90 天不算「超過」；時鐘誤差造成的未來時間也不刪
    assert_eq!(sorted(run_ids(&repository, REPO_ID)), [1, 3]);
}

#[test]
fn notified只刪已不存在的run() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let old = now() - days(tuning::RUN_RETENTION_DAYS + 1);
    repository.save_runs_page(REPO_ID, &[run_created(1, old), run(2)], false, None).unwrap();
    repository.add(1, 1, "success", None, true, old).unwrap();
    repository.add(2, 1, "success", Some(NotificationKind::MyRunSucceeded), false, now()).unwrap();
    repository.add(3, 1, "failure", Some(NotificationKind::TrackedFailure), false, old).unwrap();
    repository.add(4, 1, "failure", Some(NotificationKind::TrackedFailure), false, old).unwrap();
    repository.save_runs_page(REPO_ID, &[run_created(4, old)], false, None).unwrap();

    repository.cleanup(now(), &HashSet::from([4])).unwrap();

    assert!(!repository.contains(1, 1, "success").unwrap());
    assert!(repository.contains(2, 1, "success").unwrap());
    assert!(!repository.contains(3, 1, "failure").unwrap());
    // run 還在（受保護），通知紀錄就算很舊也留著，否則下次看到又會通知
    assert!(repository.contains(4, 1, "failure").unwrap());
}

// ── 寫入與狀態表 ──────────────────────────────────────────────────

#[test]
fn upsert_repos同一交易寫入權限() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let read = || sorted(repository.get_repo_permissions(MY_USER_ID).unwrap());

    let first = permissions(MY_USER_ID, &[(REPO_ID, Some(true)), (OTHER_REPO_ID, Some(false))]);
    repository.upsert_repos(&[repo(), other_repo()], &[], Some(&first)).unwrap();

    assert_eq!(read(), [(REPO_ID, true), (OTHER_REPO_ID, false)]);
    assert_eq!(
        scalar_text(&database(&workspace), "SELECT updated_at FROM repo_permissions WHERE repo_id = 1001;"),
        Some(now().to_utc_round_trip())
    );

    // 寫到一半失敗時，權限和 repo 一起回復
    fail_on_insert(&workspace, "repos", "NEW.repo_id = 3003");
    let second = permissions(MY_USER_ID, &[(REPO_ID, Some(false)), (4004, Some(true)), (3003, Some(true))]);
    let repos = [repo_with(4004, "octo-org/fourth"), repo_with(3003, "octo-org/broken")];
    assert!(matches!(repository.upsert_repos(&repos, &[], Some(&second)), Err(CoreError::Sqlite(_))));
    assert_eq!(read(), [(REPO_ID, true), (OTHER_REPO_ID, false)]);
    assert_eq!(repository.get_repos().unwrap().len(), 2);
}

#[test]
fn 權限為null的repo不寫() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let read = || sorted(repository.get_repo_permissions(MY_USER_ID).unwrap());

    let partly_unknown = permissions(MY_USER_ID, &[(REPO_ID, Some(true)), (OTHER_REPO_ID, None)]);
    repository.upsert_repos(&[repo(), other_repo()], &[], Some(&partly_unknown)).unwrap();

    // 回應沒有 permissions 物件是不確定，不寫成 false（第二階段 spec §4.1）
    assert_eq!(read(), [(REPO_ID, true)]);
    assert_eq!(count(&database(&workspace), "repo_permissions"), 1);

    // 之後的回應又沒有 permissions 也一樣不確定，不蓋掉之前讀到的值；不帶權限的寫入也不動它
    repository.upsert_repos(&[repo()], &[], Some(&permissions(MY_USER_ID, &[(REPO_ID, None)]))).unwrap();
    repository.upsert_repos(&[repo()], &[], None).unwrap();
    assert_eq!(read(), [(REPO_ID, true)]);
}

#[test]
fn 只讀得到同一個帳號的權限() {
    let workspace = TempWorkspace::new();
    let clock = ManualClock::new(now());
    let repository = create_repository_at(&workspace, clock.clone());
    const NEVER_SEEN_USER_ID: i64 = 5005;
    let read = |user_id| sorted(repository.get_repo_permissions(user_id).unwrap());
    let repos = [repo(), other_repo()];

    repository.upsert_repos(&repos, &[], Some(&permissions(MY_USER_ID, &[(REPO_ID, Some(true))]))).unwrap();
    let others = permissions(OTHER_USER_ID, &[(REPO_ID, Some(false)), (OTHER_REPO_ID, Some(true))]);
    repository.upsert_repos(&repos, &[], Some(&others)).unwrap();

    // 鍵是 (repo_id, user_id)：換了帳號寫入不會蓋掉原帳號的值，user_id 不同的一律不回（第二階段 spec §4.1）
    assert_eq!(read(MY_USER_ID), [(REPO_ID, true)]);
    assert_eq!(read(OTHER_USER_ID), [(REPO_ID, false), (OTHER_REPO_ID, true)]);
    assert!(read(NEVER_SEEN_USER_ID).is_empty());

    // 同一個帳號再讀到一次：以新的值與時間為準
    clock.advance(minutes(5));
    repository.upsert_repos(&[repo()], &[], Some(&permissions(MY_USER_ID, &[(REPO_ID, Some(false))]))).unwrap();
    assert_eq!(read(MY_USER_ID), [(REPO_ID, false)]);
    assert_eq!(
        scalar_text(
            &database(&workspace),
            "SELECT updated_at FROM repo_permissions WHERE repo_id = 1001 AND user_id = 42;"
        ),
        Some((now() + minutes(5)).to_utc_round_trip())
    );
}

#[test]
fn 待確認重跑的寫入讀回與刪除() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let read = || repository.get_pending_reruns(|run_id, error| panic!("{run_id}: {error}")).unwrap();
    let first = PendingRerun {
        run_id: 9001,
        repo_id: REPO_ID,
        previous_attempt: 1,
        requested_at: taipei((10, 0, 0)),
        notify: true,
    };
    let second =
        PendingRerun { run_id: 9002, repo_id: OTHER_REPO_ID, previous_attempt: 3, requested_at: now(), notify: false };

    repository.upsert_pending_rerun(&second).unwrap();
    repository.upsert_pending_rerun(&first).unwrap();

    // 依 run_id 排序；時間存成 UTC
    assert_eq!(read(), [first, second]);
    assert!(read().iter().all(|row| row.requested_at.offset() == TimeSpan::ZERO));

    // 同一個 run 再送一次重跑：整列覆蓋
    let again = PendingRerun { previous_attempt: 2, requested_at: now() + minutes(1), notify: false, ..first };
    repository.upsert_pending_rerun(&again).unwrap();
    assert_eq!(read(), [again, second]);

    repository.delete_pending_rerun(9001).unwrap();
    // 不存在的 run 不做事
    repository.delete_pending_rerun(9999).unwrap();
    assert_eq!(read(), [second]);
}

#[test]
fn 狀態表整列寫入後讀回相同() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let running = StatusSnapshotRow {
        written_at: taipei((10, 0, 0)),
        heartbeat_at: taipei((10, 0, 1)),
        stopped_at: None,
        app_version: "0.2.0+test".to_owned(),
        status_json: r#"{"schemaVersion":1,"state":"success"}"#.to_owned(),
        refresh_started_seq: 3,
        refresh_done_seq: 2,
        refresh_partial: true,
    };

    repository.save_status_snapshot(&running).unwrap();
    let read = repository.get_status_snapshot().unwrap().unwrap();
    assert_eq!(read, running);
    assert_eq!(read.written_at.offset(), TimeSpan::ZERO);

    // 正常結束時寫 stopped_at；每次都整列覆蓋，表裡永遠只有 id = 1 那一列（第二階段 spec §10.2）
    let stopped = StatusSnapshotRow {
        written_at: now() + minutes(1),
        heartbeat_at: now() + minutes(1),
        stopped_at: Some(now() + minutes(1) + seconds(2)),
        app_version: "0.2.1+test".to_owned(),
        status_json: r#"{"title":"修正登入按鈕"}"#.to_owned(),
        refresh_started_seq: 4,
        refresh_done_seq: 4,
        refresh_partial: false,
    };
    repository.save_status_snapshot(&stopped).unwrap();
    assert_eq!(repository.get_status_snapshot().unwrap(), Some(stopped));
    assert_eq!(count(&database(&workspace), "status_snapshot"), 1);
    assert_eq!(scalar_integer(&database(&workspace), "SELECT id FROM status_snapshot;"), Some(1));

    // 重新啟動後第一次寫入：stopped_at 清成空的
    repository.save_status_snapshot(&running).unwrap();
    assert_eq!(repository.get_status_snapshot().unwrap(), Some(running));
}

// ── 刪除 ──────────────────────────────────────────────────────────

#[test]
fn delete_repo連帶刪除權限與待確認重跑() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let repos = [repo(), other_repo()];
    let mine = permissions(MY_USER_ID, &[(REPO_ID, Some(true)), (OTHER_REPO_ID, Some(true))]);
    repository.upsert_repos(&repos, &[], Some(&mine)).unwrap();
    repository.upsert_repos(&repos, &[], Some(&permissions(OTHER_USER_ID, &[(REPO_ID, Some(false))]))).unwrap();
    let rerun =
        |run_id, repo_id| PendingRerun { run_id, repo_id, previous_attempt: 1, requested_at: now(), notify: true };
    let kept = rerun(9003, OTHER_REPO_ID);
    for row in [rerun(9001, REPO_ID), rerun(9002, REPO_ID), kept] {
        repository.upsert_pending_rerun(&row).unwrap();
    }

    repository.delete_repo(REPO_ID).unwrap();

    // 每個帳號的權限都刪；其他 repo 的權限與待確認重跑不受影響
    assert_eq!(sorted(repository.get_repo_permissions(MY_USER_ID).unwrap()), [(OTHER_REPO_ID, true)]);
    assert!(repository.get_repo_permissions(OTHER_USER_ID).unwrap().is_empty());
    assert_eq!(repository.get_pending_reruns(|_, _| ()).unwrap(), [kept]);
}

#[test]
fn delete_repo連帶刪除() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    const REPO_LIST_URL: &str = "/user/repos?affiliation=owner,organization_member&per_page=100";
    let runs_url = |full_name: &str| format!("https://api.github.com/repos/{full_name}/actions/runs?per_page=30");
    let workflows_url = |full_name: &str| format!("/repos/{full_name}/actions/workflows?per_page=100");
    // 第 2 頁以後的網址是 Link header 給的，可能是 /repositories/{id}/ 形式（spec §4.1 分頁）
    let page_two_url =
        |repo_id: i64| format!("https://api.github.com/repositories/{repo_id}/pulls?state=open&per_page=100&page=2");
    repository.upsert_repos(&[repo(), other_repo()], &[], None).unwrap();
    for (repo_id, full_name, run_id) in [(REPO_ID, REPO_FULL_NAME, 1), (OTHER_REPO_ID, OTHER_REPO_FULL_NAME, 2)] {
        repository
            .save_runs_page(
                repo_id,
                &[run_in(repo_id, run_id)],
                true,
                Some(&cache_without_ids(&runs_url(full_name), "\"r\"")),
            )
            .unwrap();
        repository
            .replace_workflows(
                repo_id,
                &[workflow(repo_id, WORKFLOW_ID, "CI", "active")],
                Some(&cache_without_ids(&workflows_url(full_name), "\"w\"")),
            )
            .unwrap();
        repository.replace_pull_requests(repo_id, &[pull_request(repo_id, 1, "feature")], None).unwrap();
        repository.put_cache(&cache(&page_two_url(repo_id), "\"p2\"", &[5, 6])).unwrap();
        repository.add_duration_sample(run_id, 1, repo_id, WORKFLOW_ID, minutes(1), now()).unwrap();
        repository.mark_pr_seed_checked(repo_id, "abc", now()).unwrap();
        repository.save_repo_state(&RepoState { workflows_total: Some(1), ..RepoState::empty(repo_id) }).unwrap();
    }

    repository.put_cache(&cache_without_ids(REPO_LIST_URL, "\"list\"")).unwrap();
    repository.set_override(REPO_ID, RepoOverride { muted: true, force_included: false }).unwrap();

    repository.delete_repo(REPO_ID).unwrap();

    assert_eq!(repository.get_repos().unwrap().iter().map(|repo| repo.id).collect::<Vec<_>>(), [OTHER_REPO_ID]);
    assert_eq!(sorted(repository.get_repo_states().unwrap().into_keys()), [OTHER_REPO_ID]);
    assert!(repository.get_runs(REPO_ID).unwrap().is_empty());
    assert_eq!(count(&database(&workspace), "runs WHERE repo_id = 1001"), 0);
    assert_eq!(count(&database(&workspace), "run_attempts WHERE run_id = 1"), 0);
    assert!(repository.get_workflows(REPO_ID).unwrap().is_empty());
    assert!(repository.get_pull_requests(REPO_ID).unwrap().is_empty());
    assert!(repository.get_duration_samples(REPO_ID, WORKFLOW_ID).unwrap().is_empty());
    assert!(!repository.pr_seed_checked(REPO_ID, "abc").unwrap());
    assert!(!is_cached(&repository, &runs_url(REPO_FULL_NAME)));
    assert!(!is_cached(&repository, &workflows_url(REPO_FULL_NAME)));
    assert!(!is_cached(&repository, &page_two_url(REPO_ID)));

    // 其他 repo 的資料、repo 清單的快取都不受影響
    assert_eq!(repository.get_runs(OTHER_REPO_ID).unwrap().len(), 1);
    assert_eq!(repository.get_attempts(OTHER_REPO_ID).unwrap().len(), 1);
    assert_eq!(repository.get_workflows(OTHER_REPO_ID).unwrap().len(), 1);
    assert_eq!(repository.get_pull_requests(OTHER_REPO_ID).unwrap().len(), 1);
    assert_eq!(repository.get_duration_samples(OTHER_REPO_ID, WORKFLOW_ID).unwrap().len(), 1);
    assert!(repository.pr_seed_checked(OTHER_REPO_ID, "abc").unwrap());
    assert!(is_cached(&repository, &runs_url(OTHER_REPO_FULL_NAME)));
    assert!(is_cached(&repository, &workflows_url(OTHER_REPO_FULL_NAME)));
    assert!(is_cached(&repository, &page_two_url(OTHER_REPO_ID)));
    assert!(is_cached(&repository, REPO_LIST_URL));
    // 靜音與強制納入以 repo id 為鍵、不在契約的刪除清單裡，repo 回來時仍然有效
    assert!(repository.get_overrides().unwrap()[&REPO_ID].muted);
}

#[test]
fn delete_repo不會刪到名稱相同開頭的其他repo快取() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let deleted = format!("/repos/{REPO_FULL_NAME}/actions/runs?per_page=30");
    let kept = format!("/repos/{REPO_FULL_NAME}-v2/actions/runs?per_page=30");
    repository.upsert_repos(&[repo(), repo_with(OTHER_REPO_ID, &format!("{REPO_FULL_NAME}-v2"))], &[], None).unwrap();
    repository.put_cache(&cache_without_ids(&deleted, "\"a\"")).unwrap();
    repository.put_cache(&cache_without_ids(&kept, "\"b\"")).unwrap();

    repository.delete_repo(REPO_ID).unwrap();

    assert!(!is_cached(&repository, &deleted));
    assert!(is_cached(&repository, &kept));
}

#[test]
fn delete_repo會刪掉以repo_id為路徑的快取且不刪到id開頭相同的其他repo() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    // 10010 的十進位開頭和 1001 相同
    const PREFIX_SHARING_REPO_ID: i64 = REPO_ID * 10;
    repository.upsert_repos(&[repo(), repo_with(PREFIX_SHARING_REPO_ID, OTHER_REPO_FULL_NAME)], &[], None).unwrap();
    let urls = |repo_id: i64| {
        [
            format!("https://api.github.com/repositories/{repo_id}/actions/runs?per_page=30&page=2"),
            format!("/repositories/{repo_id}/actions/workflows?per_page=100&page=2"),
        ]
    };
    for url in urls(REPO_ID).iter().chain(&urls(PREFIX_SHARING_REPO_ID)) {
        repository.put_cache(&cache(url, "\"page2\"", &[7])).unwrap();
    }

    repository.delete_repo(REPO_ID).unwrap();

    assert!(urls(REPO_ID).iter().all(|url| !is_cached(&repository, url)));
    assert!(urls(PREFIX_SHARING_REPO_ID).iter().all(|url| is_cached(&repository, url)));
}

#[test]
fn repo不在清單裡時delete_repo仍刪掉以repo_id為路徑的快取() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let page_two_url = format!("https://api.github.com/repositories/{REPO_ID}/pulls?state=open&per_page=100&page=2");
    repository.put_cache(&cache(&page_two_url, "\"p2\"", &[5, 6])).unwrap();

    repository.delete_repo(REPO_ID).unwrap();

    // 這種網址只靠 repo id 就能對出來，不需要 repos 表裡的名稱
    assert!(!is_cached(&repository, &page_two_url));
}

#[test]
fn delete_cache_for_prefix() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    const PREFIX: &str = "https://api.github.com/repos/octo-org/sample_app/";
    let deleted = [format!("{PREFIX}actions/runs?per_page=30"), format!("{PREFIX}pulls?state=open&per_page=100")];
    let kept = [
        // 底線與百分比在 LIKE 裡是萬用字元，這裡必須當成一般字元
        "https://api.github.com/repos/octo-org/sampleXapp/actions/runs?per_page=30",
        "https://api.github.com/repos/octo-org/other-app/actions/runs?per_page=30",
        // 大小寫不同視為不同網址（存下什麼就比對什麼）
        "https://api.github.com/repos/OCTO-ORG/sample_app/actions/runs?per_page=30",
    ];
    for url in deleted.iter().map(String::as_str).chain(kept) {
        repository.put_cache(&cache_without_ids(url, "\"1\"")).unwrap();
    }

    repository.delete_cache_for_prefix(PREFIX).unwrap();

    assert!(deleted.iter().all(|url| !is_cached(&repository, url)));
    assert!(kept.iter().all(|url| is_cached(&repository, url)));

    repository.put_cache(&cache_without_ids("/repos/octo-org/100%/x", "\"6\"")).unwrap();
    repository.put_cache(&cache_without_ids("/repos/octo-org/100abc/x", "\"7\"")).unwrap();
    repository.delete_cache_for_prefix("/repos/octo-org/100%/").unwrap();
    assert!(!is_cached(&repository, "/repos/octo-org/100%/x"));
    assert!(is_cached(&repository, "/repos/octo-org/100abc/x"));
}

#[test]
fn delete_cache_for_prefix空白前綴丟出例外且不刪任何快取() {
    for prefix in ["", "   "] {
        let workspace = TempWorkspace::new();
        let repository = create_repository(&workspace);
        repository.put_cache(&cache_without_ids(RUNS_URL, "\"1\"")).unwrap();

        assert!(matches!(repository.delete_cache_for_prefix(prefix), Err(CoreError::Argument(_))));

        assert!(is_cached(&repository, RUNS_URL));
    }
}

// ── 其他寫入的參數檢查 ─────────────────────────────────────────────

#[test]
fn replace的repo_id不符時丟例外且不寫入() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let workflows = [workflow(OTHER_REPO_ID, WORKFLOW_ID, "CI", "active")];
    let pull_requests = [pull_request(OTHER_REPO_ID, 1, "feature")];

    assert!(matches!(repository.replace_workflows(REPO_ID, &workflows, None), Err(CoreError::Argument(_))));
    assert!(matches!(repository.replace_pull_requests(REPO_ID, &pull_requests, None), Err(CoreError::Argument(_))));

    for repo_id in [REPO_ID, OTHER_REPO_ID] {
        assert!(repository.get_workflows(repo_id).unwrap().is_empty());
        assert!(repository.get_pull_requests(repo_id).unwrap().is_empty());
    }
}

#[test]
fn 時間以utc存放跨時區讀回同一時刻() {
    let workspace = TempWorkspace::new();
    let repository = create_repository(&workspace);
    let taipei_time = taipei((8, 0, 0));

    repository.mark_pr_seed_checked(REPO_ID, "abc", taipei_time).unwrap();
    repository.add(1, 1, "failure", None, false, taipei_time).unwrap();
    repository.add_duration_sample(1, 1, REPO_ID, WORKFLOW_ID, seconds(30), taipei_time).unwrap();

    for sql in [
        "SELECT checked_at FROM pr_seed;",
        "SELECT notified_at FROM notified;",
        "SELECT completed_at FROM duration_samples;",
    ] {
        assert_eq!(
            scalar_text(&database(&workspace), sql).as_deref(),
            Some("2026-10-24T00:00:00.0000000+00:00"),
            "{sql}"
        );
    }
}
