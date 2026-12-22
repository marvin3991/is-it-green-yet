//! Tracking/TrackedRunSelectorTests.cs，加上 C# 版沒有測到的兩條同分規則與排序。

use std::collections::HashMap;
use std::sync::Arc;

use super::samples::{days, hours, mins, now, some, template_run};
use iigy_core::models::{
    PullRequestInfo, RepoCategory, RepoInfo, RunAttemptRecord, RunCategory, RunInfo, WorkflowInfo,
};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::{
    KeyEvaluation, KeyKind, RepoTrackingInput, TrackingKey, default_branch_seed_candidates, evaluate,
    is_pull_request_event, pull_request_seed_candidates, unknown_workflow_ids,
};
use iigy_test_support::TAIPEI;

const REPO: i64 = 100;
const FORK_REPO: i64 = 200;
const OTHER_REPO: i64 = 300;
const CI: i64 = 1;
const LINT: i64 = 2;
const DOCS: i64 = 3;
const DISABLED: i64 = 4;
const DEFAULT_BRANCH: &str = "main";
const FEATURE_BRANCH: &str = "feature/login";
const FAILURE: Option<RunCategory> = Some(RunCategory::Failure);
const SUCCESS: Option<RunCategory> = Some(RunCategory::Success);

// ── 測試資料（手寫假資料）──

/// C# 測試的 `Run(...)` 的參數；各測試用 `..` 改需要的欄位。
#[derive(Clone, Copy)]
struct R {
    id: i64,
    number: i32,
    sha: &'static str,
    conclusion: Option<&'static str>,
    status: &'static str,
    workflow_id: i64,
    branch: Option<&'static str>,
    event: &'static str,
    head_repo_id: i64,
    repo_id: i64,
    attempt: i32,
    updated_at: Option<DateTimeOffset>,
    created_at: Option<DateTimeOffset>,
}

const RUN: R = R {
    id: 1010,
    number: 10,
    sha: "aaa",
    conclusion: Some("failure"),
    status: "completed",
    workflow_id: CI,
    branch: Some(DEFAULT_BRANCH),
    event: "push",
    head_repo_id: REPO,
    repo_id: REPO,
    attempt: 1,
    updated_at: None,
    created_at: None,
};

fn run(r: R) -> Arc<RunInfo> {
    let updated = r.updated_at.unwrap_or(now() - hours(1));
    let created = r.created_at.unwrap_or(updated - mins(5));
    Arc::new(RunInfo {
        id: r.id,
        repo_id: r.repo_id,
        workflow_id: r.workflow_id,
        run_number: r.number,
        run_attempt: r.attempt,
        event: r.event.into(),
        status: some(r.status),
        conclusion: r.conclusion.map(str::to_owned),
        head_branch: r.branch.map(str::to_owned),
        head_sha: r.sha.into(),
        head_repo_id: r.head_repo_id,
        run_started_at: Some(created),
        created_at: created,
        updated_at: updated,
        ..template_run()
    })
}

fn workflow(id: i64) -> WorkflowInfo {
    WorkflowInfo {
        repo_id: REPO,
        id,
        name: format!("Workflow {id}"),
        path: format!(".github/workflows/w{id}.yml"),
        state: "active".into(),
        html_url: format!("https://github.com/octo-org/sample-app/actions/workflows/w{id}.yml"),
    }
}

fn disabled_workflow(id: i64, state: &str) -> WorkflowInfo {
    WorkflowInfo { state: state.into(), ..workflow(id) }
}

fn attempt(run_id: i64, attempt: i32, status: &str, conclusion: Option<&str>) -> RunAttemptRecord {
    let updated = now() - hours(2);
    RunAttemptRecord {
        run_id,
        attempt,
        status: some(status),
        conclusion: conclusion.map(str::to_owned),
        run_started_at: Some(updated - mins(5)),
        updated_at: updated,
    }
}

fn pr(number: i32, head_ref: &str, head_sha: &str) -> PullRequestInfo {
    PullRequestInfo {
        repo_id: REPO,
        number,
        head_repo_id: Some(REPO),
        head_repo_full_name: some("octo-org/sample-app"),
        head_ref: head_ref.into(),
        head_sha: head_sha.into(),
        html_url: format!("https://github.com/octo-org/sample-app/pull/{number}"),
    }
}

