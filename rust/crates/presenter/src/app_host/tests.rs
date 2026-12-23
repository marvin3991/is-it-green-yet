//! 信箱、每秒的 tick 與執行緒：引擎還沒發布東西時從外面測不到的部分。其他的在 `tests/suite/app_host.rs`。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use iigy_core::BoxFuture;
use iigy_core::auth::{ProcessResult, TokenSource};
use iigy_core::http::TransportError;
use iigy_core::models::{ConnectionIssue, OverallState, RefreshMode};
use iigy_core::notifications::ToastTone;
use iigy_core::tracking::StatusSummary;
use iigy_test_support::{FakeHttp, ManualClock, TempWorkspace, settle};

use super::*;

struct Unused;

impl CredentialStore for Unused {
    fn read(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn write(&self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }

    fn delete(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

impl StartupEntry for Unused {
    fn is_enabled(&self) -> bool {
        false
    }

    fn needs_rewrite(&self) -> bool {
        false
    }

    fn set_enabled(&self, _: bool) -> Result<()> {
        Ok(())
    }
}

impl ProcessRunner for Unused {
    fn run<'a>(
        &'a self,
        _: &'a str,
        _: &'a [&'a str],
        _: &'a std::collections::BTreeSet<&'a str>,
        _: TimeSpan,
        _: &'a Cancel,
    ) -> BoxFuture<'a, Result<ProcessResult>> {
        let result = ProcessResult { started: false, exit_code: -1, standard_output: String::new(), timed_out: false };
        Box::pin(std::future::ready(Ok(result)))
    }
}

/// 沒有啟動監看的 [`AppHost`]，UI 執行緒的佇列由測試自己跑。
struct Fixture {
    host: AppHost,
    queue: Arc<Mutex<Vec<UiTask>>>,
    ready: Arc<AtomicUsize>,
    workspace: TempWorkspace,
}

impl Fixture {
    fn new() -> Self {
        let workspace = TempWorkspace::new();
        let time: Arc<dyn TimeProvider> = ManualClock::new(now());
        let redactor = Arc::new(SecretRedactor::new());
        let queue: Arc<Mutex<Vec<UiTask>>> = Arc::default();
        let ready = Arc::new(AtomicUsize::new(0));
        let parts = AppHostParts {
            paths: workspace.paths().clone(),
            settings_store: SettingsService::new(
                workspace.paths().settings_path(),
                time.clone(),
                AppLanguage::TraditionalChinese,
            ),
            settings: AppSettings::default(),
            error_log: Arc::new(ErrorLog::new(workspace.root(), redactor.clone(), time.clone())),
            redactor,
            started_at_utc: now(),
            startup_warning: None,
        };
        let platform = AppHostPlatform {
            transport: FakeHttp::new(|_| Err(TransportError::new("not used"))),
            credentials: Arc::new(Unused),
            credential_target: "iigy-tests".to_owned(),
            processes: Arc::new(Unused),
            startup_entry: Arc::new(Unused),
            time,
            app_version: "0.0.0-test".to_owned(),
            post_to_ui: {
                let queue = queue.clone();
                Arc::new(move |task| queue.lock().push(task))
            },
            events_ready: {
                let ready = ready.clone();
                Arc::new(move || {
                    ready.fetch_add(1, Ordering::Relaxed);
                })
            },
        };
        Self { host: AppHost::new(parts, platform).unwrap(), queue, ready, workspace }
    }

    /// 跑完 UI 佇列，回傳 `events_ready` 被呼叫了幾次。
    fn run_ui(&self) -> usize {
        let tasks = std::mem::take(&mut *self.queue.lock());
        let before = self.ready.load(Ordering::Relaxed);
        for task in tasks {
            task();
        }
        self.ready.load(Ordering::Relaxed) - before
    }

    fn publish(&self, sequence: i64) {
        self.host.shared.put(|mailbox| mailbox.snapshot = Some(snapshot(sequence)));
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.workspace.paths().error_log_path()).unwrap_or_default()
    }
}

fn now() -> DateTimeOffset {
    DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO)
}

fn snapshot(sequence: i64) -> Arc<MonitorSnapshot> {
    Arc::new(MonitorSnapshot {
        rows: Arc::default(),
        summary: StatusSummary {
            state: OverallState::NoData,
            pending_count: 0,
            failing_count: 0,
            stale_repo_count: 0,
            issues: ConnectionIssue::NONE,
        },
        last_updated_utc: None,
        rate_limit: None,
        repos: Arc::default(),
        banner: None,
        loading: iigy_core::engine::LoadingProgress::default(),
        auth: iigy_core::auth::AuthStatus::Unknown,
        token_source: TokenSource::None,
        tray_issue_line: None,
        offline: false,
        refresh_mode: RefreshMode::Auto,
        watched_run_ids: Arc::default(),
        eta: Arc::default(),
        completed_durations: Arc::default(),
        pull_request_numbers: Arc::default(),
        repo_list_fetched: false,
        actions: Arc::default(),
        cancelling: Arc::default(),
        writes_enabled: false,
        sequence,
    })
}

fn toast(title: &str) -> ToastContent {
    ToastContent {
        title: title.to_owned(),
        lines: Vec::new(),
        more_text: None,
        tone: ToastTone::Neutral,
        duration: TimeSpan::from_secs(5),
        open_url: None,
    }
}

#[test]
fn 連續好幾份快照只排一次而且只留最新的() {
    let mut f = Fixture::new();

    f.publish(1);
    f.publish(2);
    f.publish(3);
    assert_eq!(f.run_ui(), 1);
    assert_eq!(f.host.take_events(), [HostEvent::Snapshot(snapshot(3))]);
    assert_eq!(f.host.take_events(), []);

    // 處理過之後再來的會再排一次。
    f.publish(4);
    assert_eq!(f.run_ui(), 1);
    assert_eq!(f.host.take_events(), [HostEvent::Snapshot(snapshot(4))]);
}

