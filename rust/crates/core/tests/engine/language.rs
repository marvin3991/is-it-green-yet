//! 引擎的畫面文字用設定裡的語言（MonitorEngineLanguageTests.cs；不看共用的目前語言）；
//! 設定頁換語言（`SettingsChanged`）之後，快照、橫幅、問題標示、提示與操作結果都換成新的語言。測試名稱沿用 C# 版的中文方法名。
#![allow(non_snake_case)]

use iigy_core::cancel::Cancel;
use iigy_core::engine::{BannerInfo, BannerKind, EngineCommand};
use iigy_core::localization::{self, AppLanguage};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::EngineHarness;
use iigy_test_support::engine_harness::{PROBE_A_PATH, PULLS_PATH, start};
use iigy_test_support::fake_data::{self, Item, REPO_ID};

const FORBIDDEN: u16 = 403;
const GONE: u16 = 410;

const ENGLISH_PRIMARY_LIMIT: &str = "API rate limit used up. Expected to reset at 10:10.";
const ENGLISH_PULLS_PROBLEM: &str = "Missing the Pull requests permission, or not accessible";

#[tokio::test]
async fn 英文設定的快照橫幅與系統匣原因是英文() {
    let h = create_english(|h| h.main.runs.lock().push(yesterday_run(Some("failure"))));
    h.drain().await;
    h.github.override_error(PROBE_A_PATH, GONE, "API version is no longer supported.");

    h.advance(tuning::PROBE_INTERVAL).await;

    let banner = banner(&h);
    assert_eq!(banner.kind, BannerKind::VersionError);
    assert_eq!(banner.text, "This GitHub API version is no longer supported. Please update the app.");
    assert_eq!(h.last().tray_issue_line.as_deref(), Some("App outdated"));
    assert_eq!(only_label(&h), "Failed");
}

#[tokio::test]
async fn 英文設定的主額度橫幅與限流原因是英文() {
    let h = create_english(|_| {});
    h.drain().await;
    primary_limit(&h);

    h.advance(tuning::PROBE_INTERVAL).await;

    let banner = banner(&h);
    assert_eq!(banner.kind, BannerKind::PrimaryLimit);
    assert_eq!(banner.text, ENGLISH_PRIMARY_LIMIT);
    assert_eq!(h.last().tray_issue_line.as_deref(), Some("Rate limited, retry 10:10"));
}

#[tokio::test]
async fn 英文設定的權限問題標示與提示是英文() {
    let running = running_run();
    let h = create_english(|h| h.main.runs.lock().push(running.clone()));
    h.drain().await;
    fake_data::complete(&running, "failure", h.clock.utc_now());
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), ["Failed: octo-org/sample-app · CI #42"]);

    forbid_pulls(&h);
    h.post_and_drain(EngineCommand::RefreshAll).await;

    assert_eq!(h.repo_row(REPO_ID).problem_note.as_deref(), Some(ENGLISH_PULLS_PROBLEM));
}

#[tokio::test]
async fn 共用的目前語言不影響Engine() {
    // 測試的共用語言是繁體中文；引擎只看自己的設定（英文）。
    assert_eq!(localization::current(), AppLanguage::TraditionalChinese);
    let queued = fake_data::run(9001, 42, "queued", None, start() - TimeSpan::from_mins(1)).updated(start());
    let h = create_english(|h| h.main.runs.lock().push(queued));

    h.drain().await;

    assert_eq!(only_label(&h), "Queued");
}

#[tokio::test]
async fn 換語言後一次性提示換成新的文字並保留識別碼() {
    let h = EngineHarness::new();
    h.drain().await;
    h.github.add_header(PROBE_A_PATH, "Deprecation", "@1798761600");
    h.advance(tuning::PROBE_INTERVAL).await;
    let chinese = banner(&h);
    assert_eq!(chinese.text, "GitHub API 版本即將停止支援，請留意程式更新。");
    assert_ne!(chinese.notice_id, 0);

    h.save_settings(|settings| settings.language = AppLanguage::English);
    h.step().await;

    let english = banner(&h);
    assert_eq!(english.kind, BannerKind::Deprecated);
    assert_eq!(english.text, "This GitHub API version will soon stop being supported. Watch for an app update.");
    // App 用識別碼記住使用者關掉的是哪一則：換語言不能讓關掉的提示又冒出來。
    assert_eq!(english.notice_id, chinese.notice_id);

    // 換回中文：同一則提示，文字回到中文。
    h.save_settings(|settings| settings.language = AppLanguage::TraditionalChinese);
    h.step().await;
    assert_eq!(banner(&h).text, chinese.text);
    assert_eq!(banner(&h).notice_id, chinese.notice_id);
}

#[tokio::test]
async fn 換語言後全域暫停的橫幅換成新的文字並保留恢復時間() {
    let h = EngineHarness::new();
    h.drain().await;
    primary_limit(&h);
    h.advance(tuning::PROBE_INTERVAL).await;
    let chinese = banner(&h);
    assert_eq!(chinese.text, "主額度用完，預計 10:10 恢復。");

    h.save_settings(|settings| settings.language = AppLanguage::English);
    h.step().await;

    let english = banner(&h);
    assert_eq!(english.kind, BannerKind::PrimaryLimit);
    assert_eq!(english.text, ENGLISH_PRIMARY_LIMIT);
    assert_eq!(english.until, chinese.until);
    assert_eq!(h.last().tray_issue_line.as_deref(), Some("Rate limited, retry 10:10"));
}

