//! 輪詢目標的排程（PollScheduler.cs）。

use std::sync::Arc;

use indexmap::IndexMap;

use crate::polling::{RequestPriority, RequestThrottle};
use crate::time::{TimeProvider, TimeSpan};

/// 輪詢目標的種類。順序就是同一個 repo 的多個問題標示排列的順序。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TargetKind {
    Probe,
    RepoList,
    Workflows,
    Runs,
    RunDetail,
    PullRequests,
    DefaultBranchSeed,
    PullRequestSeed,
    StaleCheck,
    OfflineProbe,
}

impl TargetKind {
    pub const ALL: [Self; 10] = [
        Self::Probe,
        Self::RepoList,
        Self::Workflows,
        Self::Runs,
        Self::RunDetail,
        Self::PullRequests,
        Self::DefaultBranchSeed,
        Self::PullRequestSeed,
        Self::StaleCheck,
        Self::OfflineProbe,
    ];

    /// 寫進 error.log 的名稱（C# 列舉的名稱）。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Probe => "Probe",
            Self::RepoList => "RepoList",
            Self::Workflows => "Workflows",
            Self::Runs => "Runs",
            Self::RunDetail => "RunDetail",
            Self::PullRequests => "PullRequests",
            Self::DefaultBranchSeed => "DefaultBranchSeed",
            Self::PullRequestSeed => "PullRequestSeed",
            Self::StaleCheck => "StaleCheck",
            Self::OfflineProbe => "OfflineProbe",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PollTarget {
    pub kind: TargetKind,
    pub repo_id: Option<i64>,
    /// RunDetail 的 run id、DefaultBranchSeed 的 workflow id。
    pub item_id: Option<i64>,
    /// PullRequestSeed 的 head sha。
    pub sha: Option<Arc<str>>,
}

impl PollTarget {
    /// 不屬於任何 repo 的目標。
    pub const fn new(kind: TargetKind) -> Self {
        Self { kind, repo_id: None, item_id: None, sha: None }
    }

    pub const fn repo(kind: TargetKind, repo_id: i64) -> Self {
        Self { kind, repo_id: Some(repo_id), item_id: None, sha: None }
    }

    /// `item_id`：RunDetail 的 run id、DefaultBranchSeed 的 workflow id。
    pub const fn item(kind: TargetKind, repo_id: i64, item_id: i64) -> Self {
        Self { kind, repo_id: Some(repo_id), item_id: Some(item_id), sha: None }
    }

    pub fn pull_request_seed(repo_id: i64, sha: impl Into<Arc<str>>) -> Self {
        Self { kind: TargetKind::PullRequestSeed, repo_id: Some(repo_id), item_id: None, sha: Some(sha.into()) }
    }
}

/// 每個輪詢目標的下次到期時間與優先序（單調時鐘）。
///
/// 到期時間記成「排入時的單調時間戳＋延遲」，系統時間被調整不受影響（spec §3.1），也不會因為延遲很長而溢位。
/// 同一個目標只會有一筆：再排一次就取代原本的到期時間。只在步驟裡使用，所以不必加鎖。
pub struct PollScheduler {
    time: Arc<dyn TimeProvider>,
    /// 依排入順序：引擎會走訪整份排程重排，順序不固定的話送出順序也不固定。移除一律用 `shift_remove`。
    entries: IndexMap<PollTarget, Entry>,
    /// 同一刻排入、同一級、同樣到期的目標，依排入順序。
    sequence: i64,
}

#[derive(Clone, Copy)]
struct Entry {
    scheduled_at: i64,
    delay: TimeSpan,
    priority: RequestPriority,
    sequence: i64,
}

impl PollScheduler {
    pub fn new(time: Arc<dyn TimeProvider>) -> Self {
        Self { time, entries: IndexMap::new(), sequence: 0 }
    }

    /// 排在 `delay` 之後到期（負值當成現在），取代原本的排程。
    pub fn schedule(&mut self, target: PollTarget, delay: TimeSpan, priority: RequestPriority) {
        let now = self.time.timestamp();
        self.insert(target, now, delay.max(TimeSpan::ZERO), priority);
    }