fn pr_from(head_repo_id: Option<i64>, pr: PullRequestInfo) -> PullRequestInfo {
    PullRequestInfo { head_repo_id, ..pr }
}

fn input<const N: usize>(runs: [R; N]) -> RepoTrackingInput {
    RepoTrackingInput {
        repo: RepoInfo {
            id: REPO,
            full_name: "octo-org/sample-app".into(),
            name: "sample-app".into(),
            owner_id: 10,
            owner_login: "octo-org".into(),
            owner_type: "Organization".into(),
            is_private: false,
            is_fork: false,
            is_archived: false,
            is_disabled: false,
            default_branch: DEFAULT_BRANCH.into(),
            html_url: "https://github.com/octo-org/sample-app".into(),
            pushed_at: Some(now()),
            category: RepoCategory::Organization,
        },
        workflows: vec![workflow(CI)],
        runs: runs.into_iter().map(run).collect(),
        attempts_by_run: HashMap::new(),
        open_pull_requests: None,
    }
}

trait InputExt {
    fn workflows<const N: usize>(self, workflows: [WorkflowInfo; N]) -> Self;
    fn pull_requests<const N: usize>(self, pull_requests: [PullRequestInfo; N]) -> Self;
    fn attempts(self, run_id: i64, attempts: RunAttemptRecord) -> Self;
}

impl InputExt for RepoTrackingInput {
    fn workflows<const N: usize>(self, workflows: [WorkflowInfo; N]) -> Self {
        Self { workflows: workflows.into(), ..self }
    }

    fn pull_requests<const N: usize>(self, pull_requests: [PullRequestInfo; N]) -> Self {
        Self { open_pull_requests: Some(pull_requests.into()), ..self }
    }

    fn attempts(mut self, run_id: i64, attempt: RunAttemptRecord) -> Self {
        self.attempts_by_run.insert(run_id, vec![attempt]);
        self
    }
}

fn single(input: &RepoTrackingInput) -> KeyEvaluation {
    single_at(input, now())
}

fn single_at(input: &RepoTrackingInput, now: DateTimeOffset) -> KeyEvaluation {
    let [key] = <[_; 1]>::try_from(evaluate(input, now)).expect("只有一個鍵");
    key
}

fn tracking_key(workflow_id: i64, head_repo_id: i64, head_branch: &str) -> TrackingKey {
    TrackingKey { repo_id: REPO, workflow_id, head_repo_id, head_branch: head_branch.into() }
}

fn numbers(candidates: &[PullRequestInfo]) -> Vec<i32> {
    candidates.iter().map(|pr| pr.number).collect()
}

// ── spec §7.2 每個鍵的判定 ──

#[test]
fn 較新的成功會取代較舊的失敗() {
    let key = single(&input([RUN, R { id: 1011, number: 11, sha: "bbb", conclusion: Some("success"), ..RUN }]));

    assert_eq!(tracking_key(CI, REPO, DEFAULT_BRANCH), key.key);
    assert_eq!(KeyKind::DefaultBranch, key.kind);
    assert_eq!(1011, key.latest.id);
    assert!(!key.pending);
    assert_eq!(SUCCESS, key.last_decisive);
    assert_eq!([1011], *key.last_decisive_group_run_ids);
    assert!(!key.failing);
}

#[test]
fn 較新的取消不會取代較舊的失敗() {
    let key = single(&input([RUN, R { id: 1011, number: 11, sha: "bbb", conclusion: Some("cancelled"), ..RUN }]));

    assert_eq!(1011, key.latest.id);
    assert!(!key.pending);
    assert_eq!(FAILURE, key.last_decisive);
    assert_eq!([1010], *key.last_decisive_group_run_ids);
    assert!(key.failing);
}

#[test]
fn 失敗後重跑再被取消仍算失敗() {
    let key = single(
        &input([
            R { conclusion: Some("success"), ..RUN },
            R { id: 1011, number: 11, sha: "bbb", conclusion: Some("cancelled"), attempt: 2, ..RUN },
        ])
        .attempts(1011, attempt(1011, 1, "completed", Some("failure"))),
    );

    assert_eq!(1011, key.latest.id);
    assert!(!key.pending);
    assert_eq!(FAILURE, key.last_decisive);
    assert_eq!([1011], *key.last_decisive_group_run_ids);
    assert!(key.failing);
}

