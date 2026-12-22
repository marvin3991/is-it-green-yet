//! 選出「要追蹤的 run」並判定每個鍵（Tracking/TrackedRunSelector.cs；spec §7.2）。純函式，不碰 I/O；牆鐘由呼叫端傳入。
//! 只處理 [`RepoTrackingInput::repo`] 自己的資料：repo_id 不符的 run、workflow、PR 一律略過。

use std::cmp::Ordering;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use super::run_state_mapper::category_of;
use super::tracking_key::{KeyEvaluation, KeyKind, RepoTrackingInput, TrackingKey};
use crate::is_blank;
use crate::models::{PullRequestInfo, RepoInfo, RunAttemptRecord, RunCategory, RunInfo};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tuning;

/// pull_request、pull_request_target、pull_request_review、pull_request_review_comment 共用的前綴（spec §7.2 規則 1、Q26）。
const PULL_REQUEST_EVENT_PREFIX: &str = "pull_request";

/// lastDecisive 是失敗、但那一組最晚的 updated_at 超過這個時間時，不算 failing（Q6）。
const TRACKED_FAILURE_MAX_AGE: TimeSpan = TimeSpan::from_days(tuning::TRACKED_FAILURE_MAX_AGE_DAYS);

type AttemptsByRun = HashMap<i64, Vec<RunAttemptRecord>>;

/// 由新到舊：run_number 大的在前；資料異常時再依 created_at、id。
fn newest_first(a: &RunInfo, b: &RunInfo) -> Ordering {
    b.run_number.cmp(&a.run_number).then_with(|| b.created_at.cmp(&a.created_at)).then_with(|| b.id.cmp(&a.id))
}

pub fn evaluate(input: &RepoTrackingInput, now: DateTimeOffset) -> Vec<KeyEvaluation> {
    let repo = &input.repo;
    let runs = repo_runs(input);
    let tracked_workflows = tracked_workflow_ids(input, &runs);
    let pull_request_branches = open_pull_request_branches(input);
    let mut buckets: HashMap<(i64, i64, &str), Vec<&Arc<RunInfo>>> = HashMap::new();

    for &run in &runs {
        // head_branch 是 None 的 run 不屬於任何鍵；只看 active（或還不認得）的 workflow。
        let Some(branch) = run.head_branch.as_deref() else {
            continue;
        };
        if !tracked_workflows.contains(&run.workflow_id) {
            continue;
        }

        // 規則 2：開啟中 PR 的分支不論事件都算；規則 1：預設分支排除 pull_request 開頭的事件。
        let on_pull_request_branch = pull_request_branches.contains(&(run.head_repo_id, branch));
        let counts_for_default_branch =
            is_default_branch(repo, run.head_repo_id, branch) && !is_pull_request_event(&run.event);
        if on_pull_request_branch || counts_for_default_branch {
            buckets.entry((run.workflow_id, run.head_repo_id, branch)).or_default().push(run);
        }
    }

    // HashMap 的走訪順序不固定；鍵不重複，所以排序之後的順序是唯一的。
    let mut keys: Vec<KeyEvaluation> = buckets
        .into_iter()
        .map(|((workflow_id, head_repo_id, branch), runs)| {
            let key = TrackingKey { repo_id: repo.id, workflow_id, head_repo_id, head_branch: branch.to_owned() };
            evaluate_key(kind_of(repo, &key), key, &runs, &input.attempts_by_run, now)
        })
        .collect();
    keys.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.key.workflow_id.cmp(&b.key.workflow_id))
            .then_with(|| a.key.head_repo_id.cmp(&b.key.head_repo_id))
            .then_with(|| ordinal(&a.key.head_branch, &b.key.head_branch))
    });
    keys
}

