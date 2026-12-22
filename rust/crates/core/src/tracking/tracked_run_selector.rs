//! Tracking/TrackedRunSelector.cs (spec §7.2). Pure functions; the caller passes the clock.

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

const PULL_REQUEST_EVENT_PREFIX: &str = "pull_request";

const TRACKED_FAILURE_MAX_AGE: TimeSpan = TimeSpan::from_days(tuning::TRACKED_FAILURE_MAX_AGE_DAYS);

type AttemptsByRun = HashMap<i64, Vec<RunAttemptRecord>>;

/// Highest run_number first; created_at and id only matter for odd data.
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
        // A run without head_branch belongs to no key.
        let Some(branch) = run.head_branch.as_deref() else {
            continue;
        };
        if !tracked_workflows.contains(&run.workflow_id) {
            continue;
        }

        // Rule 2: every event counts on the branch of an open PR.
        // Rule 1: the default branch ignores pull_request events.
        let on_pull_request_branch = pull_request_branches.contains(&(run.head_repo_id, branch));
        let counts_for_default_branch =
            is_default_branch(repo, run.head_repo_id, branch) && !is_pull_request_event(&run.event);
        if on_pull_request_branch || counts_for_default_branch {
            buckets.entry((run.workflow_id, run.head_repo_id, branch)).or_default().push(run);
        }
    }

    let mut keys: Vec<KeyEvaluation> = buckets
        .into_iter()
        .map(|((workflow_id, head_repo_id, branch), runs)| {
            let kind = if is_default_branch(repo, head_repo_id, branch) {
                KeyKind::DefaultBranch
            } else {
                KeyKind::PullRequestBranch
            };
            let key = TrackingKey { repo_id: repo.id, workflow_id, head_repo_id, head_branch: branch.to_owned() };
            evaluate_key(key, kind, &runs, &input.attempts_by_run, now)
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

/// StringComparer.Ordinal: UTF-16 code units, which is not the UTF-8 byte order of `str::cmp`
/// when a character above U+FFFF meets one from U+E000 to U+FFFF.
fn ordinal(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// pull_request, pull_request_target and so on do not count for the default branch.
pub fn is_pull_request_event(event_name: &str) -> bool {
    event_name.starts_with(PULL_REQUEST_EVENT_PREFIX)
}

/// workflow_ids that runs use but the local workflow list does not have.
pub fn unknown_workflow_ids(input: &RepoTrackingInput) -> Vec<i64> {
    let known = known_workflow_states(input);
    unknown_ids(&repo_runs(input), &known).into_iter().collect()
}

/// Workflows whose default branch runs must be fetched with E5.
pub fn default_branch_seed_candidates(input: &RepoTrackingInput, keys: &[KeyEvaluation]) -> Vec<i64> {
    if is_blank(&input.repo.default_branch) {
        return Vec::new();
    }

    let decided: HashSet<i64> = keys
        .iter()
        .filter(|k| k.kind == KeyKind::DefaultBranch && k.key.repo_id == input.repo.id && k.last_decisive.is_some())
        .map(|k| k.key.workflow_id)
        .collect();
    tracked_workflow_ids(input, &repo_runs(input)).into_iter().filter(|id| !decided.contains(id)).collect()
}

/// Open PRs whose head_sha has no local run yet.
pub fn pull_request_seed_candidates(input: &RepoTrackingInput) -> Vec<PullRequestInfo> {
    let runs = repo_runs(input);
    let mut pull_requests: Vec<&PullRequestInfo> = repo_pull_requests(input).collect();
    pull_requests.sort_by_key(|pr| pr.number);

    let mut seen_shas = HashSet::new();
    let mut candidates = Vec::new();
    for pr in pull_requests {
        // Unknown source repo cannot be matched with runs; a blank sha cannot be fetched.
        let Some(head_repo_id) = pr.head_repo_id else {
            continue;
        };
        if is_blank(&pr.head_sha) {
            continue;
        }

        // run_number is not comparable between workflows, so "latest" uses created_at.
        let latest = runs
            .iter()
            .filter(|r| r.head_repo_id == head_repo_id && r.head_branch.as_ref() == Some(&pr.head_ref))
            .max_by_key(|r| (r.created_at, r.id));
        let needs_seed = latest.is_none_or(|run| run.head_sha != pr.head_sha);
        if needs_seed && seen_shas.insert(pr.head_sha.as_str()) {
            candidates.push(pr.clone());
        }
    }

    candidates
}

fn evaluate_key(
    key: TrackingKey,
    kind: KeyKind,
    runs: &[&Arc<RunInfo>],
    attempts_by_run: &AttemptsByRun,
    now: DateTimeOffset,
) -> KeyEvaluation {
    // Group by head_sha; newest first inside a group and between groups.
    let mut sorted = runs.to_vec();
    sorted.sort_by(|a, b| newest_first(a, b));
    let mut groups: Vec<Vec<&Arc<RunInfo>>> = Vec::new();
    for run in sorted {
        match groups.iter_mut().find(|g| g[0].head_sha == run.head_sha) {
            Some(group) => group.push(run),
            None => groups.push(vec![run]),
        }
    }

    let latest = Arc::clone(groups[0][0]);
    let pending =
        matches!(latest_attempt_category(&latest, attempts_by_run), RunCategory::Pending | RunCategory::Waiting);

    for group in &groups {
        // One failure makes the group a failure, else one success makes it a success.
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

fn latest_attempt_category(run: &RunInfo, attempts_by_run: &AttemptsByRun) -> RunCategory {
    attempt_categories_newest_first(run, attempts_by_run)[0]
}

/// The first success or failure from the newest attempt back; gray and unfinished are skipped.
fn decisive_category(run: &RunInfo, attempts_by_run: &AttemptsByRun) -> Option<RunCategory> {
    attempt_categories_newest_first(run, attempts_by_run)
        .into_iter()
        .find(|category| matches!(category, RunCategory::Success | RunCategory::Failure))
}

/// Stored attempts plus the run itself. When both have the same attempt the later updated_at
/// wins, and the run wins a tie.
fn attempt_categories_newest_first(run: &RunInfo, attempts_by_run: &AttemptsByRun) -> Vec<RunCategory> {
    let mut by_attempt: BTreeMap<i32, (DateTimeOffset, RunCategory)> = BTreeMap::new();
    let recorded = attempts_by_run.get(&run.id).into_iter().flatten();
    for attempt in recorded.filter(|a| a.run_id == run.id) {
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

/// The branch is the default branch of this repo itself, not of a fork.
fn is_default_branch(repo: &RepoInfo, head_repo_id: i64, head_branch: &str) -> bool {
    !is_blank(&repo.default_branch) && head_repo_id == repo.id && head_branch == repo.default_branch
}

/// Runs of this repo; for a repeated id the newer attempt wins, then the later updated_at.
fn repo_runs(input: &RepoTrackingInput) -> Vec<&Arc<RunInfo>> {
    let mut by_id: HashMap<i64, &Arc<RunInfo>> = HashMap::new();
    for run in input.runs.iter().filter(|r| r.repo_id == input.repo.id) {
        match by_id.entry(run.id) {
            Entry::Vacant(slot) => {
                slot.insert(run);
            }
            Entry::Occupied(mut slot) => {
                let existing = slot.get();
                if (run.run_attempt, run.updated_at) > (existing.run_attempt, existing.updated_at) {
                    slot.insert(run);
                }
            }
        }
    }

    by_id.into_values().collect()
}

fn repo_pull_requests(input: &RepoTrackingInput) -> impl Iterator<Item = &PullRequestInfo> {
    input.open_pull_requests.iter().flatten().filter(|pr| pr.repo_id == input.repo.id)
}

/// (head.repo.id, head.ref) of open PRs; a PR with an unknown source repo gives no key.
fn open_pull_request_branches(input: &RepoTrackingInput) -> HashSet<(i64, &str)> {
    repo_pull_requests(input).filter_map(|pr| Some((pr.head_repo_id?, pr.head_ref.as_str()))).collect()
}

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

/// Active workflows plus unknown ones, which count as active at first.
fn tracked_workflow_ids(input: &RepoTrackingInput, runs: &[&Arc<RunInfo>]) -> BTreeSet<i64> {
    let known = known_workflow_states(input);
    let mut tracked = unknown_ids(runs, &known);
    tracked.extend(known.iter().filter(|(_, active)| **active).map(|(id, _)| *id));
    tracked
}