#[test]
fn 重跑進行中時沿用上一次attempt的失敗() {
    let key = single(
        &input([
            R { conclusion: Some("success"), ..RUN },
            R { id: 1011, number: 11, sha: "bbb", status: "in_progress", conclusion: None, attempt: 2, ..RUN },
        ])
        .attempts(1011, attempt(1011, 1, "completed", Some("failure"))),
    );

    assert_eq!(1011, key.latest.id);
    assert!(key.pending);
    assert_eq!(FAILURE, key.last_decisive);
    assert!(key.failing);
}

#[test]
fn 同一commit的push失敗與pull_request成功仍算失敗() {
    const PUSH: R = R { id: 1040, number: 40, sha: "ccc", branch: Some(FEATURE_BRANCH), ..RUN };
    let key = single(
        &input([PUSH, R { id: 1041, number: 41, conclusion: Some("success"), event: "pull_request", ..PUSH }])
            .pull_requests([pr(5, FEATURE_BRANCH, "ccc")]),
    );

    assert_eq!(tracking_key(CI, REPO, FEATURE_BRANCH), key.key);
    assert_eq!(KeyKind::PullRequestBranch, key.kind);
    assert_eq!(1041, key.latest.id);
    assert_eq!(FAILURE, key.last_decisive);
    assert_eq!([1041, 1040], *key.last_decisive_group_run_ids);
    assert!(key.failing);
}

const FEATURE_RUN: R =
    R { id: 1020, number: 20, sha: "fff", branch: Some(FEATURE_BRANCH), event: "pull_request", ..RUN };

#[test]
fn PR關閉後不再追蹤該分支() {
    let runs = [R { conclusion: Some("success"), ..RUN }, FEATURE_RUN];

    // 開啟中清單是空的，或只剩別的分支：feature/login 都不再有鍵。
    for scenario in [input(runs).pull_requests([]), input(runs).pull_requests([pr(9, "feature/other", "zzz")])] {
        assert_eq!(KeyKind::DefaultBranch, single(&scenario).kind);
    }
}

#[test]
fn fork的同名main分支不算預設分支() {
    // 用 push 事件，單獨驗證「來源 repo 必須是自己」這個條件。
    let input = input([R { head_repo_id: FORK_REPO, ..RUN }]);

    assert!(evaluate(&input, now()).is_empty());
}

#[test]
fn pull_request_target不算預設分支() {
    let input = input([R { event: "pull_request_target", ..RUN }]);

    assert!(evaluate(&input, now()).is_empty());
}

#[test]
fn 停用的workflow不追蹤() {
    let input = input([R { workflow_id: DISABLED, ..RUN }])
        .workflows([workflow(CI), disabled_workflow(DISABLED, "disabled_manually")]);

    assert!(evaluate(&input, now()).is_empty());
    assert!(unknown_workflow_ids(&input).is_empty());
}

#[test]
fn 未知workflow先當成active() {
    let input = input([R { workflow_id: 999, ..RUN }]);

    assert_eq!([999], *unknown_workflow_ids(&input));
    let key = single(&input);
    assert_eq!(tracking_key(999, REPO, DEFAULT_BRANCH), key.key);
    assert!(key.failing);
}

#[test]
fn 超過90天的失敗不算failing() {
    let updated_at = now() - days(91);
    let key = single(&input([R { updated_at: Some(updated_at), ..RUN }]));

    assert_eq!(Some(updated_at), key.last_decisive_at);
    assert_eq!(FAILURE, key.last_decisive);
    assert!(!key.failing);
}

#[test]
fn 重跑舊run不搶走latest() {
    let key = single(
        &input([
            // #10 剛被重跑成功，updated_at 比 #11 新，但 run_number 較小。
            R { conclusion: Some("success"), attempt: 2, updated_at: Some(now() - mins(1)), ..RUN },
            R { id: 1011, number: 11, sha: "bbb", updated_at: Some(now() - mins(30)), ..RUN },
        ])
        .attempts(1010, attempt(1010, 1, "completed", Some("failure"))),
    );

    assert_eq!(1011, key.latest.id);
    assert_eq!(FAILURE, key.last_decisive);
    assert_eq!([1011], *key.last_decisive_group_run_ids);
    assert!(key.failing);
}

const LINT_SUCCESS: R = R { id: 2005, number: 5, conclusion: Some("success"), workflow_id: LINT, ..RUN };