    /// 現在到期。原本就已經到期的目標保留原本的到期時間（老化不歸零），優先序取兩者中較高的。
    pub fn schedule_now(&mut self, target: PollTarget, priority: RequestPriority) {
        let now = self.time.timestamp();
        if let Some(existing) = self.entries.get_mut(&target)
            && overdue(self.time.as_ref(), existing, now).is_some()
        {
            existing.priority = existing.priority.min(priority);
            return;
        }

        self.insert(target, now, TimeSpan::ZERO, priority);
    }

    pub fn remove(&mut self, target: &PollTarget) {
        self.entries.shift_remove(target);
    }

    pub fn remove_repo(&mut self, repo_id: i64) {
        self.remove_where(|target| target.repo_id == Some(repo_id));
    }

    /// 取出一個已到期的目標：依 [`RequestThrottle::aged`] 後的優先序，再依到期先後。沒有回 `None`。
    ///
    /// 老化看的是已經到期多久（spec §6.3「排隊每滿 PriorityAgingStep」）；同一級時到期越久的先送。
    pub fn take_next_due(&mut self) -> Option<PollTarget> {
        let now = self.time.timestamp();
        let (index, _) = self
            .entries
            .values()
            .enumerate()
            .filter_map(|(index, entry)| {
                let overdue = overdue(self.time.as_ref(), entry, now)?;
                Some((
                    index,
                    (RequestThrottle::aged(entry.priority, overdue), std::cmp::Reverse(overdue), entry.sequence),
                ))
            })
            .min_by_key(|(_, order)| *order)?;
        self.entries.shift_remove_index(index).map(|(target, _)| target)
    }

    /// 離最早到期的目標還有多久；已經有到期的回 0，沒有任何排程回 `None`。
    pub fn time_until_next_due(&self) -> Option<TimeSpan> {
        let now = self.time.timestamp();
        self.entries.values().map(|entry| self.remaining(entry, now)).min()
    }

    /// 目前排著的所有目標，依排入順序。是一份複本：走訪途中可以照常重排。
    pub fn scheduled(&self) -> Vec<PollTarget> {
        self.entries.keys().cloned().collect()
    }

    pub fn contains(&self, target: &PollTarget) -> bool {
        self.entries.contains_key(target)
    }

    /// 這個目標還要多久到期；不在排程裡回 `None`。
    pub fn time_until_due(&self, target: &PollTarget) -> Option<TimeSpan> {
        self.entries.get(target).map(|entry| self.remaining(entry, self.time.timestamp()))
    }

    pub fn priority_of(&self, target: &PollTarget) -> Option<RequestPriority> {
        self.entries.get(target).map(|entry| entry.priority)
    }

    /// 只在這個目標已到期時取出它（離線時只放行 E10 探測用）。
    pub fn try_take_if_due(&mut self, target: &PollTarget) -> bool {
        let now = self.time.timestamp();
        let due = self.entries.get(target).is_some_and(|entry| overdue(self.time.as_ref(), entry, now).is_some());
        if due {
            self.entries.shift_remove(target);
        }
        due
    }

    pub fn remove_where(&mut self, mut predicate: impl FnMut(&PollTarget) -> bool) {
        self.entries.retain(|target, _| !predicate(target));
    }

    fn insert(&mut self, target: PollTarget, now: i64, delay: TimeSpan, priority: RequestPriority) {
        self.entries.insert(target, Entry { scheduled_at: now, delay, priority, sequence: self.sequence });
        self.sequence += 1;
    }

    fn remaining(&self, entry: &Entry, now: i64) -> TimeSpan {
        (entry.delay - self.time.elapsed_between(entry.scheduled_at, now)).max(TimeSpan::ZERO)
    }
}

/// 已到期多久；還沒到期回 `None`。
fn overdue(time: &dyn TimeProvider, entry: &Entry, now: i64) -> Option<TimeSpan> {
    let elapsed = time.elapsed_between(entry.scheduled_at, now);
    (elapsed >= entry.delay).then(|| elapsed - entry.delay)
}
