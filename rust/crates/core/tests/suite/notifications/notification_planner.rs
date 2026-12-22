//! Notifications/NotificationPlannerTests.cs 與 FakeNotifiedStore.cs。

use std::sync::{Arc, Mutex};

use iigy_core::models::{RunAttemptRecord, RunCategory, RunInfo};
use iigy_core::notifications::NotificationKind::{self, MyRunSucceeded, TrackedFailure, WatchedRunDone};
use iigy_core::notifications::{
    CompletionObservation, NotificationOptions, NotificationPlanner, NotifiedStore, PlannedNotification,
};
use iigy_core::time::DateTimeOffset;
use iigy_core::tracking::map_run;
use iigy_core::{CoreError, Result};

use crate::tracking::samples::{hours, mins, some, template_run};

const REPO_ID: i64 = 2001;
const OTHER_REPO_ID: i64 = 2002;
const MY_USER_ID: i64 = 501;
const OTHER_USER_ID: i64 = 502;
const REPO_FULL_NAME: &str = "octo-org/sample-app";

const ALL_ON: NotificationOptions =
    NotificationOptions { tracked_failure: true, my_run_succeeded: true, watched_run_done: true };

/// 程式啟動時間，也是每個 repo 預設的時間界線 T0（spec §9.3）。
fn t0() -> DateTimeOffset {
    crate::tracking::samples::now()
}

