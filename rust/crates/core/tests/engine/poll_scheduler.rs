//! PollSchedulerTests.cs。

use std::collections::HashSet;
use std::sync::Arc;

use iigy_core::engine::{PollScheduler, PollTarget, TargetKind};
use iigy_core::polling::RequestPriority;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::ManualClock;

const RUNS_2001: PollTarget = PollTarget::repo(TargetKind::Runs, 2001);
const RUNS_2002: PollTarget = PollTarget::repo(TargetKind::Runs, 2002);
const PULLS_2001: PollTarget = PollTarget::repo(TargetKind::PullRequests, 2001);
const PROBE: PollTarget = PollTarget::new(TargetKind::Probe);
const REPO_LIST: PollTarget = PollTarget::new(TargetKind::RepoList);

fn start() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO)
}

fn create() -> (Arc<ManualClock>, PollScheduler) {
    let time = ManualClock::new(start());
    let scheduler = PollScheduler::new(time.clone());
    (time, scheduler)
}

#[test]
fn 到期才取出() {
    let (time, mut scheduler) = create();
    scheduler.schedule(RUNS_2001, TimeSpan::from_secs(30), RequestPriority::RunsPoll);

    assert_eq!(scheduler.take_next_due(), None);
    assert_eq!(scheduler.time_until_next_due(), Some(TimeSpan::from_secs(30)));

    time.advance(TimeSpan::from_secs(29));
    assert_eq!(scheduler.take_next_due(), None);
    assert_eq!(scheduler.time_until_next_due(), Some(TimeSpan::from_secs(1)));

    time.advance(TimeSpan::from_secs(1));
    assert_eq!(scheduler.time_until_next_due(), Some(TimeSpan::ZERO));
    assert_eq!(scheduler.take_next_due(), Some(RUNS_2001));

    // 取出後就不在排程裡，不會再被取出第二次。
    assert!(scheduler.scheduled().is_empty());
    assert_eq!(scheduler.take_next_due(), None);
    assert_eq!(scheduler.time_until_next_due(), None);
}

#[test]
fn 到期時間只看單調時鐘() {
    let (time, mut scheduler) = create();
    scheduler.schedule(RUNS_2001, TimeSpan::from_secs(30), RequestPriority::RunsPoll);

    // 牆鐘往回調一小時、單調時鐘照走：排程照常到期（spec §15）。
    time.set_utc_now(start() - TimeSpan::from_hours(1));
    time.advance_monotonic(TimeSpan::from_secs(30));

    assert_eq!(scheduler.take_next_due(), Some(RUNS_2001));
}

#[test]
fn 同時到期依優先序() {
    let (_, mut scheduler) = create();
    let workflows = PollTarget::repo(TargetKind::Workflows, 2001);

    scheduler.schedule_now(workflows.clone(), RequestPriority::Maintenance);
    scheduler.schedule_now(PULLS_2001, RequestPriority::PullRequests);
    scheduler.schedule_now(PROBE, RequestPriority::Probe);
    scheduler.schedule_now(RUNS_2001, RequestPriority::RunningRepo);

    assert_eq!(scheduler.take_next_due(), Some(RUNS_2001));
    assert_eq!(scheduler.take_next_due(), Some(PROBE));
    assert_eq!(scheduler.take_next_due(), Some(PULLS_2001));
    assert_eq!(scheduler.take_next_due(), Some(workflows));
    assert_eq!(scheduler.take_next_due(), None);
}

#[test]
fn 同一級時到期越久的先送() {
    let (time, mut scheduler) = create();

    scheduler.schedule_now(RUNS_2001, RequestPriority::RunsPoll);
    time.advance(TimeSpan::from_secs(10));
    scheduler.schedule_now(RUNS_2002, RequestPriority::RunsPoll);

    assert_eq!(scheduler.take_next_due(), Some(RUNS_2001));
    assert_eq!(scheduler.take_next_due(), Some(RUNS_2002));
}

#[test]
fn 老化後低優先序先於新的高優先序() {
    let (time, mut scheduler) = create();

    // 第 7 級的 repo 清單已經排隊 5 分鐘：每滿 PriorityAgingStep 升一級，最高升到第 2 級（spec §6.3）。
    scheduler.schedule_now(REPO_LIST, RequestPriority::Maintenance);
    time.advance(tuning::PRIORITY_AGING_STEP * 5.0);
    scheduler.schedule_now(PROBE, RequestPriority::Probe);

    assert_eq!(scheduler.take_next_due(), Some(REPO_LIST));
    assert_eq!(scheduler.take_next_due(), Some(PROBE));
}

#[test]
fn 老化不足時高優先序先送() {
    let (time, mut scheduler) = create();

    scheduler.schedule_now(REPO_LIST, RequestPriority::Maintenance);
    time.advance(tuning::PRIORITY_AGING_STEP - TimeSpan::from_secs(1));
    scheduler.schedule_now(PROBE, RequestPriority::Probe);

    assert_eq!(scheduler.take_next_due(), Some(PROBE));
    assert_eq!(scheduler.take_next_due(), Some(REPO_LIST));
}

#[test]
fn 重新排程會取代原本的到期時間() {
    let (_, mut scheduler) = create();

    scheduler.schedule(RUNS_2001, TimeSpan::from_secs(300), RequestPriority::RunsPoll);
    scheduler.schedule_now(RUNS_2001, RequestPriority::PushedRepo);

    assert_eq!(scheduler.scheduled().len(), 1);
    assert_eq!(scheduler.take_next_due(), Some(RUNS_2001));
}

#[test]
fn remove_repo移除該repo所有目標() {
    let (_, mut scheduler) = create();
    let repo_2001 = [
        RUNS_2001,
        PULLS_2001,
        PollTarget::repo(TargetKind::Workflows, 2001),
        PollTarget::item(TargetKind::RunDetail, 2001, 9001),
        PollTarget::item(TargetKind::DefaultBranchSeed, 2001, 161335),
        PollTarget::pull_request_seed(2001, "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d"),
    ];

    for target in repo_2001 {
        scheduler.schedule(target, TimeSpan::from_secs(60), RequestPriority::RunsPoll);
    }

    scheduler.schedule(RUNS_2002, TimeSpan::from_secs(60), RequestPriority::RunsPoll);
    scheduler.schedule(PROBE, TimeSpan::from_secs(30), RequestPriority::Probe);

    scheduler.remove_repo(2001);

    assert_eq!(HashSet::from([RUNS_2002, PROBE]), scheduler.scheduled().into_iter().collect());

    scheduler.remove(&PROBE);
    assert_eq!(scheduler.scheduled(), [RUNS_2002]);
}

/// 移植新增：C# 版靠 `Dictionary` 走訪的順序，Rust 版要自己保證（重排整份排程時，順序決定同時到期的先後）。
#[test]
fn 走訪排程依排入順序而且移除與重排不改變其他目標的順序() {
    let (_, mut scheduler) = create();
    for target in [RUNS_2001, PULLS_2001, PROBE, RUNS_2002] {
        scheduler.schedule(target, TimeSpan::from_secs(60), RequestPriority::RunsPoll);
    }

    scheduler.remove(&RUNS_2001);
    scheduler.schedule(PULLS_2001, TimeSpan::from_secs(5), RequestPriority::RunsPoll);

    assert_eq!(scheduler.scheduled(), [PULLS_2001, PROBE, RUNS_2002]);
}