#[test]
fn 多個workflow各自成鍵() {
    let input = input([LINT_SUCCESS, RUN]).workflows([workflow(CI), workflow(LINT)]);

    let keys = evaluate(&input, now());

    let [ci, lint] = &keys[..] else { panic!("應該有兩個鍵：{keys:?}") };
    assert_eq!(CI, ci.key.workflow_id);
    assert!(ci.failing);
    assert_eq!(LINT, lint.key.workflow_id);
    assert_eq!(SUCCESS, lint.last_decisive);
    assert!(!lint.failing);
}

#[test]
fn 完全沒有資料回傳空清單() {
    let input = input([]).workflows([]);

    let keys = evaluate(&input, now());

    assert!(keys.is_empty());
    assert!(unknown_workflow_ids(&input).is_empty());
    assert!(default_branch_seed_candidates(&input, &keys).is_empty());
    assert!(pull_request_seed_candidates(&input).is_empty());
}

#[test]
fn 預設分支沒有決定性結論時列為補抓候選() {
    let input = input([
        R { conclusion: Some("cancelled"), ..RUN },
        LINT_SUCCESS,
        R { id: 4001, number: 1, conclusion: Some("cancelled"), workflow_id: DISABLED, ..RUN },
    ])
    .workflows([workflow(CI), workflow(LINT), workflow(DOCS), disabled_workflow(DISABLED, "disabled_inactivity")]);

    let candidates = default_branch_seed_candidates(&input, &evaluate(&input, now()));

    // CI 只有取消；Docs 本地沒有任何 run；Lint 已有成功；停用的 workflow 不補抓。
    assert_eq!([CI, DOCS], *candidates);
}

#[test]
fn PR最新sha沒有run時列為補抓候選() {
    let input = input([
        R { sha: "old", branch: Some("feature/a"), ..FEATURE_RUN },
        R { id: 1030, number: 30, sha: "same", conclusion: Some("success"), branch: Some("feature/c"), ..FEATURE_RUN },
    ])
    .pull_requests([pr(5, "feature/a", "new"), pr(6, "feature/b", "bbb"), pr(7, "feature/c", "same")]);

    // #5 本地最新 run 的 sha 不是 PR 的 head；#6 本地沒有這個分支的 run；#7 已經有最新 sha 的 run。
    assert_eq!([5, 6], *numbers(&pull_request_seed_candidates(&input)));
}

// ── 補充：邊界與例外 ──

const NEXT_RUN: R = R { id: 1011, number: 11, sha: "bbb", ..RUN };

#[test]
fn 等待核准的latest算進行中() {
    let key = single(&input([
        R { conclusion: Some("success"), ..RUN },
        R { status: "waiting", conclusion: None, ..NEXT_RUN },
    ]));

    assert!(key.pending);
    assert_eq!(SUCCESS, key.last_decisive);
    assert!(!key.failing);
}

#[test]
fn 狀態不認得的latest在完成前算進行中() {
    let key = single(&input([R { status: "brand_new_status", conclusion: None, ..NEXT_RUN }]));

    assert!(key.pending);
    assert_eq!(None, key.last_decisive);
    assert!(key.last_decisive_group_run_ids.is_empty());
    assert_eq!(None, key.last_decisive_at);
    assert!(!key.failing);
}

#[test]
fn 正在跑的新commit不會蓋掉較舊的失敗() {
    let key = single(&input([RUN, R { status: "in_progress", conclusion: None, ..NEXT_RUN }]));

    assert!(key.pending);
    assert_eq!(FAILURE, key.last_decisive);
    assert!(key.failing);
}

#[test]
fn 組的先後依組內最大的run_number() {
    let key = single(&input([
        RUN,
        R { id: 1012, number: 12, conclusion: Some("success"), ..NEXT_RUN },
        // 同一個 commit 之後又手動跑了一次（例如 workflow_dispatch），這組的組序變成 13。
        R { id: 1013, number: 13, conclusion: Some("success"), event: "workflow_dispatch", ..RUN },
    ]));

    assert_eq!(1013, key.latest.id);
    assert_eq!(FAILURE, key.last_decisive);
    assert_eq!([1013, 1010], *key.last_decisive_group_run_ids);
    assert!(key.failing);
}

