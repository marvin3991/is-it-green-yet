//! AppHost.cs（C# 版沒有單獨的測試）；spec §3.3、§13.3、§15。信箱與 tick 在 `src/app_host/tests.rs`。

use std::sync::Arc;
use std::thread;

use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::engine::{BannerInfo, BannerKind};
use iigy_core::github::{ApiOutcome, ApiResult, WriteAction};
use iigy_core::http::HttpTransport;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::models::{AccountInfo, AppSettings};
use iigy_core::settings::SettingsService;
use iigy_core::time::TimeSpan;
use iigy_core::{CoreError, Result};
use iigy_presenter::app_host::{AppHost, AppHostParts, HostEvent, display_version};
use iigy_presenter::main_window::{CopyFailedLogRequest, SendWriteRequest};
use iigy_presenter::settings_view_model::{CheckConnectionRequest, PatText, VerifyTokenRequest};
use iigy_test_support::{FAKE_TOKEN, FakeHttp, ManualClock, Reply, TempWorkspace};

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

    /// 等到下一批事件。
    fn wait_for_events(&mut self) -> Vec<HostEvent> {
        self.ui.wait();
        self.host.take_events()
    }

    fn verify(&mut self, token: &str, cancel: Cancel) -> Result<ApiResult<AccountInfo>> {
        let request = VerifyTokenRequest::new(Arc::new(PatText::new(token.to_owned())), cancel);
        let expected = request.id;
        self.host.verify_token(request);
        match self.wait_for_events().pop() {
            Some(HostEvent::VerifyTokenFinished { id, result }) if id == expected => result,
            other => panic!("{other:?}"),
        }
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
fn 可以從別的執行緒回報_只叫醒UI執行緒一次() {
    let mut h = Harness::new();
    let errors = h.host.background_errors();

    thread::spawn(move || {
        errors.report("網路變化", &error("一"));
        errors.report("網路變化", &error("二"));
    })
    .join()
    .unwrap();

    assert_eq!(h.ui.pending(), 1);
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

// ── 使用者操作 ────────────────────────────────────────────────────

/// 引擎的主體不能用時（這裡是還沒啟動）每一種操作照樣有結果，UI 才清得掉「送出中」「正在檢查」。
#[test]
fn 每一種操作都有結果_panic也一樣() {
    let mut h = Harness::new();
    let check = CheckConnectionRequest::new(Cancel::none());
    let check_id = check.id;
    h.host.check_connection(check);
    assert!(matches!(&h.wait_for_events()[..], [HostEvent::CheckConnectionFinished { id, .. }] if *id == check_id));

    h.host.copy_failed_log(CopyFailedLogRequest { repo_id: 100, run_id: 1, cancel: Cancel::none() });
    assert!(matches!(&h.wait_for_events()[..], [HostEvent::CopyFailedLogFinished(_)]));

    h.host.send_write(SendWriteRequest {
        action: WriteAction::RerunAll,
        repo_id: 100,
        run_id: 7,
        expected_attempt: 1,
        cancel: Cancel::none(),
    });
    assert!(matches!(&h.wait_for_events()[..], [HostEvent::SendWriteFinished { run_id: 7, .. }]));
}

// ── 驗證 PAT ──────────────────────────────────────────────────────

fn github_user() -> Arc<FakeHttp> {
    FakeHttp::new(|_| Ok(Reply::json(200, r#"{ "login": "alice", "id": 1001 }"#).header("ETag", "\"e\"")))
}

#[test]
fn 用候選的token單獨驗證一次() {
    let github = github_user();
    let mut h = Harness::with_transport(github.clone());

    for _ in 0..2 {
        let result = h.verify(FAKE_TOKEN, Cancel::none()).unwrap();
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
    let mut h = Harness::with_transport(github.clone());

    let result = h.verify(" \u{3000}", Cancel::none());

    assert!(matches!(result, Err(CoreError::Argument(_))), "{result:?}");
    assert!(github.requests().is_empty());
}

#[test]
fn 驗證可以取消() {
    let mut h = Harness::with_transport(FakeHttp::with_async(|_| Box::pin(std::future::pending())));
    let stop = CancellationToken::new();
    stop.cancel();

    assert!(matches!(h.verify(FAKE_TOKEN, stop.into()), Err(CoreError::Cancelled)));
}

// ── 啟動與結束 ────────────────────────────────────────────────────

#[test]
fn 啟動失敗用橫幅提示() {
    let mut h = Harness::new();

    // 第二次一定失敗：監看引擎只能啟動一次。
    h.host.start();
    h.host.start();

    loop {
        let events = h.wait_for_events();
        if events.iter().any(|event| matches!(event, HostEvent::BackgroundError(_))) {
            break;
        }
    }
    assert!(h.log().contains("監看引擎啟動失敗"), "{}", h.log());
}

#[test]
fn 結束之後的操作不做事也不再叫醒UI執行緒() {
    let mut h = Harness::new();

    h.host.shut_down();
    // 可以重複呼叫。
    h.host.shut_down();
    h.host.start();
    h.host.check_connection(CheckConnectionRequest::new(Cancel::none()));
    h.host.report_background_error("結束之後", &error("壞了"));

    assert_eq!(h.ui.pending(), 0);
    assert!(h.host.take_events().is_empty());
    assert!(h.log().contains("結束之後"));
}