fn now() -> DateTimeOffset {
    t0() + hours(1)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NotifiedEntry {
    run_id: i64,
    run_attempt: i32,
    conclusion: String,
    kind: Option<NotificationKind>,
    suppressed: bool,
    at: DateTimeOffset,
}

fn entry(conclusion: &str, kind: NotificationKind, suppressed: bool) -> NotifiedEntry {
    NotifiedEntry {
        run_id: 1001,
        run_attempt: 1,
        conclusion: conclusion.into(),
        kind: Some(kind),
        suppressed,
        at: now(),
    }
}

/// 手寫的假 notified 表：只放在記憶體，但同一個實例可以交給新的 `NotificationPlanner`，模擬重啟後讀回 DB。
/// 和 DB 的主鍵一樣，同一組 (run_id, run_attempt, conclusion) 重複寫入直接回錯誤，抓出重複 add。
#[derive(Default)]
struct FakeNotifiedStore {
    entries: Mutex<Vec<NotifiedEntry>>,
}

impl FakeNotifiedStore {
    fn entries(&self) -> Vec<NotifiedEntry> {
        self.entries.lock().unwrap().clone()
    }
}

impl NotifiedStore for FakeNotifiedStore {
    fn contains(&self, run_id: i64, run_attempt: i32, conclusion: &str) -> Result<bool> {
        let key = (run_id, run_attempt, conclusion);
        Ok(self.entries().iter().any(|e| (e.run_id, e.run_attempt, e.conclusion.as_str()) == key))
    }

    fn add(
        &self,
        run_id: i64,
        run_attempt: i32,
        conclusion: &str,
        kind: Option<NotificationKind>,
        suppressed: bool,
        at: DateTimeOffset,
    ) -> Result<()> {
        if self.contains(run_id, run_attempt, conclusion)? {
            let message = format!("重複寫入 notified：({run_id}, {run_attempt}, {conclusion})");
            return Err(CoreError::InvalidOperation(message));
        }
        let conclusion = conclusion.to_owned();
        self.entries.lock().unwrap().push(NotifiedEntry { run_id, run_attempt, conclusion, kind, suppressed, at });
        Ok(())
    }
}

fn new_planner() -> (Arc<FakeNotifiedStore>, NotificationPlanner) {
    let store = Arc::new(FakeNotifiedStore::default());
    (store.clone(), NotificationPlanner::new(store))
}

/// 界線之後完成、別人觸發的失敗；各測試用 `..` 改出需要的欄位。
fn base_run() -> RunInfo {
    RunInfo {
        id: 1001,
        repo_id: REPO_ID,
        workflow_id: 3001,
        run_number: 42,
        display_title: "修正登入流程".into(),
        status: some("completed"),
        conclusion: some("failure"),
        head_sha: "0123456789abcdef0123456789abcdef01234567".into(),
        head_repo_id: REPO_ID,
        actor_id: Some(OTHER_USER_ID),
        run_started_at: Some(t0() + mins(20)),
        created_at: t0() + mins(20),
        updated_at: t0() + mins(30),
        html_url: "https://github.com/octo-org/sample-app/actions/runs/1001".into(),
        ..template_run()
    }
}

fn concluded(conclusion: &str) -> RunInfo {
    RunInfo { conclusion: some(conclusion), ..base_run() }
}

fn with_state(status: Option<&str>, conclusion: Option<&str>) -> RunInfo {
    RunInfo { status: status.map(str::to_owned), conclusion: conclusion.map(str::to_owned), ..base_run() }
}

fn observe(run: RunInfo, is_tracked: bool, is_watched: bool) -> CompletionObservation {
    CompletionObservation {
        state: map_run(&run),
        run: Arc::new(run),
        repo_full_name: REPO_FULL_NAME.into(),
        is_tracked,
        is_watched,
    }
}

fn tracked(run: RunInfo) -> CompletionObservation {
    observe(run, true, false)
}

fn watched(run: RunInfo) -> CompletionObservation {
    observe(run, false, true)
}

fn untracked(run: RunInfo) -> CompletionObservation {
    observe(run, false, false)
}

fn plan(planner: &NotificationPlanner, completions: &[CompletionObservation]) -> Vec<PlannedNotification> {
    planner.plan(completions, Some(MY_USER_ID), ALL_ON, |_| t0(), now()).unwrap()
}

fn kinds(planned: &[PlannedNotification]) -> Vec<NotificationKind> {
    planned.iter().map(|notification| notification.kind).collect()
}

// ── plan ──

#[test]
fn 去重() {
    let (store, planner) = new_planner();
    let observation = [tracked(base_run())];

    assert_eq!(1, plan(&planner, &observation).len());
    assert!(plan(&planner, &observation).is_empty());
    assert_eq!(1, store.entries().len());
}

#[test]
fn 同一批裡重複的觀察只通知一次() {
    let (store, planner) = new_planner();

    // 例如同一筆 run 同時出現在 E4 第 1 頁與 E6 的回應裡。
    let result = plan(&planner, &[tracked(base_run()), tracked(base_run())]);

    assert_eq!(1, result.len());
    assert_eq!(1, store.entries().len());
}

#[test]
fn 早於時間界線只寫suppressed() {
    let (store, planner) = new_planner();
    let observation = [tracked(RunInfo { updated_at: t0() - hours(3), ..base_run() })];

    assert!(plan(&planner, &observation).is_empty());
    assert_eq!([entry("failure", TrackedFailure, true)], *store.entries());

    // 寫進 notified 之後，同一組鍵不會再被判定一次。
    assert!(plan(&planner, &observation).is_empty());
    assert_eq!(1, store.entries().len());
}

#[test]
fn 早於時間界線而不符合任何條件的也寫suppressed() {
    let (store, planner) = new_planner();
    let run = RunInfo { updated_at: t0() - hours(3), ..concluded("success") };

    assert!(plan(&planner, &[untracked(run)]).is_empty());
    let entries = store.entries();
    assert_eq!(1, entries.len());
    assert!(entries[0].suppressed);
    assert_eq!(None, entries[0].kind);
}

#[test]
fn 界線後的追蹤失敗要通知() {
    for conclusion in ["failure", "timed_out", "startup_failure"] {
        let (store, planner) = new_planner();
        let run = concluded(conclusion);

        let result = plan(&planner, &[tracked(run.clone())]);

        assert_eq!([TrackedFailure], *kinds(&result));
        assert_eq!(run, *result[0].run);
        assert_eq!(REPO_FULL_NAME, result[0].repo_full_name);
        assert_eq!(RunCategory::Failure, result[0].state.category);
        assert_eq!([entry(conclusion, TrackedFailure, false)], *store.entries());
    }
}

#[test]
fn 更新時間剛好等於界線也要通知() {
    let (_, planner) = new_planner();

    // spec §9.3 只壓下 updated_at < T0 的 run。
    let result = plan(&planner, &[tracked(RunInfo { updated_at: t0(), ..base_run() })]);

    assert_eq!([TrackedFailure], *kinds(&result));
}

#[test]
fn 未追蹤的失敗不通知() {
    let (store, planner) = new_planner();
    // 我觸發、但不在追蹤範圍內的失敗也不通知（Q11）。
    let run = RunInfo { actor_id: Some(MY_USER_ID), actor_login: some("me"), ..base_run() };

    assert!(plan(&planner, &[untracked(run)]).is_empty());
    // 界線後、不符合任何條件的觀察不寫 notified（spec 只要求寫入已通知與 suppressed 的）。
    assert!(store.entries().is_empty());
}

#[test]
fn 我觸發的成功要通知() {
    let (store, planner) = new_planner();
    // 比對的是 actor.id，login 改名也一樣認得；不限追蹤範圍。
    let run = RunInfo {
        actor_id: Some(MY_USER_ID),
        actor_login: some("renamed-me"),
        head_branch: some("feature/login"),
        ..concluded("success")
    };

    assert_eq!([MyRunSucceeded], *kinds(&plan(&planner, &[untracked(run)])));
    assert_eq!([entry("success", MyRunSucceeded, false)], *store.entries());
}

#[test]
fn 別人觸發的成功不通知() {
    let (_, planner) = new_planner();
    // 照需求只看 actor（Q10）：我重跑別人的 run 不算；追蹤中的成功也不通知。
    let run = RunInfo { triggering_actor_login: some("me"), ..concluded("success") };

    assert!(plan(&planner, &[tracked(run)]).is_empty());
}

#[test]
fn 帳號id或actor缺值時不算我觸發的成功() {
    // C# 沒有 (None, None)；兩邊都缺也不能當成「是我」。
    for (my_user_id, actor_id) in [(None, Some(MY_USER_ID)), (Some(MY_USER_ID), None), (None, None)] {
        let (_, planner) = new_planner();
        let run = RunInfo { actor_id, ..concluded("success") };

        let result = planner.plan(&[untracked(run)], my_user_id, ALL_ON, |_| t0(), now()).unwrap();

        assert!(result.is_empty());
    }
}

#[test]
fn 完成時通知我不受界線限制() {
    for conclusion in ["success", "failure", "cancelled", "skipped"] {
        let (store, planner) = new_planner();
        // 程式關閉期間完成的 run，啟動後仍要通知（Q14）。
        let run = RunInfo { updated_at: t0() - hours(3), ..concluded(conclusion) };

        assert_eq!([WatchedRunDone], *kinds(&plan(&planner, &[watched(run)])));
        assert_eq!([entry(conclusion, WatchedRunDone, false)], *store.entries());
    }
}

#[test]
fn 灰色結論只有完成時通知我會通知() {
    let (_, planner) = new_planner();
    let tracked_run = RunInfo { actor_id: Some(MY_USER_ID), ..concluded("cancelled") };
    let watched_run = RunInfo { id: 1002, ..concluded("cancelled") };

    let result = plan(&planner, &[tracked(tracked_run), watched(watched_run)]);

    assert_eq!([WatchedRunDone], *kinds(&result));
    assert_eq!(1002, result[0].run.id);
}

/// N1（失敗）與 N2（成功）的結論類別互斥，同一筆 run 不可能字面上同時符合；
/// 這裡用「追蹤中＋我觸發＋完成時通知我」讓一筆 run 同時符合多項條件，驗證只發一次。
#[test]
fn 同一筆同時符合N1與N2只發一次() {
    for (conclusion, is_watched) in [("failure", false), ("success", false), ("failure", true), ("success", true)] {
        let (store, planner) = new_planner();
        let run = RunInfo { actor_id: Some(MY_USER_ID), ..concluded(conclusion) };

        assert_eq!(1, plan(&planner, &[observe(run, true, is_watched)]).len());
        assert_eq!(1, store.entries().len());
    }
}

#[test]
fn 同時符合多項時以完成時通知我為種類() {
    for (conclusion, watched_run_done, expected) in [
        ("failure", true, WatchedRunDone),
        ("success", true, WatchedRunDone),
        ("failure", false, TrackedFailure),
        ("success", false, MyRunSucceeded),
    ] {
        let (_, planner) = new_planner();
        let run = RunInfo { actor_id: Some(MY_USER_ID), ..concluded(conclusion) };
        let options = NotificationOptions { watched_run_done, ..ALL_ON };

        let result = planner.plan(&[observe(run, true, true)], Some(MY_USER_ID), options, |_| t0(), now()).unwrap();

        // N3 開著時種類一律是 WatchedRunDone，不因界線前後而不同，引擎可以據此取消標記。
        assert_eq!([expected], *kinds(&result));
    }
}

#[test]
fn run_attempt遞增時重新通知() {
    let (store, planner) = new_planner();
    let rerun = RunInfo { run_attempt: 2, updated_at: base_run().updated_at + mins(10), ..base_run() };

    let first = plan(&planner, &[tracked(base_run())]);
    let second = plan(&planner, &[tracked(rerun)]);

    let attempts = |planned: &[PlannedNotification]| planned.iter().map(|p| p.run.run_attempt).collect::<Vec<_>>();
    assert_eq!([1], *attempts(&first));
    assert_eq!([2], *attempts(&second));
    assert_eq!(2, store.entries().len());
}

#[test]
fn 結論不同就是不同的去重鍵() {
    let (store, planner) = new_planner();

    plan(&planner, &[watched(concluded("cancelled"))]);
    let result = plan(&planner, &[tracked(concluded("failure"))]);

    // 鍵是 (run_id, run_attempt, conclusion)（spec §9.2）。
    assert_eq!(1, result.len());
    assert_eq!(2, store.entries().len());
}

#[test]
fn 關閉選項後不通知() {
    let options = |tracked_failure, my_run_succeeded, watched_run_done| NotificationOptions {
        tracked_failure,
        my_run_succeeded,
        watched_run_done,
    };
    for (conclusion, is_tracked, mine, is_watched, options) in [
        ("failure", true, false, false, options(false, true, true)),
        ("success", false, true, false, options(true, false, true)),
        ("cancelled", false, false, true, options(true, true, false)),
    ] {
        let (store, planner) = new_planner();
        let actor_id = Some(if mine { MY_USER_ID } else { OTHER_USER_ID });
        let observation = [observe(RunInfo { actor_id, ..concluded(conclusion) }, is_tracked, is_watched)];

        let result = planner.plan(&observation, Some(MY_USER_ID), options, |_| t0(), now()).unwrap();

        assert!(result.is_empty());
        assert!(store.entries().is_empty());
        // 對照：選項全開時同一筆會通知，確認是選項擋下的。
        assert_eq!(1, plan(&new_planner().1, &observation).len());
    }
}

#[test]
fn 重啟後不重發() {
    let (store, planner) = new_planner();
    let suppressed = RunInfo { id: 1002, updated_at: t0() - hours(3), ..base_run() };
    let completions = [tracked(base_run()), tracked(suppressed)];

    let before_restart = plan(&planner, &completions);
    // 同一個 store 交給新的 planner，模擬重啟後從 cache.db 讀回 notified。
    let after_restart = plan(&NotificationPlanner::new(store.clone()), &completions);

    assert_eq!(1, before_restart.len());
    assert_eq!(1001, before_restart[0].run.id);
    assert!(after_restart.is_empty());
    assert_eq!(2, store.entries().len());
}

#[test]
fn 每個repo用自己的時間界線() {
    let (_, planner) = new_planner();
    // 另一個 repo 是 T0 + 45 分鐘才取消靜音，界線是操作的時間。
    let unmuted_at = t0() + mins(45);
    let other_repo = RunInfo { id: 1002, repo_id: OTHER_REPO_ID, ..base_run() };

    let result = planner
        .plan(
            &[tracked(base_run()), tracked(other_repo)],
            Some(MY_USER_ID),
            ALL_ON,
            |repo_id| if repo_id == OTHER_REPO_ID { unmuted_at } else { t0() },
            now(),
        )
        .unwrap();

    assert_eq!(1, result.len());
    assert_eq!(1001, result[0].run.id);
}

#[test]
fn 未完成或等待核准的觀察不處理也不寫入() {
    for (status, conclusion) in
        [("in_progress", None), ("queued", None), ("waiting", None), ("completed", Some("action_required"))]
    {
        let (store, planner) = new_planner();

        let result = plan(&planner, &[observe(with_state(Some(status), conclusion), true, true)]);

        assert!(result.is_empty());
        assert!(store.entries().is_empty());
    }
}

#[test]
fn 沒有完成觀察時回空清單() {
    let (store, planner) = new_planner();

    assert!(plan(&planner, &[]).is_empty());
    assert!(store.entries().is_empty());
}

// ── is_new_completion ──

fn attempt(attempt: i32, status: &str, conclusion: Option<&str>) -> RunAttemptRecord {
    RunAttemptRecord {
        run_id: base_run().id,
        attempt,
        status: some(status),
        conclusion: conclusion.map(str::to_owned),
        run_started_at: base_run().run_started_at,
        updated_at: base_run().updated_at - mins(5),
    }
}

fn is_new(previous: Option<RunAttemptRecord>, current: RunInfo) -> bool {
    NotificationPlanner::is_new_completion(previous.as_ref(), &current)
}

#[test]
fn 未完成轉完成() {
    assert!(is_new(Some(attempt(1, "in_progress", None)), base_run()));
}

#[test]
fn 第一次看到就已完成() {
    // 新 repo、E5／E6 補抓、PR 分支補抓第一次看到時就已經完成。
    assert!(is_new(None, base_run()));
}

#[test]
fn 同attempt已完成不再算() {
    assert!(!is_new(Some(attempt(1, "completed", Some("failure"))), base_run()));
}

#[test]
fn 追蹤範圍變動不會產生新的完成觀察() {
    // 功能分支上早已完成的失敗，因為剛開了 PR 而變成追蹤中：同一個 attempt 已經看過完成，不算新的完成（spec §9.1）。
    let now_tracked = RunInfo { head_branch: some("feature/login"), ..base_run() };

    assert!(!is_new(Some(attempt(1, "completed", Some("failure"))), now_tracked));
}

#[test]
fn 新attempt算新的() {
    let previous = attempt(1, "completed", Some("failure"));
    let rerun_done = RunInfo { run_attempt: 2, ..concluded("success") };
    let rerun_running = RunInfo { run_attempt: 2, ..with_state(Some("in_progress"), None) };

    assert!(is_new(Some(previous.clone()), rerun_done));
    // 新 attempt 還沒完成就不是完成觀察。
    assert!(!is_new(Some(previous), rerun_running));
}

#[test]
fn 較舊的attempt不算新的完成() {
    // API 回了比本地紀錄舊的 attempt（多區域資料延遲）：那是過時的資料，不是新的完成。
    assert!(!is_new(Some(attempt(2, "in_progress", None)), base_run()));
}

#[test]
fn 等待核准不算完成() {
    for (status, conclusion) in [("waiting", None), ("completed", Some("action_required"))] {
        let current = with_state(Some(status), conclusion);

        assert!(!is_new(None, current.clone()));
        assert!(!is_new(Some(attempt(1, "queued", None)), current));
    }
}

#[test]
fn 等待核准後完成算新的() {
    assert!(is_new(Some(attempt(1, "completed", Some("action_required"))), base_run()));
}

#[test]
fn 未完成或不認得的狀態不算完成() {
    for status in [Some("in_progress"), Some("brand_new_status"), None] {
        assert!(!is_new(None, with_state(status, None)), "{status:?}");
    }
}

#[test]
fn completed但結論缺值算完成() {
    // completed 加 null 結論歸灰（spec §7.1），也是最終結果。
    assert!(is_new(Some(attempt(1, "in_progress", None)), with_state(Some("completed"), None)));
}

/// `ArgumentException` 在 Rust 是 panic。
#[test]
#[should_panic(expected = "previous 必須是同一筆 run")]
fn previous不是同一個run時丟例外() {
    let previous = RunAttemptRecord { run_id: 9999, ..attempt(1, "in_progress", None) };

    is_new(Some(previous), base_run());
}
