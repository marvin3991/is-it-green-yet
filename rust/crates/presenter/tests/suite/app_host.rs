//! AppHost.cs（C# 版沒有單獨的測試）；spec §3.3、§13.3、§15。信箱與 tick 在 `src/app_host/tests.rs`。

use std::sync::Arc;
use std::sync::mpsc;
use std::thread;

use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::engine::{BannerInfo, BannerKind};
use iigy_core::github::ApiOutcome;
use iigy_core::http::HttpTransport;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::models::AppSettings;
use iigy_core::settings::SettingsService;
use iigy_core::time::TimeSpan;
use iigy_core::{CoreError, Result};
use iigy_presenter::app_host::{AppHost, AppHostParts, HostEvent, display_version};
use iigy_presenter::settings_view_model::{PatText, VerifyTokenRequest};
use iigy_test_support::{FAKE_TOKEN, FakeHttp, ManualClock, Reply, TempWorkspace};
use parking_lot::Mutex;

use crate::shell_support::{FakeUi, no_network, platform, start};

struct Harness {
    host: AppHost,
    ui: Arc<FakeUi>,
    clock: Arc<ManualClock>,
    workspace: TempWorkspace,
}

impl Harness {
    fn new() -> Self {
        Self::with_transport(no_network())
    }

    fn with_transport(transport: Arc<dyn HttpTransport>) -> Self {
        let workspace = TempWorkspace::new();
        let clock = ManualClock::new(start());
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
        let ui = Arc::default();
        let host = AppHost::new(parts, platform(&ui, clock.clone(), transport)).unwrap();
        Self { host, ui, clock, workspace }
    }

    /// 在引擎的執行緒上跑完 `work`，回傳 `finish` 收到的結果。
    fn complete<T: Send + 'static>(&self, work: impl Future<Output = Result<T>> + Send + 'static) -> Result<T> {
        let slot = Arc::new(Mutex::new(None));
        let result = slot.clone();
        let ui_thread = thread::current().id();
        self.host.run(work, move |finished| {
            assert_eq!(thread::current().id(), ui_thread);
            *result.lock() = Some(finished);
        });
        self.ui.run_next();
        slot.lock().take().expect("finished")
    }

    fn banners(&mut self) -> Vec<BannerInfo> {
        self.host
            .take_events()
            .into_iter()
            .map(|event| match event {
                HostEvent::BackgroundError(banner) => banner,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.workspace.paths().error_log_path()).unwrap_or_default()
    }
}

fn error(message: &str) -> CoreError {
    CoreError::InvalidOperation(message.to_owned())
}

// ── 背景錯誤 ──────────────────────────────────────────────────────

#[test]
fn 背景錯誤寫記錄_同一種十分鐘內只有一則橫幅() {
    let mut h = Harness::new();

    h.host.report_background_error("第一次", &error("壞了"));
    h.host.report_background_error("第二次", &error("壞了"));
    h.host.report_background_error("別種", &error("別的壞了"));

    let banners = h.banners();
    assert_eq!(banners.len(), 2);
    assert_eq!((banners[0].kind, banners[0].until), (BannerKind::UnexpectedError, None));
    assert_eq!(banners[0].text, "發生未預期的錯誤，已記錄到 error.log。");
    assert!(banners[0].notice_id > 0 && banners[0].notice_id != banners[1].notice_id);
    assert_eq!(h.log().matches("壞了").count(), 3);

    h.clock.advance(TimeSpan::from_mins(10));
    h.host.report_background_error("第三次", &error("壞了"));
    assert_eq!(h.banners().len(), 1);
}

#[test]
fn 可以從別的執行緒回報_只排一次UI工作() {
    let mut h = Harness::new();
    let errors = h.host.background_errors();

    thread::spawn(move || {
        errors.report("網路變化", &error("一"));
        errors.report("網路變化", &error("二"));
    })
    .join()
    .unwrap();

    assert_eq!(h.ui.pending(), 1);
    h.ui.run_next();
    assert_eq!(h.ui.ready_count(), 1);
    assert_eq!(h.banners().len(), 2);
}

#[test]
fn 橫幅用設定的語言() {
    let mut h = Harness::new();
    h.host.change_settings(|settings| settings.language = AppLanguage::English);

    h.host.report_background_error("換了語言", &error("壞了"));

    assert_eq!(h.banners()[0].text, localization::of(AppLanguage::English).common_unexpected_error);
}

// ── 設定 ──────────────────────────────────────────────────────────

#[test]
fn 改設定與存檔() {
    let mut h = Harness::new();
    let path = h.workspace.paths().settings_path();

    for enabled in [true, false] {
        h.host.change_settings(|settings| settings.always_on_top = enabled);
        assert_eq!(h.host.settings().always_on_top, enabled);
        h.host.save_settings().unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains(&format!("\"alwaysOnTop\": {enabled}")), "{saved}");
    }
}

#[test]
fn 顯示的版本不含commit() {
    for (full, expected) in [
        ("1.2.3+0123abc", "1.2.3"),
        ("1.2.3", "1.2.3"),
        ("1.2.3-beta.1+a+b", "1.2.3-beta.1"),
        ("+0123abc", ""),
        ("  +x", ""),
        ("", ""),
    ] {
        assert_eq!(display_version(full), expected, "{full}");
    }
    assert_eq!(Harness::new().host.display_version(), "1.2.3");
}