#[test]
fn 提示照順序_快照排在最後() {
    let mut f = Fixture::new();

    f.host.shared.deliver(Mail::Event(HostEvent::Toast(toast("第一則"))));
    f.publish(1);
    f.host.shared.deliver(Mail::Event(HostEvent::Toast(toast("第二則"))));

    assert_eq!(f.run_ui(), 1);
    assert_eq!(
        f.host.take_events(),
        [HostEvent::Toast(toast("第一則")), HostEvent::Toast(toast("第二則")), HostEvent::Snapshot(snapshot(1))]
    );
}

#[test]
fn 檢查新版本的紀錄寫進設定並存檔() {
    let mut f = Fixture::new();
    let record = UpdateCheckRecord { last_check_utc: Some(now()), last_notified_version: Some("9.9.9".to_owned()) };

    f.host.shared.deliver(Mail::UpdateCheck(record));

    assert_eq!(f.run_ui(), 1);
    assert_eq!(f.host.take_events(), []);
    assert_eq!(f.host.settings().last_update_check_utc, Some(now()));
    let saved = std::fs::read_to_string(f.workspace.paths().settings_path()).unwrap();
    assert!(saved.contains("9.9.9"), "{saved}");
    assert_eq!(f.log(), "");
}

#[test]
fn 檢查新版本的紀錄存不了_只寫記錄而且留在記憶體() {
    let mut f = Fixture::new();
    // 暫存檔的位置是資料夾：寫不出來。
    let blocked = format!("{}.tmp", f.workspace.paths().settings_path().display());
    std::fs::create_dir(blocked).unwrap();
    let record = UpdateCheckRecord { last_check_utc: Some(now()), last_notified_version: None };

    f.host.shared.deliver(Mail::UpdateCheck(record));

    assert_eq!(f.host.take_events(), [], "不跳橫幅");
    assert_eq!(f.host.settings().last_update_check_utc, Some(now()));
    assert!(f.log().contains("儲存檢查新版本紀錄失敗"), "{}", f.log());
}

#[test]
fn 開始收尾之後不再收事件() {
    let mut f = Fixture::new();
    f.publish(1);

    f.host.stop_events();
    f.publish(2);
    f.host.shared.deliver(Mail::Event(HostEvent::ActivationRequested));

    // 停止之前已經排進去的那一次還是會來，但沒有東西可以拿。
    assert_eq!(f.run_ui(), 1);
    assert_eq!(f.host.take_events(), []);
    // 拿過之後也不會再開始收。
    f.publish(3);
    assert_eq!(f.run_ui(), 0);
}

#[tokio::test]
async fn 每隔一個tick的時間呼叫一次_取消後停止() {
    let clock = ManualClock::new(now());
    let ticks = Arc::new(AtomicUsize::new(0));
    let stop = CancellationToken::new();
    let errors = Fixture::new().host.background_errors();
    let counted = ticks.clone();
    let tick = move || {
        counted.fetch_add(1, Ordering::Relaxed);
    };
    let ticking = tokio::spawn(tick_periodically(tick, clock.clone(), errors, Cancel::from(stop.clone())));
    settle().await;
    assert_eq!(ticks.load(Ordering::Relaxed), 0);

    for expected in 1..=3 {
        clock.advance(tuning::ENGINE_TICK);
        settle().await;
        assert_eq!(ticks.load(Ordering::Relaxed), expected);
    }

    stop.cancel();
    ticking.await.unwrap();
}

#[tokio::test]
async fn tick失敗就停下來並回報一次() {
    let mut f = Fixture::new();
    let clock = ManualClock::new(now());
    let tick = || panic!("引擎壞了");
    let ticking = tokio::spawn(tick_periodically(tick, clock.clone(), f.host.background_errors(), Cancel::none()));
    settle().await;

    clock.advance(tuning::ENGINE_TICK);
    ticking.await.unwrap();

    assert!(matches!(&f.host.take_events()[..], [HostEvent::BackgroundError(_)]));
    assert!(f.log().contains("監看引擎 Tick 失敗") && f.log().contains("引擎壞了"), "{}", f.log());
}

#[test]
fn 停止時在引擎的執行緒上收尾_還沒做完的工作先丟掉才算完成() {
    struct Dropped(Arc<AtomicBool>);
    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    let closed_on = Arc::new(Mutex::new(None));
    let slot = closed_on.clone();
    let thread = EngineThread::spawn(async move {
        *slot.lock() = thread::current().name().map(str::to_owned);
    })
    .unwrap();
    let dropped = Arc::new(AtomicBool::new(false));
    let unfinished = Dropped(dropped.clone());
    thread.runtime.spawn(async move {
        pending::<()>().await;
        drop(unfinished);
    });

    assert!(matches!(thread.stop(LONG), Stopped::Finished(Ok(()))));

    assert_eq!(closed_on.lock().as_deref(), Some(ENGINE_THREAD_NAME));
    assert!(dropped.load(Ordering::Acquire));
}

#[test]
fn 收尾panic時回報錯誤而不是逾時() {
    let thread = EngineThread::spawn(async { panic!("收尾壞了") }).unwrap();

    match thread.stop(LONG) {
        Stopped::Finished(Err(error)) => assert!(error.to_string().contains("收尾壞了"), "{error}"),
        Stopped::Finished(Ok(())) => panic!("no error"),
        Stopped::TimedOut => panic!("timed out"),
    }
}

/// 一定等得到：只有程式真的寫錯時才會等滿。
const LONG: TimeSpan = TimeSpan::from_secs(120);