#[test]
fn 失敗組的時間取組內最晚的updated_at() {
    let key = single(&input([
        R { updated_at: Some(now() - days(100)), ..RUN },
        R {
            id: 1011,
            number: 11,
            conclusion: Some("cancelled"),
            updated_at: Some(now() - days(10)),
            event: "schedule",
            ..RUN
        },
    ]));

    assert_eq!(Some(now() - days(10)), key.last_decisive_at);
    assert!(key.failing);
}

#[test]
fn 剛好90天的失敗仍算failing() {
    assert!(single(&input([R { updated_at: Some(now() - days(90)), ..RUN }])).failing);
}

#[test]
fn 時間戳比本機未來的失敗仍算failing() {
    assert!(single(&input([R { updated_at: Some(now() + hours(1)), ..RUN }])).failing);
}

#[test]
fn now的時區不影響90天判斷() {
    let input = input([R { updated_at: Some(now() - days(91)), ..RUN }]);
    let taipei_now = now().to_offset(TAIPEI);

    assert!(!single_at(&input, taipei_now).failing);
    assert!(single_at(&input, taipei_now - days(2)).failing);
}

#[test]
fn head_branch為null的run不屬於任何鍵() {
    assert!(evaluate(&input([R { branch: None, ..RUN }]), now()).is_empty());
}

#[test]
fn PR追蹤停用時只產生預設分支鍵() {
    let input = input([R { conclusion: Some("success"), ..RUN }, FEATURE_RUN]);

    assert_eq!(KeyKind::DefaultBranch, single(&input).kind);
    assert!(pull_request_seed_candidates(&input).is_empty());
}

#[test]
fn fork的PR分支以來源repo與分支精確比對() {
    let key = single(
        &input([
            // fork 的 PR：分支剛好也叫 main，事件是 pull_request。
            R { event: "pull_request", head_repo_id: FORK_REPO, ..RUN },
            // 自己 repo 上同名的 feature 分支，但 PR 來自 fork 的 feature：不算。
            R { branch: Some("feature"), ..NEXT_RUN },
        ])
        .pull_requests([
            pr_from(Some(FORK_REPO), pr(5, DEFAULT_BRANCH, "aaa")),
            pr_from(Some(FORK_REPO), pr(6, "feature", "ccc")),
        ]),
    );

    assert_eq!(tracking_key(CI, FORK_REPO, DEFAULT_BRANCH), key.key);
    assert_eq!(KeyKind::PullRequestBranch, key.kind);
    assert!(key.failing);
}

#[test]
fn PR的來源repo未知時不追蹤也不補抓() {
    let input = input([FEATURE_RUN]).pull_requests([pr_from(None, pr(5, FEATURE_BRANCH, "ggg"))]);

    assert!(evaluate(&input, now()).is_empty());
    assert!(pull_request_seed_candidates(&input).is_empty());
}

#[test]
fn 從預設分支開出的PR把pull_request的run併入預設分支鍵() {
    let runs = [R { conclusion: Some("success"), ..RUN }, R { id: 1011, number: 11, event: "pull_request", ..RUN }];

    // 沒有開啟中的 PR：pull_request 事件不算預設分支的 run。
    let without_pr = single(&input(runs).pull_requests([]));
    assert_eq!(1010, without_pr.latest.id);
    assert!(!without_pr.failing);

    // 有一個從 main 開出的 PR：同一個鍵只出現一次，所有事件都算。
    let key = single(&input(runs).pull_requests([pr(8, DEFAULT_BRANCH, "aaa")]));
    assert_eq!(tracking_key(CI, REPO, DEFAULT_BRANCH), key.key);
    assert_eq!(KeyKind::DefaultBranch, key.kind);
    assert_eq!(1011, key.latest.id);
    assert!(key.failing);
}

#[test]
fn 同一個分支有兩個開啟中PR時只有一個鍵() {
    let input = input([FEATURE_RUN]).pull_requests([pr(5, FEATURE_BRANCH, "fff"), pr(6, FEATURE_BRANCH, "fff")]);

    single(&input);
    assert!(pull_request_seed_candidates(&input).is_empty());
}

#[test]
fn 重複的run只取attempt最新的一筆() {
    let key = single(&input([
        R { updated_at: Some(now() - mins(20)), ..RUN },
        R { conclusion: Some("success"), attempt: 2, updated_at: Some(now() - mins(5)), ..RUN },
    ]));

    assert_eq!(2, key.latest.run_attempt);
    assert_eq!([1010], *key.last_decisive_group_run_ids);
    assert_eq!(SUCCESS, key.last_decisive);
}

