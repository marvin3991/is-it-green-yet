//! [`AppHost`] 帶著真的監看引擎，在自己的執行緒上跑：啟動、快照、命令列刷新、使用者操作、檢查新版本與結束。
//! 引擎自己的規則在 `iigy-core` 的測試。

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use iigy_core::auth::{ProcessResult, ProcessRunner};
use iigy_core::cancel::Cancel;
use iigy_core::data::{CacheRepository, database_initializer};
use iigy_core::engine::MonitorSnapshot;
use iigy_core::localization::AppLanguage;
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::models::AppSettings;
use iigy_core::settings::SettingsService;
use iigy_core::time::TimeSpan;
use iigy_core::{BoxFuture, Result};
use iigy_presenter::app_host::{AppHost, AppHostParts, AppHostPlatform, HostEvent};
use iigy_presenter::settings_view_model::CheckConnectionRequest;
use iigy_test_support::engine_harness::{RELEASE_PATH, RUNS_PATH};
use iigy_test_support::{FAKE_TOKEN, FakeGitHub, ManualClock, TempWorkspace, fake_data};
use parking_lot::Mutex;

use crate::shell_support::{FakeUi, platform, start};

/// 已經登入的 gh。
struct Gh;

impl ProcessRunner for Gh {
    fn run<'a>(
        &'a self,
        _: &'a str,
        _: &'a [&'a str],
        _: &'a BTreeSet<&'a str>,
        _: TimeSpan,
        _: &'a Cancel,
    ) -> BoxFuture<'a, Result<ProcessResult>> {
        let output = format!("{FAKE_TOKEN}\n");
        let result = ProcessResult { started: true, exit_code: 0, standard_output: output, timed_out: false };
        Box::pin(std::future::ready(Ok(result)))
    }
}

struct World {
    host: AppHost,
    ui: Arc<FakeUi>,
    github: Arc<FakeGitHub>,
    clock: Arc<ManualClock>,
    workspace: TempWorkspace,
}

impl World {
    /// 一個 repo、一筆成功的 run。
    fn new() -> Self {
        let workspace = TempWorkspace::new();
        let clock = ManualClock::new(start());
        let database_path = workspace.paths().cache_db_path();
        database_initializer::ensure(&database_path, clock.as_ref()).unwrap();
        let github = FakeGitHub::new(clock.clone());
        let repo = github.add_repo(fake_data::repo(fake_data::REPO_ID, fake_data::REPO_NAME, Some(start())));
        repo.runs.lock().push(fake_data::run(9001, 42, "completed", Some("success"), start()));

        let redactor = Arc::new(SecretRedactor::new());
        let settings_path = workspace.paths().settings_path();
        let parts = AppHostParts {
            paths: workspace.paths().clone(),
            settings_store: SettingsService::new(settings_path, clock.clone(), AppLanguage::TraditionalChinese),
            settings: AppSettings::default(),
            error_log: Arc::new(ErrorLog::new(workspace.root(), redactor.clone(), clock.clone())),
            redactor,
            started_at_utc: start(),
            startup_warning: None,
        };
        let ui: Arc<FakeUi> = Arc::default();
        let platform = AppHostPlatform { processes: Arc::new(Gh), ..platform(&ui, clock.clone(), github.clone()) };
        Self { host: AppHost::new(parts, platform).unwrap(), ui, github, clock, workspace }
    }

    /// 跑 UI 佇列，直到收到的事件符合 `found`。
    fn wait_for<T>(&mut self, mut found: impl FnMut(&AppHost, &HostEvent) -> Option<T>) -> T {
        loop {
            self.ui.run_next();
            for event in self.host.take_events() {
                if let Some(value) = found(&self.host, &event) {
                    return value;
                }
            }
        }
    }

    fn wait_for_snapshot(&mut self, wanted: impl Fn(&MonitorSnapshot) -> bool) -> Arc<MonitorSnapshot> {
        self.wait_for(|_, event| match event {
            HostEvent::Snapshot(snapshot) if wanted(snapshot) => Some(snapshot.clone()),
            _ => None,
        })
    }