/// `StringComparer.Ordinal`：比的是 UTF-16。U+FFFF 以上的字元遇到 U+E000～U+FFFF 的字元時，順序和 `str` 的比較（UTF-8）相反。
fn ordinal(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// 以 `pull_request` 開頭的事件（pull_request、pull_request_target…）不算預設分支的 run。
pub fn is_pull_request_event(event_name: &str) -> bool {
    event_name.starts_with(PULL_REQUEST_EVENT_PREFIX)
}

/// run 用到、但本地 workflow 清單裡沒有的 workflow_id（先當成 active，並排 E3）。由小到大。
pub fn unknown_workflow_ids(input: &RepoTrackingInput) -> Vec<i64> {
    let known = known_workflow_states(input);
    unknown_ids(&repo_runs(input), &known).into_iter().collect()
}

/// 需要用 E5 補抓預設分支 run 的 workflow id。由小到大。
pub fn default_branch_seed_candidates(input: &RepoTrackingInput, keys: &[KeyEvaluation]) -> Vec<i64> {
    // 沒有預設分支可查時，E5 的 branch= 沒有意義。
    if is_blank(&input.repo.default_branch) {
        return Vec::new();
    }

    // spec §4.2 E5：本地沒有任何預設分支 run，或找不到 lastDecisive（只有未完成、灰色或未知）時補抓。
    let decided: HashSet<i64> = keys
        .iter()
        .filter(|k| k.kind == KeyKind::DefaultBranch && k.key.repo_id == input.repo.id && k.last_decisive.is_some())
        .map(|k| k.key.workflow_id)
        .collect();
    tracked_workflow_ids(input, &repo_runs(input)).into_iter().filter(|id| !decided.contains(id)).collect()
}

/// 需要用 head_sha 補抓的開啟中 PR。
pub fn pull_request_seed_candidates(input: &RepoTrackingInput) -> Vec<PullRequestInfo> {
    let runs = repo_runs(input);
    let mut pull_requests: Vec<&PullRequestInfo> = repo_pull_requests(input).collect();
    pull_requests.sort_by_key(|pr| pr.number);

    let mut seen_shas = HashSet::new();
    let mut candidates = Vec::new();
    for pr in pull_requests {
        // 來源 repo 不明的 PR 無法和 run 比對；空白的 sha 無法補抓。
        let Some(head_repo_id) = pr.head_repo_id else {
            continue;
        };
        if is_blank(&pr.head_sha) {
            continue;
        }

        // 不同 workflow 的 run_number 不能互相比較，跨 workflow 的「最新」用 created_at，一樣時取 id 大的。
        let latest = runs
            .iter()
            .filter(|r| r.head_repo_id == head_repo_id && r.head_branch.as_ref() == Some(&pr.head_ref))
            .max_by_key(|r| (r.created_at, r.id));
        let needs_seed = latest.is_none_or(|run| run.head_sha != pr.head_sha);

        // 每個 head sha 只需要補抓一次。
        if needs_seed && seen_shas.insert(pr.head_sha.as_str()) {
            candidates.push(pr.clone());
        }
    }

    candidates
}

fn evaluate_key(
    kind: KeyKind,
    key: TrackingKey,
    runs: &[&Arc<RunInfo>],
    attempts_by_run: &AttemptsByRun,
    now: DateTimeOffset,
) -> KeyEvaluation {
    // 依 head_sha 分組，組內與組間都由新到舊；組序看組內最大的 run_number。先排好再分組，兩種順序就都對。
    let mut sorted = runs.to_vec();
    sorted.sort_by(|a, b| newest_first(a, b));
    let mut groups: Vec<Vec<&Arc<RunInfo>>> = Vec::new();
    for run in sorted {
        match groups.iter_mut().find(|group| group[0].head_sha == run.head_sha) {
            Some(group) => group.push(run),
            None => groups.push(vec![run]),
        }
    }

    let latest = Arc::clone(groups[0][0]);
    let latest_category = attempt_categories_newest_first(&latest, attempts_by_run)[0];
    let pending = matches!(latest_category, RunCategory::Pending | RunCategory::Waiting);

    for group in &groups {
        // 組內任一 run 是失敗就算失敗；否則有成功就算成功；整組都沒有決定性結論就往下一組找。
        let conclusions: Vec<_> = group.iter().filter_map(|run| decisive_category(run, attempts_by_run)).collect();
        let decisive = if conclusions.contains(&RunCategory::Failure) {
            RunCategory::Failure
        } else if conclusions.contains(&RunCategory::Success) {
            RunCategory::Success
        } else {
            continue;
        };

        let decisive_at = group.iter().map(|run| run.updated_at).max();
        let failing =
            decisive == RunCategory::Failure && decisive_at.is_some_and(|at| now - at <= TRACKED_FAILURE_MAX_AGE);
        return KeyEvaluation {
            key,
            kind,
            latest,
            pending,
            last_decisive: Some(decisive),
            last_decisive_group_run_ids: group.iter().map(|run| run.id).collect(),
            last_decisive_at: decisive_at,
            failing,
        };
    }

    KeyEvaluation {
        key,
        kind,
        latest,
        pending,
        last_decisive: None,
        last_decisive_group_run_ids: Vec::new(),
        last_decisive_at: None,
        failing: false,
    }
}

/// run 的決定性結論：由新到舊看 attempt，取第一個成功或失敗；灰色與未完成的 attempt 跳過（Q9）。
fn decisive_category(run: &RunInfo, attempts_by_run: &AttemptsByRun) -> Option<RunCategory> {
    attempt_categories_newest_first(run, attempts_by_run)
        .into_iter()
        .find(|category| matches!(category, RunCategory::Success | RunCategory::Failure))
}

/// 本地保存的 attempt 加上 `RunInfo` 本身（API 回傳的最新 attempt），依 attempt 由新到舊。只留判定類別，其他欄位用不到。
/// 同一個 attempt 有兩份時取 updated_at 較晚的；一樣晚時以 `RunInfo` 為準。
fn attempt_categories_newest_first(run: &RunInfo, attempts_by_run: &AttemptsByRun) -> Vec<RunCategory> {
    let mut by_attempt: BTreeMap<i32, (DateTimeOffset, RunCategory)> = BTreeMap::new();
    let recorded = attempts_by_run.get(&run.id).into_iter().flatten();
    for attempt in recorded.filter(|attempt| attempt.run_id == run.id) {
        let category = category_of(attempt.status.as_deref(), attempt.conclusion.as_deref());
        let entry = by_attempt.entry(attempt.attempt).or_insert((attempt.updated_at, category));
        if attempt.updated_at > entry.0 {
            *entry = (attempt.updated_at, category);
        }
    }

    let current = category_of(run.status.as_deref(), run.conclusion.as_deref());
    let entry = by_attempt.entry(run.run_attempt).or_insert((run.updated_at, current));
    if run.updated_at >= entry.0 {
        *entry = (run.updated_at, current);
    }

    by_attempt.into_values().rev().map(|(_, category)| category).collect()
}

fn kind_of(repo: &RepoInfo, key: &TrackingKey) -> KeyKind {
    if is_default_branch(repo, key.head_repo_id, &key.head_branch) {
        KeyKind::DefaultBranch
    } else {
        KeyKind::PullRequestBranch
    }
}

/// 規則 1 的分支條件：分支是預設分支，而且來源 repo 是自己（排除 fork 的同名分支）。
fn is_default_branch(repo: &RepoInfo, head_repo_id: i64, head_branch: &str) -> bool {
    !is_blank(&repo.default_branch) && head_repo_id == repo.id && head_branch == repo.default_branch
}

/// 這個 repo 的 run；同一個 id 出現多次時取 attempt 較新（再來是 updated_at 較晚）的那一份。順序不固定，由呼叫端排序。
fn repo_runs(input: &RepoTrackingInput) -> Vec<&Arc<RunInfo>> {
    let mut by_id: HashMap<i64, &Arc<RunInfo>> = HashMap::new();
    for run in input.runs.iter().filter(|r| r.repo_id == input.repo.id) {
        match by_id.entry(run.id) {
            Entry::Vacant(slot) => {
                slot.insert(run);
            }
            Entry::Occupied(mut slot) => {
                if is_newer_snapshot(run, slot.get()) {
                    slot.insert(run);
                }
            }
        }
    }

    by_id.into_values().collect()
}

fn is_newer_snapshot(candidate: &RunInfo, existing: &RunInfo) -> bool {
    (candidate.run_attempt, candidate.updated_at) > (existing.run_attempt, existing.updated_at)
}

fn repo_pull_requests(input: &RepoTrackingInput) -> impl Iterator<Item = &PullRequestInfo> {
    input.open_pull_requests.iter().flatten().filter(|pr| pr.repo_id == input.repo.id)
}

/// 規則 2 的 (head.repo.id, head.ref)；`open_pull_requests` 是 `None`（PR 追蹤停用）時是空集合。
/// 來源 repo 不明的 PR 無法精確比對，不產生鍵。
fn open_pull_request_branches(input: &RepoTrackingInput) -> HashSet<(i64, &str)> {
    repo_pull_requests(input).filter_map(|pr| Some((pr.head_repo_id?, pr.head_ref.as_str()))).collect()
}

/// 本地 workflow 清單裡的 id 與是否 active。
fn known_workflow_states(input: &RepoTrackingInput) -> HashMap<i64, bool> {
    let mut states = HashMap::new();
    for workflow in input.workflows.iter().filter(|w| w.repo_id == input.repo.id) {
        *states.entry(workflow.id).or_insert(false) |= workflow.is_active();
    }
    states
}

fn unknown_ids(runs: &[&Arc<RunInfo>], known: &HashMap<i64, bool>) -> BTreeSet<i64> {
    runs.iter().map(|run| run.workflow_id).filter(|id| !known.contains_key(id)).collect()
}

/// 要追蹤的 workflow：active 的，加上還不認得的（先當成 active，spec §7.2）。
fn tracked_workflow_ids(input: &RepoTrackingInput, runs: &[&Arc<RunInfo>]) -> BTreeSet<i64> {
    let known = known_workflow_states(input);
    let mut tracked = unknown_ids(runs, &known);
    tracked.extend(known.iter().filter(|(_, active)| **active).map(|(id, _)| *id));
    tracked
}