#[test]
fn attempt紀錄落後時以較新的RunInfo為準() {
    // DB 的 attempt 1 還停在 in_progress，RunInfo 已經是完成的 attempt 1。
    let stored = RunAttemptRecord { updated_at: now() - mins(10), ..attempt(1010, 1, "in_progress", None) };
    let key = single(&input([R { updated_at: Some(now() - mins(1)), ..RUN }]).attempts(1010, stored));

    assert!(!key.pending);
    assert!(key.failing);
}

#[test]
fn 屬於別的run的attempt紀錄不列入() {
    let key = single(
        &input([R { conclusion: Some("cancelled"), attempt: 2, ..NEXT_RUN }])
            .attempts(1011, attempt(9999, 1, "completed", Some("failure"))),
    );

    assert_eq!(None, key.last_decisive);
    assert!(!key.failing);
}

#[test]
fn 其他repo的資料不列入() {
    let input = input([R { repo_id: OTHER_REPO, workflow_id: 77, head_repo_id: OTHER_REPO, ..RUN }])
        .workflows([workflow(CI), WorkflowInfo { repo_id: OTHER_REPO, ..workflow(88) }])
        .pull_requests([PullRequestInfo { repo_id: OTHER_REPO, ..pr(5, FEATURE_BRANCH, "ggg") }]);

    let keys = evaluate(&input, now());

    assert!(keys.is_empty());
    assert!(unknown_workflow_ids(&input).is_empty());
    assert_eq!([CI], *default_branch_seed_candidates(&input, &keys));
    assert!(pull_request_seed_candidates(&input).is_empty());
}

#[test]
fn 結果依種類與workflow排序() {
    let input = input([
        R { id: 2020, conclusion: Some("success"), workflow_id: LINT, ..FEATURE_RUN },
        LINT_SUCCESS,
        R { conclusion: Some("success"), ..FEATURE_RUN },
        R { conclusion: Some("success"), ..RUN },
    ])
    .workflows([workflow(LINT), workflow(CI)])
    .pull_requests([pr(5, FEATURE_BRANCH, "fff")]);

    let order: Vec<_> = evaluate(&input, now()).iter().map(|k| (k.kind, k.key.workflow_id)).collect();

    assert_eq!(
        [
            (KeyKind::DefaultBranch, CI),
            (KeyKind::DefaultBranch, LINT),
            (KeyKind::PullRequestBranch, CI),
            (KeyKind::PullRequestBranch, LINT),
        ],
        *order
    );
}

#[test]
fn 未知workflow依id排序且不重複() {
    let input = input([
        R { id: 1, number: 1, workflow_id: 900, ..RUN },
        R { id: 2, number: 2, workflow_id: 500, ..RUN },
        R { id: 3, number: 3, sha: "bbb", workflow_id: 900, ..RUN },
        R { id: 4, number: 4, sha: "bbb", workflow_id: CI, ..RUN },
    ]);

    assert_eq!([500, 900], *unknown_workflow_ids(&input));
}

#[test]
fn 未知workflow也列為補抓候選() {
    // 只在功能分支上看過這個 workflow，預設分支沒有鍵。
    let input = input([R { workflow_id: 900, branch: Some(FEATURE_BRANCH), ..RUN }]);

    let keys = evaluate(&input, now());

    assert_eq!([CI, 900], *default_branch_seed_candidates(&input, &keys));
}

#[test]
fn 預設分支只有PR事件的run時列為補抓候選() {
    let input = input([R { conclusion: Some("success"), event: "pull_request", ..RUN }]);

    let keys = evaluate(&input, now());

    assert!(keys.is_empty());
    assert_eq!([CI], *default_branch_seed_candidates(&input, &keys));
}

#[test]
fn 超過90天的失敗仍有決定性結論不列為補抓候選() {
    let input = input([R { updated_at: Some(now() - days(120)), ..RUN }]);

    let keys = evaluate(&input, now());

    assert!(default_branch_seed_candidates(&input, &keys).is_empty());
}

#[test]
fn 預設分支空白時不產生預設分支鍵也不補抓() {
    for default_branch in ["", "   "] {
        let mut input = input([R { branch: Some(default_branch), ..RUN }]);
        input.repo.default_branch = default_branch.into();

        let keys = evaluate(&input, now());

        assert!(keys.is_empty());
        assert!(default_branch_seed_candidates(&input, &keys).is_empty());
    }
}

