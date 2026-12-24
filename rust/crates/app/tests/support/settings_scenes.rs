//! 設定頁的參考圖，一張一個場景；名稱與內容同 C# 版的出圖工具。

use std::time::Duration;

use iigy_app::ui::{self, SettingsItem};
use iigy_app::windows::Settings;
use iigy_core::CoreError;
use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::engine::ConnectionCheckResult;
use iigy_core::github::{ApiOutcome, ApiResult};
use iigy_core::localization::{self, AppLanguage};
use iigy_core::models::{AccountInfo, AppSettings, AuthMode, ConnectionIssue};
use iigy_presenter::settings_view_model::{PatText, SettingsControl, SettingsDraft, SettingsEffect};
use slint::Global;
use slint::platform::Key;

use super::headless;
use super::picture::Picture;
use super::settings::{FakeHost, PAT, access_denied, account, data};

const ZH: AppLanguage = AppLanguage::TraditionalChinese;
const EN: AppLanguage = AppLanguage::English;

/// 一般的大小與最小的大小。
const NORMAL: (f32, f32) = (720.0, 560.0);
const SMALL: (f32, f32) = (480.0, 360.0);

type Scene = (&'static str, fn() -> Picture);

pub const SCENES: &[Scene] = &[
    ("settings-top", || page(ZH, NORMAL, 0.0)),
    ("settings-middle", || page(ZH, NORMAL, 497.0)),
    ("settings-bottom", || page(ZH, NORMAL, f32::MAX)),
    ("settings-top-480x360", || page(ZH, SMALL, 0.0)),
    ("settings-bottom-480x360", || page(ZH, SMALL, f32::MAX)),
    ("settings-top-en", || page(EN, NORMAL, 0.0)),
    ("settings-middle-en", || page(EN, NORMAL, 510.0)),
    ("settings-bottom-en", || page(EN, NORMAL, f32::MAX)),
    ("settings-top-480x360-en", || page(EN, SMALL, 0.0)),
    ("settings-bottom-480x360-en", || page(EN, SMALL, f32::MAX)),
    // 高度是 C# 版剛好不必捲動的高度。
    ("settings-full-720", || page(ZH, (720.0, 1555.0), 0.0)),
    ("settings-full-480", || page(ZH, (480.0, 1581.0), 0.0)),
    ("settings-full-720-en", || page(EN, (720.0, 1581.0), 0.0)),
    ("settings-full-480-en", || page(EN, (480.0, 1620.0), 0.0)),
    ("settings-full-720-inverted", inverted),
    ("settings-account-unauthorized", || signed_in(AuthStatus::Unauthorized, TokenSource::None)),
    ("settings-account-verifying", || signed_in(AuthStatus::Unknown, TokenSource::GhEnvironment)),
    ("settings-account-signed-in-no-login", || signed_in(AuthStatus::Ok, TokenSource::GhStored)),
    ("settings-connection-checking", || check_connection(None)),
    ("settings-connection-ok", || check_connection(Some((true, 3, false)))),
    ("settings-connection-scopes", || check_connection(Some((true, 0, true)))),
    ("settings-connection-failed", || check_connection(Some((false, 0, false)))),
    ("settings-pat-clear", || clear_pat(FakeHost::new(ZH))),
    ("settings-pat-clear-needs-gh", || clear_pat(FakeHost::with_pat(ZH))),
    ("settings-pat-focused", || focused_pat(false)),
    ("menu-edit-pat", || focused_pat(true)),
    ("settings-error-range-failure", || invalid(|draft| draft.failure_toast_seconds = "2".to_owned())),
    ("settings-error-range-success", || invalid(|draft| draft.success_toast_seconds = "abc".to_owned())),
    ("settings-error-range-log", || invalid(|draft| draft.log_tail_lines = "5001".to_owned())),
    ("settings-error-pat-required", || rejected(FakeHost::with_pat(ZH), "", ConnectionIssue::NONE)),
    ("settings-error-pat-clear-needs-gh", || clear_and_save(ZH, NORMAL)),
    ("settings-error-pat-format", || rejected(FakeHost::with_pat(ZH), "ghp_ 000", ConnectionIssue::NONE)),
    ("settings-error-pat-too-long", || rejected(FakeHost::with_pat(ZH), &"0".repeat(1300), ConnectionIssue::NONE)),
    ("settings-error-pat-rate-limited", || rejected(FakeHost::with_pat(ZH), PAT, ConnectionIssue::RATE_LIMITED)),
    ("settings-error-pat-version-error", || rejected(FakeHost::with_pat(ZH), PAT, ConnectionIssue::VERSION_ERROR)),
    ("settings-error-pat-unauthorized", || verified(ApiOutcome::Unauthorized, 401, false, 1)),
    ("settings-error-pat-rejected-again", || verified(ApiOutcome::Unauthorized, 401, false, 2)),
    ("settings-error-pat-verify-failed", || verified(ApiOutcome::ServerError, 503, false, 1)),
    ("settings-error-credential-write-failed", || verified(ApiOutcome::Ok, 200, true, 1)),
    ("settings-error-credential-read-failed", || {
        let mut host = FakeHost::with_pat(ZH);
        host.system.credentials_fail = true;
        rejected(host, "", ConnectionIssue::NONE)
    }),
    ("settings-error-credential-delete-failed", || {
        let mut host = FakeHost::new(ZH);
        host.system.credentials_fail = true;
        let mut settings = host.open(NORMAL.0, NORMAL.1);
        let _ = settings.logic.press(SettingsControl::ClearPat);
        save(&mut settings, &mut host, "");
        picture(&mut settings)
    }),
    ("settings-error-browser-failed", || {
        failed(|settings, host, error| settings.logic.finish_open_link(host, Err(error)))
    }),
    ("settings-error-folder-failed", || {
        failed(|settings, host, error| settings.logic.finish_open_data_folder(host, Err(error)))
    }),
    ("settings-error-notices-failed", || {
        failed(|settings, host, error| settings.logic.finish_show_notices(host, Err(error)))
    }),
    ("settings-error-save-failed", || {
        let mut host = FakeHost::new(ZH);
        host.saving_fails = true;
        rejected(host, "", ConnectionIssue::NONE)
    }),
    ("settings-error-startup-failed", || {
        let mut host = FakeHost::new(ZH);
        host.system.startup_fails = true;
        let mut settings = host.open(NORMAL.0, NORMAL.1);
        let _ = settings.logic.edit(|draft| draft.run_at_startup = true);
        save(&mut settings, &mut host, "");
        picture(&mut settings)
    }),
    ("settings-error-480x360", || clear_and_save(ZH, SMALL)),
    ("settings-error-en", || clear_and_save(EN, NORMAL)),
    ("settings-verifying", || verifying(NORMAL)),
    ("settings-verifying-480x360", || verifying(SMALL)),
    ("settings-full-720-verifying", || verifying((720.0, 1555.0))),
    ("settings-focus-close", || focused(SettingsItem::TitleClose)),
    ("settings-focus-ghcliradio", || focused(SettingsItem::GhCli)),
    ("settings-focus-patradio", || focused(SettingsItem::Pat)),
    ("settings-focus-checkconnectionbutton", || focused(SettingsItem::CheckConnection)),
    ("settings-focus-clearpatbutton", || focused(SettingsItem::ClearPat)),
    ("settings-focus-ignoreenvbox", || focused(SettingsItem::IgnoreGhTokenEnv)),
    ("settings-focus-failuresecondsbox", || focused(SettingsItem::FailureToastSeconds)),
    ("settings-focus-openfolderbutton", || focused(SettingsItem::OpenDataFolder)),
    ("settings-focus-projectlink", || focused(SettingsItem::ProjectLink)),
    ("settings-focus-noticeslink", || focused(SettingsItem::Notices)),
    ("settings-focus-cancelbutton", || focused(SettingsItem::Cancel)),
    ("settings-focus-savebutton", || focused(SettingsItem::Save)),
];

fn picture(settings: &mut Settings) -> Picture {
    settings.refresh();
    // 插入點閃到看不見的那一半：參考圖沒有畫。
    headless::wait(Duration::from_millis(600));
    Picture::of(settings.window.ui())
}

fn page(language: AppLanguage, (width, height): (f32, f32), offset: f32) -> Picture {
    let mut settings = FakeHost::new(language).open(width, height);
    settings.window.ui().invoke_scroll_to(offset);
    picture(&mut settings)
}

/// 每個選項都和預設相反。
fn inverted() -> Picture {
    let mut host = FakeHost::new(ZH);
    host.settings = AppSettings {
        auth_mode: AuthMode::Pat,
        ignore_gh_token_env: true,
        include_forks: true,
        include_collaborator_repos: true,
        notify_tracked_failure: false,
        notify_my_run_success: false,
        notify_watched_run_done: false,
        failure_toast_seconds: 120,
        success_toast_seconds: 60,
        log_tail_lines: 5000,
        allow_write_actions: true,
        minimize_to_tray: false,
        always_on_top: true,
        check_for_updates: false,
        ..host.settings
    };
    host.system.starts_with_windows = true;
    host.snapshot = account(AuthStatus::Ok, TokenSource::Pat, ConnectionIssue::NONE);
    let mut settings = host.open(720.0, 1555.0);
    data(&settings).set_pat(PAT.into());
    picture(&mut settings)
}

fn signed_in(auth: AuthStatus, source: TokenSource) -> Picture {
    let mut host = FakeHost::new(ZH);
    host.login = None;
    host.snapshot = account(auth, source, ConnectionIssue::NONE);
    picture(&mut host.open(NORMAL.0, NORMAL.1))
}

/// 結果是成不成功、私有的 repo 有幾個、scopes 有沒有提示；`None` 是還在檢查。
fn check_connection(result: Option<(bool, i32, bool)>) -> Picture {
    const VISIBLE: i32 = 12;
    let host = FakeHost::new(ZH);
    let mut settings = host.open(NORMAL.0, NORMAL.1);
    let Some(SettingsEffect::CheckConnection(request)) = settings.logic.press(SettingsControl::CheckConnection) else {
        panic!("「檢查連線」要送出請求");
    };
    if let Some((ok, private_repos, note)) = result {
        let text = localization::of(ZH);
        let failure = localization::format(text.common_status_code, &["401"]);
        let message = if ok {
            let private = private_repos.to_string();
            let count = i64::from(VISIBLE);
            localization::plural(count, text.action_visible_repos_one, text.action_visible_repos_other, &[&private])
        } else {
            localization::format(text.action_connection_failed, &[&failure])
        };
        let result = ConnectionCheckResult {
            ok,
            login: ok.then(|| "octocat".to_owned()),
            visible_repos: if ok { VISIBLE } else { 0 },
            private_repos,
            scopes_note: note.then(|| text.action_scopes_without_repo.to_owned()),
            message,
        };
        settings.logic.finish_check_connection(&host, request.id, Ok(result));
    }
    picture(&mut settings)
}

fn clear_pat(host: FakeHost) -> Picture {
    let mut settings = host.open(NORMAL.0, NORMAL.1);
    let _ = settings.logic.press(SettingsControl::ClearPat);
    picture(&mut settings)
}

/// 輸入框裡有 PAT、有焦點；`menu` 是全選之後開右鍵選單。
fn focused_pat(menu: bool) -> Picture {
    let mut settings = FakeHost::with_pat(ZH).open(NORMAL.0, NORMAL.1);
    data(&settings).set_pat(if menu { &PAT[..8] } else { PAT }.into());
    let ui = settings.window.ui();
    ui.invoke_focus_item(SettingsItem::PatBox, false);
    headless::settle();
    if menu {
        // 參考圖的剪貼簿裡有文字。
        ui::EditMenu::get(ui).on_clipboard_has_text(|| true);
        headless::press_with(ui, &[Key::Control], 'a');
        headless::press_with(ui, &[Key::Shift], Key::F10);
    }
    picture(&mut settings)
}

/// 按「儲存」；要先驗證 PAT 時停在那裡。
fn save(settings: &mut Settings, host: &mut FakeHost, pat: &str) -> Option<SettingsEffect> {
    settings.logic.save(host, None, PatText::new(pat.to_owned()))
}

fn invalid(change: fn(&mut SettingsDraft)) -> Picture {
    let mut host = FakeHost::new(ZH);
    let mut settings = host.open(NORMAL.0, NORMAL.1);
    // 參考圖捲在最上面，看不到數字；輸入框的內容不必跟著改。
    let _ = settings.logic.edit(change);
    save(&mut settings, &mut host, "");
    picture(&mut settings)
}

/// 不必問 GitHub 就知道不能存。
fn rejected(mut host: FakeHost, pat: &str, issues: ConnectionIssue) -> Picture {
    host.snapshot = account(AuthStatus::Ok, TokenSource::GhStored, issues);
    let mut settings = host.open(NORMAL.0, NORMAL.1);
    assert!(save(&mut settings, &mut host, pat).is_none());
    picture(&mut settings)
}

/// GitHub 回答之後沒有存成；`fails` 是認證管理員寫不進去，`attempts` 是用同一個 PAT 按幾次。
fn verified(outcome: ApiOutcome, status_code: i32, fails: bool, attempts: u32) -> Picture {
    let mut host = FakeHost::with_pat(ZH);
    host.system.credentials_fail = fails;
    let mut settings = host.open(NORMAL.0, NORMAL.1);
    for _ in 0..attempts {
        let Some(SettingsEffect::VerifyToken(request)) = save(&mut settings, &mut host, PAT) else { break };
        let value = (outcome == ApiOutcome::Ok).then(|| AccountInfo { user_id: 1, login: "octocat".to_owned() });
        let answer = ApiResult { value, status_code, ..ApiResult::of(outcome) };
        let done = settings.logic.finish_save(&mut host, request.id, Ok(answer), None, false);
        assert!(done.is_none());
    }
    picture(&mut settings)
}

fn failed(finish: fn(&mut Settings, &FakeHost, CoreError)) -> Picture {
    let host = FakeHost::new(ZH);
    let mut settings = host.open(NORMAL.0, NORMAL.1);
    finish(&mut settings, &host, access_denied());
    picture(&mut settings)
}

fn clear_and_save(language: AppLanguage, (width, height): (f32, f32)) -> Picture {
    let mut host = FakeHost::with_pat(language);
    let mut settings = host.open(width, height);
    let _ = settings.logic.press(SettingsControl::ClearPat);
    save(&mut settings, &mut host, "");
    picture(&mut settings)
}

fn verifying((width, height): (f32, f32)) -> Picture {
    let mut host = FakeHost::with_pat(ZH);
    let mut settings = host.open(width, height);
    assert!(matches!(save(&mut settings, &mut host, PAT), Some(SettingsEffect::VerifyToken(_))));
    picture(&mut settings)
}

/// 用 Tab 走到這個元件：看不到時自己捲過去，捲到哪裡也和 C# 版一樣。
fn focused(item: SettingsItem) -> Picture {
    let mut settings = FakeHost::new(ZH).open(NORMAL.0, NORMAL.1);
    let ui = settings.window.ui();
    for _ in 0..SettingsControl::TAB_ORDER.len() {
        headless::press(ui, Key::Tab);
        if ui.get_focused() == item {
            break;
        }
    }
    assert_eq!(ui.get_focused(), item);
    // 底部的按鈕不會動到內容；參考圖停在最上面。
    if matches!(item, SettingsItem::Cancel | SettingsItem::Save) {
        ui.invoke_scroll_to(0.0);
    }
    picture(&mut settings)
}