#[tokio::test]
async fn 換語言後問題標示與清單的狀態換成新的語言() {
    let h = EngineHarness::create(|h| h.main.runs.lock().push(yesterday_run(Some("timed_out"))));
    h.drain().await;
    forbid_pulls(&h);
    h.post_and_drain(EngineCommand::RefreshAll).await;
    assert_eq!(h.repo_row(REPO_ID).problem_note.as_deref(), Some("缺少 Pull requests 權限或無法存取"));
    assert_eq!(only_label(&h), "失敗（逾時）");

    h.save_settings(|settings| settings.language = AppLanguage::English);
    h.step().await;

    assert_eq!(h.repo_row(REPO_ID).problem_note.as_deref(), Some(ENGLISH_PULLS_PROBLEM));
    let states = h.cache.get_repo_states().unwrap();
    assert_eq!(states[&REPO_ID].problem_note.as_deref(), Some(ENGLISH_PULLS_PROBLEM));
    assert_eq!(only_label(&h), "Failed (timed out)");
}

#[tokio::test]
async fn 換語言前排進合併視窗的提示用新的語言送出() {
    let running = running_run();
    let h = EngineHarness::create(|h| h.main.runs.lock().push(running.clone()));
    h.drain().await;
    fake_data::complete(&running, "failure", h.clock.utc_now());
    h.advance(tuning::ACTIVE_REPO_INTERVAL).await;
    assert_eq!(h.toasts(), []);

    // 完成觀察時是中文；合併視窗還沒過就換成英文。
    h.save_settings(|settings| settings.language = AppLanguage::English);
    h.advance(tuning::NOTIFICATION_MERGE_WINDOW).await;

    assert_eq!(toast_titles(&h), ["Failed: octo-org/sample-app · CI #42"]);
}

#[tokio::test]
async fn 英文設定的複製失敗log結果是英文() {
    let h = create_english(|h| h.main.runs.lock().push(yesterday_run(Some("failure"))));
    h.drain().await;

    // 沒有任何 job（例如 startup_failure）：spec §10.9 第 4 點的訊息。
    let copy = h.engine().copy_failed_log(REPO_ID, 9001, &Cancel::none()).await.unwrap();

    assert!(!copy.success);
    assert_eq!(copy.message, "This run has no failed job logs to copy.");
}

#[tokio::test]
async fn 英文設定的檢查連線結果是英文() {
    let h = create_english(|_| {});
    h.drain().await;

    let result = h.engine().check_connection(&Cancel::none()).await.unwrap();

    assert!(result.ok);
    assert_eq!(result.message, "1 repo visible (0 private)");
}

// ── 輔助 ───────────────────────────────────────────────────────────

fn create_english(arrange: impl FnOnce(&EngineHarness)) -> EngineHarness {
    EngineHarness::create(|h| {
        h.change_settings(|settings| settings.language = AppLanguage::English);
        arrange(h);
    })
}

/// 昨天完成的 run（9001）。
fn yesterday_run(conclusion: Option<&str>) -> Item {
    fake_data::run(9001, 42, "completed", conclusion, start() - TimeSpan::from_days(1))
}

/// 一分鐘前開始、還在跑的 run（9001）。
fn running_run() -> Item {
    fake_data::run(9001, 42, "in_progress", None, start() - TimeSpan::from_mins(1)).updated(start())
}

fn banner(h: &EngineHarness) -> BannerInfo {
    h.last().banner.clone().expect("a banner")
}

/// 主清單唯一一列的狀態文字。
fn only_label(h: &EngineHarness) -> String {
    let last = h.last();
    let [row] = last.rows.as_slice() else { panic!("{} rows", last.rows.len()) };
    row.state.label.to_string()
}

fn toast_titles(h: &EngineHarness) -> Vec<String> {
    h.toasts().into_iter().map(|toast| toast.title).collect()
}

/// PR 清單一直回權限不足。
fn forbid_pulls(h: &EngineHarness) {
    h.github.override_path(PULLS_PATH, |github, _| {
        let needed = [("X-Accepted-GitHub-Permissions", "pull_requests=read")];
        Ok(github.error(FORBIDDEN, "Resource not accessible by integration", &needed))
    });
}

/// 下一個探測回主額度用完（reset 在 600 秒後），只回這一次。
fn primary_limit(h: &EngineHarness) {
    h.github.override_times(PROBE_A_PATH, 1, |github, _| {
        let reset = github.reset_epoch(TimeSpan::from_secs(600)).to_string();
        let headers =
            [("x-ratelimit-remaining", "0"), ("x-ratelimit-used", "5000"), ("x-ratelimit-reset", reset.as_str())];
        Ok(github.error(FORBIDDEN, "API rate limit exceeded for user ID 1001.", &headers))
    });
}