#[test]
fn PR補抓候選依head_sha去重並略過空白sha() {
    let input = input([]).pull_requests([
        pr(7, "feature/b", "same"),
        pr_from(Some(FORK_REPO), pr(5, "feature/a", "same")),
        pr(6, "feature/c", " "),
    ]);

    assert_eq!([5], *numbers(&pull_request_seed_candidates(&input)));
}

#[test]
fn PR補抓比對跨workflow最新建立的run() {
    let input = input([
        // 不同 workflow 的 run_number 不能互相比較，改用 created_at。
        R { id: 1050, number: 50, sha: "old", branch: Some(FEATURE_BRANCH), created_at: Some(now() - hours(3)), ..RUN },
        R {
            id: 2003,
            number: 3,
            sha: "new",
            branch: Some(FEATURE_BRANCH),
            workflow_id: LINT,
            created_at: Some(now() - hours(1)),
            ..RUN
        },
    ])
    .workflows([workflow(CI), workflow(LINT)])
    .pull_requests([pr(5, FEATURE_BRANCH, "new")]);

    assert!(pull_request_seed_candidates(&input).is_empty());
}

#[test]
fn 只有pull_request開頭的事件算PR事件() {
    for (event_name, expected) in [
        ("pull_request", true),
        ("pull_request_target", true),
        ("pull_request_review", true),
        ("pull_request_review_comment", true),
        ("push", false),
        ("schedule", false),
        ("workflow_dispatch", false),
        ("workflow_run", false),
        ("dynamic", false),
        ("", false),
        ("PULL_REQUEST", false),
    ] {
        assert_eq!(expected, is_pull_request_event(event_name), "{event_name}");
    }
}

// ── C# 的測試沒有涵蓋的同分與排序：移植時故意寫錯，翻譯的測試抓不到 ──

#[test]
fn 同一個attempt的updated_at一樣晚時以RunInfo為準() {
    let updated_at = now() - hours(1);
    let stored =
        |conclusion, updated_at| RunAttemptRecord { updated_at, ..attempt(1010, 1, "completed", Some(conclusion)) };
    let run = [R { conclusion: Some("success"), updated_at: Some(updated_at), ..RUN }];

    // 本地存的是失敗、API 回的是成功，時間相同：以 API 回的為準。
    let tied = single(&input(run).attempts(1010, stored("failure", updated_at)));
    assert_eq!(SUCCESS, tied.last_decisive);
    assert!(!tied.failing);

    // 對照：本地那一份晚一個 tick 就換它。
    let newer = single(&input(run).attempts(1010, stored("failure", updated_at + TimeSpan::from_ticks(1))));
    assert_eq!(FAILURE, newer.last_decisive);
    assert!(newer.failing);
}

#[test]
fn PR補抓比對的最新run在created_at相同時取id大的() {
    let created_at = Some(now() - hours(1));
    let older = R { id: 1050, sha: "old", branch: Some(FEATURE_BRANCH), created_at, ..RUN };
    let newer = R { id: 1051, sha: "new", ..older };

    // 清單的先後不影響結果。
    for runs in [[older, newer], [newer, older]] {
        let seeded = |head_sha| {
            numbers(&pull_request_seed_candidates(&input(runs).pull_requests([pr(5, FEATURE_BRANCH, head_sha)])))
        };
        assert!(seeded("new").is_empty());
        assert_eq!([5], *seeded("old"));
    }
}

/// .NET 比的是 UTF-16：🚀 是代理對 D83D DE80，排在 U+FF5E 的 ～ 前面；UTF-8 的順序相反。
#[test]
fn 分支名稱照UTF16的順序排() {
    let branches = ["～wave", "🚀launch"];
    let mut input = input([RUN, NEXT_RUN]);
    input.runs = (1..)
        .zip(branches)
        .map(|(id, branch)| run(R { id, event: "pull_request", branch: Some(branch), ..RUN }))
        .collect();
    input.open_pull_requests = Some((1..).zip(branches).map(|(number, branch)| pr(number, branch, "aaa")).collect());

    let keys = evaluate(&input, now());

    let order: Vec<&str> = keys.iter().map(|key| key.key.head_branch.as_str()).collect();
    assert_eq!(["🚀launch", "～wave"], *order);
}