// ── 在引擎的執行緒上跑 ────────────────────────────────────────────

#[test]
fn 在引擎的執行緒上跑_結果回到UI執行緒() {
    let h = Harness::new();

    let name = h.complete(async { Ok(thread::current().name().map(str::to_owned)) }).unwrap();
    assert_eq!(name.as_deref(), Some("Engine"));

    let failed = h.complete(async { Err::<(), _>(error("做不到")) });
    assert_eq!(failed.unwrap_err().to_string(), "做不到");
}

#[test]
fn panic也有結果而且執行緒還活著() {
    let h = Harness::new();

    let result = h.complete(async { if true { panic!("索引超出範圍") } else { Ok(()) } });

    assert!(matches!(&result, Err(CoreError::Panic(text)) if text.contains("索引超出範圍")), "{result:?}");
    assert_eq!(h.complete(async { Ok(1) }).unwrap(), 1);
}

#[test]
fn 一個操作在等的時候別的操作照樣完成() {
    let h = Harness::new();
    let stop = CancellationToken::new();
    let waiting = Cancel::from(stop.clone());
    let (finished, order) = mpsc::channel();
    let first = finished.clone();
    h.host.run(
        async move {
            waiting.cancelled().await;
            Err::<(), _>(CoreError::Cancelled)
        },
        move |result| first.send(("waiting", result.is_err())).unwrap(),
    );

    h.host.run(async { Ok(()) }, move |result| finished.send(("quick", result.is_err())).unwrap());
    h.ui.run_next();
    stop.cancel();
    h.ui.run_next();

    assert_eq!(order.iter().take(2).collect::<Vec<_>>(), [("quick", false), ("waiting", true)]);
}

// ── 驗證 PAT ──────────────────────────────────────────────────────

fn request(token: &str, cancel: Cancel) -> VerifyTokenRequest {
    VerifyTokenRequest::new(Arc::new(PatText::new(token.to_owned())), cancel)
}

fn github_user() -> Arc<FakeHttp> {
    FakeHttp::new(|_| Ok(Reply::json(200, r#"{ "login": "alice", "id": 1001 }"#).header("ETag", "\"e\"")))
}

#[test]
fn 用候選的token單獨驗證一次() {
    let github = github_user();
    let h = Harness::with_transport(github.clone());

    for _ in 0..2 {
        let result = h.complete(h.host.verify_token(request(FAKE_TOKEN, Cancel::none()))).unwrap();
        assert_eq!((result.outcome, result.value.unwrap().login.as_str()), (ApiOutcome::Ok, "alice"));
    }

    let requests = github.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.url.to_string(), "https://api.github.com/user");
        assert!(request.header("Authorization").unwrap().ends_with(FAKE_TOKEN));
        assert_eq!(request.header("User-Agent"), Some("IsItGreenYet/1.2.3"));
        assert_eq!(request.header("If-None-Match"), None);
    }
    let api_log = std::fs::read_to_string(h.workspace.paths().logs_directory().join("api.log")).unwrap();
    assert!(api_log.contains("/user") && !api_log.contains(FAKE_TOKEN), "{api_log}");
}

#[test]
fn 空白的token不送請求() {
    let github = github_user();
    let h = Harness::with_transport(github.clone());

    let result = h.complete(h.host.verify_token(request(" \u{3000}", Cancel::none())));

    assert!(matches!(result, Err(CoreError::Argument(_))), "{result:?}");
    assert!(github.requests().is_empty());
}

#[test]
fn 驗證可以取消() {
    let h = Harness::with_transport(FakeHttp::with_async(|_| Box::pin(std::future::pending())));
    let stop = CancellationToken::new();
    let work = h.host.verify_token(request(FAKE_TOKEN, stop.clone().into()));
    stop.cancel();

    assert!(matches!(h.complete(work), Err(CoreError::Cancelled)));
}

// ── 啟動與結束 ────────────────────────────────────────────────────

#[test]
fn 啟動失敗用橫幅提示() {
    let mut h = Harness::new();

    // 第二次一定失敗：監看引擎只能啟動一次。
    h.host.start();
    h.host.start();

    loop {
        h.ui.run_next();
        let events = h.host.take_events();
        if events.iter().any(|event| matches!(event, HostEvent::BackgroundError(_))) {
            break;
        }
    }
    assert!(h.log().contains("監看引擎啟動失敗"), "{}", h.log());
}

#[test]
fn 結束之後的操作以Disposed完成() {
    let mut h = Harness::new();

    h.host.shut_down();
    // 可以重複呼叫。
    h.host.shut_down();
    h.host.start();

    assert!(matches!(h.complete(async { Ok(()) }), Err(CoreError::Disposed)));
}

#[test]
fn 引擎卡住時最多等到時限_寫記錄() {
    let mut h = Harness::new();
    let (entered, running) = mpsc::channel();
    let (release, blocked) = mpsc::channel::<()>();
    h.host.run(
        async move {
            entered.send(()).unwrap();
            // 卡住整條執行緒，收尾的工作輪不到。
            let _ = blocked.recv();
            Ok(())
        },
        |_| {},
    );
    running.recv().unwrap();

    // 沒有放行就回來，代表沒有一直等下去。
    h.host.shut_down_within(TimeSpan::from_millis(50));

    assert!(h.log().contains("監看引擎在 0.05 秒內沒有收尾完成，直接結束。"), "{}", h.log());
    drop(release);
}