    /// 在引擎的執行緒上跑完 `work`；期間的其他事件照樣處理掉。
    fn complete<T: Send + 'static>(&mut self, work: impl Future<Output = Result<T>> + Send + 'static) -> Result<T> {
        let slot = Arc::new(Mutex::new(None));
        let result = slot.clone();
        self.host.run(work, move |finished| *result.lock() = Some(finished));
        loop {
            self.ui.run_next();
            self.host.take_events();
            if let Some(finished) = slot.lock().take() {
                return finished;
            }
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.workspace.paths().error_log_path()).unwrap_or_default()
    }
}

#[test]
#[ignore = "等監看引擎的主體全部填好（現在是 todo!），合併後拿掉"]
fn 啟動後收到有資料的快照_結束時標示已停止並關好資料庫() {
    let mut world = World::new();

    world.host.start();
    let snapshot = world.wait_for_snapshot(|snapshot| !snapshot.rows.is_empty());
    assert_eq!(snapshot.rows[0].run.id, 9001);
    // 剛打開的視窗拿到的至少和送來的一樣新。
    assert!(world.host.latest_snapshot().is_some_and(|latest| latest.sequence >= snapshot.sequence));

    world.host.shut_down();

    let database_path = world.workspace.paths().cache_db_path();
    for suffix in ["-wal", "-shm"] {
        let sidecar = PathBuf::from(format!("{}{suffix}", database_path.display()));
        assert!(!sidecar.exists(), "{}", sidecar.display());
    }
    let status = CacheRepository::new(database_path, world.clock.clone()).get_status_snapshot().unwrap().unwrap();
    assert!(status.stopped_at.is_some());
    assert_eq!(status.app_version, crate::shell_support::APP_VERSION);
    assert_eq!(world.log(), "");
}

#[test]
#[ignore = "等監看引擎的主體全部填好（現在是 todo!），合併後拿掉"]
fn 命令列的刷新訊號讓引擎重新抓() {
    let mut world = World::new();
    world.host.start();
    world.wait_for_snapshot(|snapshot| !snapshot.rows.is_empty());
    let before = world.github.count(RUNS_PATH);

    let refresh = world.host.refresh_signal();
    std::thread::spawn(refresh).join().unwrap();

    // 每一步都會發布快照，請求送出之後一定還會再醒來一次。
    let github = world.github.clone();
    world.wait_for(|_, _| (github.count(RUNS_PATH) > before).then_some(()));
}

#[test]
#[ignore = "等監看引擎的主體全部填好（現在是 todo!），合併後拿掉"]
fn 檢查連線的結果回到UI執行緒_不影響監看() {
    let mut world = World::new();
    world.host.start();
    world.wait_for_snapshot(|snapshot| !snapshot.rows.is_empty());

    let checked = world.complete(world.host.check_connection(CheckConnectionRequest::new(Cancel::none()))).unwrap();

    assert!(checked.ok, "{}", checked.message);
    assert_eq!(checked.login.as_deref(), Some(fake_data::MY_LOGIN));
    assert_eq!(world.host.read_account().unwrap().unwrap().login, fake_data::MY_LOGIN);
}

#[test]
#[ignore = "等監看引擎的主體全部填好（現在是 todo!），合併後拿掉"]
fn 檢查新版本之後的時間存進設定檔() {
    let mut world = World::new();
    world.host.start();

    // 紀錄本身不是事件：跟著下一批事件一起套用。
    let checked_at = world.wait_for(|host, _| host.settings().last_update_check_utc);

    assert_eq!(checked_at, start());
    assert_eq!(world.github.count(RELEASE_PATH), 1);
    let saved = std::fs::read_to_string(world.workspace.paths().settings_path()).unwrap();
    assert!(saved.contains("\"lastUpdateCheckUtc\": \"2026-10-24T02:00:00"), "{saved}");
}

#[test]
#[ignore = "等監看引擎的主體全部填好（現在是 todo!），合併後拿掉"]
fn 請求還在路上時結束_不必等到時限() {
    let mut world = World::new();
    let hold = world.github.hold_path(RUNS_PATH);
    world.host.start();
    let blocked = hold.clone();
    world
        .complete(async move {
            blocked.seen().await;
            Ok(())
        })
        .unwrap();

    world.host.shut_down();

    assert_eq!(world.log(), "");
}
