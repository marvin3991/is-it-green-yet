//! 設定頁：儲存的每一條路徑、PAT 的去向、焦點與關閉。所有屬性逐步和 C# 版比對的在 `settings_and_repos`。

use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::display::web_links;
use iigy_core::engine::ConnectionCheckResult;
use iigy_core::github::{ApiOutcome, ApiResult};
use iigy_core::localization::{self, AppLanguage};
use iigy_core::models::{AccountInfo, AppSettings, AuthMode, ConnectionIssue, RefreshMode};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::{CoreError, Result};
use iigy_presenter::keyboard::{Key, KeyOutcome, Modifiers};
use iigy_presenter::settings_view_model::{
    CheckConnectionRequest, PatText, SettingsControl, SettingsDraft, SettingsEffect, SettingsSection, SettingsWindow,
    VerifyTokenRequest,
};

use super::settings_world::{FOLDER, LONGEST_PAT, SettingsWorld, auth_snapshot, settings_text};

const UNEXPECTED: &str = "發生未預期的錯誤，已記錄到 error.log。";

fn open(world: &SettingsWorld) -> SettingsWindow {
    SettingsWindow::new(world)
}

/// 設定頁切到 PAT，認證管理員還沒有存過。
fn open_with_pat_mode(world: &SettingsWorld) -> SettingsWindow {
    let mut window = open(world);
    edit(&mut window, |draft| draft.auth_mode = AuthMode::Pat);
    window
}

/// 改選項或數字欄位，不會要 UI 做別的事。
#[track_caller]
fn edit(window: &mut SettingsWindow, change: impl FnOnce(&mut SettingsDraft)) {
    assert!(window.edit(change).is_none());
}

/// 焦點在 PAT 輸入框時按下「儲存」。
fn save(window: &mut SettingsWindow, world: &mut SettingsWorld, pat: &str) -> Option<SettingsEffect> {
    assert!(matches!(window.press(SettingsControl::Save), Some(SettingsEffect::Save)));
    window.save(world, Some(SettingsControl::PatBox), PatText::new(pat.to_owned()))
}

fn verify_request(effect: Option<SettingsEffect>) -> VerifyTokenRequest {
    match effect {
        Some(SettingsEffect::VerifyToken(request)) => request,
        other => panic!("{other:?}"),
    }
}

fn check_request(effect: Option<SettingsEffect>) -> CheckConnectionRequest {
    match effect {
        Some(SettingsEffect::CheckConnection(request)) => request,
        other => panic!("{other:?}"),
    }
}

fn account() -> Result<ApiResult<AccountInfo>> {
    let account = AccountInfo { user_id: 1, login: "alice".to_owned() };
    Ok(ApiResult { value: Some(account), status_code: 200, ..ApiResult::of(ApiOutcome::Ok) })
}

fn refused(outcome: ApiOutcome, status_code: i32) -> Result<ApiResult<AccountInfo>> {
    Ok(ApiResult { status_code, ..ApiResult::of(outcome) })
}

/// 驗證完、焦點還停在視窗本身。
fn finish(
    window: &mut SettingsWindow,
    world: &mut SettingsWorld,
    request: &VerifyTokenRequest,
    result: Result<ApiResult<AccountInfo>>,
) -> Option<SettingsEffect> {
    window.finish_save(world, request.id, result, None, true)
}

fn is_close(effect: &Option<SettingsEffect>) -> bool {
    matches!(effect, Some(SettingsEffect::Close))
}

fn error_text(window: &SettingsWindow) -> String {
    window.view().error_text
}

fn call_names(world: &SettingsWorld) -> Vec<String> {
    let first_words = |call: String| {
        let words = if call.starts_with("post") || call.starts_with("startup") { 2 } else { 1 };
        call.split(' ').take(words).collect::<Vec<_>>().join(" ")
    };
    world.take_calls().into_iter().map(first_words).collect()
}

// ── 讀入 ───────────────────────────────────────────────────────────

#[test]
fn 打開時是目前的設定_開機自啟以登錄檔為準() {
    let mut world = SettingsWorld::new();
    world.settings = AppSettings {
        include_forks: true,
        run_at_startup: true,
        log_tail_lines: 321,
        language: AppLanguage::English,
        ..AppSettings::default()
    };
    // 使用者在外面手動關掉了。
    world.with(|world| world.startup_enabled = false);

    let view = open(&world).view();

    assert!(view.draft.include_forks && !view.draft.run_at_startup);
    assert_eq!(view.draft.log_tail_lines, "321");
    assert_eq!(view.draft.language, AppLanguage::English);
    assert_eq!(view.data_folder, FOLDER);
    assert!(world.take_calls().is_empty());
}

#[test]
fn 帳號與token來源跟著快照() {
    let mut world = SettingsWorld::new();
    world.latest_snapshot =
        Some(auth_snapshot(AuthStatus::Unauthorized, TokenSource::None, ConnectionIssue::UNAUTHORIZED));
    let mut window = open(&world);
    let view = window.view();
    assert_eq!((view.account_text.as_str(), view.token_source_text.as_str()), ("尚未登入", "沒有可用的 token"));

    // 引擎驗證成功時先把帳號寫進 cache.db，才發布快照。
    world.with(|world| world.account = Some("alice".to_owned()));
    window.on_snapshot(&world, &auth_snapshot(AuthStatus::Ok, TokenSource::GhEnvironment, ConnectionIssue::NONE));

    let view = window.view();
    assert_eq!(view.account_text, "alice");
    assert_eq!(view.token_source_text, "環境變數 GH_TOKEN／GITHUB_TOKEN");
}

#[test]
fn 讀不到帳號時照樣開得起來_登入後只寫已登入() {
    for fault in ["format", "panic"] {
        let mut world = SettingsWorld::new();
        world.with(|world| world.account_fault = fault.to_owned());
        world.latest_snapshot = Some(auth_snapshot(AuthStatus::Ok, TokenSource::GhStored, ConnectionIssue::NONE));

        let window = open(&world);

        assert_eq!(window.view().account_text, "已登入");
        // 建立時與剛驗證成功時各讀一次。
        assert_eq!(world.log_contexts(), ["讀取帳號", "讀取帳號"]);
    }
}

#[test]
fn 標籤的範圍與版本() {
    assert_eq!(SettingsControl::FailureToastSeconds.label(), "失敗提示停留秒數（3–120）");
    assert_eq!(SettingsControl::SuccessToastSeconds.label(), "成功提示停留秒數（2–60）");
    assert_eq!(SettingsControl::LogTailLines.label(), "每個 job 保留的行數（20–5000）");
    assert_eq!(SettingsControl::CheckForUpdates.label(), "定期檢查新版本（每 3 天）");
    assert_eq!(SettingsControl::ProjectLink.label(), "https://github.com/marvin3991/is-it-green-yet");

    let view = open(&SettingsWorld::new()).view();
    assert_eq!(view.version_label, "版本 9.8.7");
    assert_eq!((view.title, view.auth_method_text), ("設定", "認證方式"));
    assert_eq!((view.signed_in_as_text, view.token_source_label), ("目前登入：", "token 來源："));
    assert!(view.allow_write_actions_hint.starts_with("開啟後，run 選單會出現"));
}

// ── 儲存：不必驗證 PAT ───────────────────────────────────────────────

#[test]
fn 儲存成功時依序套用再通知引擎_關閉時回報已儲存() {
    let mut world = SettingsWorld::new();
    let mut window = open(&world);
    edit(&mut window, |draft| {
        draft.run_at_startup = true;
        draft.minimize_to_tray = false;
        draft.language = AppLanguage::English;
    });
    assert!(world.take_calls().is_empty());

    let effect = save(&mut window, &mut world, "");

    assert!(is_close(&effect), "{effect:?}");
    let saved = world.settings.clone();
    assert!(saved.run_at_startup && !saved.minimize_to_tray && saved.language == AppLanguage::English);
    let written = settings_text(&saved);
    assert_eq!(
        world.take_calls(),
        ["startup on".to_owned(), format!("save {written}"), format!("post SettingsChanged {written}")]
    );
    assert!(window.close());
}

/// 設定頁開著的期間，主視窗的置頂鈕、自動更新、檢查新版本的紀錄都可能改了設定：不在設定頁上的欄位要留著新的值。
#[test]
fn 儲存只改設定頁上的欄位() {
    let mut world = SettingsWorld::new();
    let mut window = open(&world);
    edit(&mut window, |draft| draft.include_forks = true);
    let checked_at = DateTimeOffset::new((2026, 12, 1), (0, 0, 0), TimeSpan::ZERO);
    let changed_meanwhile = AppSettings {
        refresh_mode: RefreshMode::Paused,
        previous_refresh_mode: RefreshMode::Minutes5,
        last_update_check_utc: Some(checked_at),
        last_notified_version: Some("0.5.0".to_owned()),
        always_on_top: true,
        ..AppSettings::default()
    };
    world.settings = changed_meanwhile.clone();

    assert!(is_close(&save(&mut window, &mut world, "")));

    // 「視窗置頂」在設定頁上，寫回的是設定頁的值（已知限制第 4 項）。
    let expected = AppSettings { include_forks: true, always_on_top: false, ..changed_meanwhile };
    assert_eq!(world.settings, expected);
}

#[test]
fn 沒有改變開機自啟時不寫登錄檔_舊格式照樣改寫() {
    for (enabled, legacy, expected) in [(false, false, None), (true, false, None), (true, true, Some("startup on"))] {
        let mut world = SettingsWorld::new();
        world.with(|world| (world.startup_enabled, world.startup_legacy) = (enabled, legacy));
        let mut window = open(&world);

        assert!(is_close(&save(&mut window, &mut world, "")));

        let calls = world.take_calls();
        assert_eq!(calls.iter().find(|call| call.starts_with("startup")).map(String::as_str), expected);
    }
}

#[test]
fn 取消舊格式的開機自啟是關閉_不是改寫() {
    let mut world = SettingsWorld::new();
    world.with(|world| (world.startup_enabled, world.startup_legacy) = (true, true));
    let mut window = open(&world);
    edit(&mut window, |draft| draft.run_at_startup = false);

    assert!(is_close(&save(&mut window, &mut world, "")));

    assert_eq!(call_names(&world), ["startup off", "save", "post SettingsChanged"]);
}

#[test]
fn 數字欄位接受全形數字與前後空白() {
    let mut world = SettingsWorld::new();
    let mut window = open(&world);
    edit(&mut window, |draft| {
        draft.failure_toast_seconds = "　１２０　".to_owned();
        draft.success_toast_seconds = " +2".to_owned();
        draft.log_tail_lines = "5000".to_owned();
    });

    assert!(is_close(&save(&mut window, &mut world, "")));

    let saved = world.settings.clone();
    assert_eq!((saved.failure_toast_seconds, saved.success_toast_seconds, saved.log_tail_lines), (120, 2, 5000));
}

#[test]
fn 數字超出範圍時什麼都不套用_只說第一個錯的() {
    let mut world = SettingsWorld::new();
    let mut window = open(&world);
    edit(&mut window, |draft| {
        draft.run_at_startup = true;
        draft.success_toast_seconds = "61".to_owned();
        draft.log_tail_lines = "兩百".to_owned();
    });

    assert!(save(&mut window, &mut world, "").is_none());
    assert_eq!(error_text(&window), "成功提示停留秒數必須是 2 到 60 之間的整數。");

    edit(&mut window, |draft| draft.success_toast_seconds = "60".to_owned());
    assert!(save(&mut window, &mut world, "").is_none());
    assert_eq!(error_text(&window), "每個 job 保留的行數必須是 20 到 5000 之間的整數。");

    assert!(world.take_calls().is_empty());
    assert!(!window.close());
}

/// 已知限制第 3 項：數字驗證失敗時，輸入框裡的 PAT 也已經清掉。等驗證的期間「儲存」停用，不會再去讀輸入框。
#[test]
fn 按下儲存一定讀出並清空pat_等驗證的期間不再讀() {
    let mut world = SettingsWorld::new();
    let mut window = open_with_pat_mode(&world);
    edit(&mut window, |draft| draft.log_tail_lines = "0".to_owned());
    assert!(save(&mut window, &mut world, "pat-one").is_none());

    edit(&mut window, |draft| draft.log_tail_lines = "20".to_owned());
    verify_request(save(&mut window, &mut world, "pat-one"));

    assert!(window.press(SettingsControl::Save).is_none());
    assert!(window.save(&mut world, None, PatText::new("pat-two".to_owned())).is_none());
}

// ── 儲存：每一步失敗的還原 ────────────────────────────────────────────

#[test]
fn 開機自啟寫不進去時停下_勾選回到實際狀態() {
    let mut world = SettingsWorld::new();
    world.with(|world| world.startup_faults.set(["invalid"]));
    let mut window = open(&world);
    edit(&mut window, |draft| draft.run_at_startup = true);

    assert!(save(&mut window, &mut world, "").is_none());

    let view = window.view();
    assert!(!view.draft.run_at_startup);
    assert_eq!(view.error_text, "登錄檔寫不進去");
    assert_eq!(world.take_calls(), ["startup on"]);
    assert_eq!(world.log_contexts(), ["設定開機自動啟動失敗"]);
}

#[test]
fn 存檔失敗時改回設定與開機自啟_勾選維持使用者的選擇可以重試() {
    let mut world = SettingsWorld::new();
    let before = world.settings.clone();
    world.with(|world| world.save_faults.set(["io"]));
    let mut window = open(&world);
    edit(&mut window, |draft| {
        draft.run_at_startup = true;
        draft.include_forks = true;
    });

    assert!(save(&mut window, &mut world, "").is_none());

    assert_eq!(error_text(&window), "設定儲存失敗：磁碟已滿");
    assert_eq!(call_names(&world), ["startup on", "save", "startup off"]);
    assert_eq!(world.settings.clone(), before);
    assert!(!world.with(|world| world.startup_enabled));
    assert!(window.view().draft.run_at_startup);

    assert!(is_close(&save(&mut window, &mut world, "")));
    assert_eq!(error_text(&window), "");
    assert_eq!(call_names(&world), ["startup on", "save", "post SettingsChanged"]);
}

#[test]
fn 只改寫了舊格式時_後面失敗也不會關掉開機自啟() {
    let mut world = SettingsWorld::new();
    world.with(|world| {
        (world.startup_enabled, world.startup_legacy) = (true, true);
        world.save_faults.set(["io"]);
    });
    let mut window = open(&world);

    assert!(save(&mut window, &mut world, "").is_none());

    assert_eq!(call_names(&world), ["startup on", "save"]);
    assert!(world.with(|world| world.startup_enabled));
}

#[test]
fn 開機自啟改不回去時只寫記錄_畫面仍是原本的錯誤() {
    let mut world = SettingsWorld::new();
    world.with(|world| {
        world.save_faults.set(["io"]);
        world.startup_faults.set(["", "invalid"]);
    });
    let mut window = open(&world);
    edit(&mut window, |draft| draft.run_at_startup = true);

    assert!(save(&mut window, &mut world, "").is_none());

    assert_eq!(error_text(&window), "設定儲存失敗：磁碟已滿");
    assert_eq!(world.log_contexts(), ["還原開機自動啟動失敗", "儲存設定失敗"]);
}

#[test]
fn 刪除pat失敗時設定檔再存一次原值_開機自啟也改回去() {
    let mut world = SettingsWorld::new();
    let before = settings_text(&world.settings);
    world.with(|world| {
        world.stored = Some("pat-old".to_owned());
        world.credential_faults.set(["os"]);
    });
    let mut window = open(&world);
    edit(&mut window, |draft| {
        draft.run_at_startup = true;
        draft.include_forks = true;
    });
    assert!(matches!(window.press(SettingsControl::ClearPat), Some(SettingsEffect::ClearPatBox)));

    assert!(save(&mut window, &mut world, "").is_none());

    assert_eq!(error_text(&window), "無法從 Windows 認證管理員刪除 PAT：指定的登入工作階段不存在。（錯誤碼 1312）");
    let calls = world.take_calls();
    assert_eq!(calls.len(), 5, "{calls:?}");
    assert_eq!(calls[0], "startup on");
    assert_eq!(calls[2], "delete");
    assert_eq!(calls[3], format!("save {before}"));
    assert_eq!(calls[4], "startup off");
    assert_eq!(settings_text(&world.settings), before);
    assert!(window.view().clear_pat_requested);
}

#[test]
fn 還原設定檔也失敗時只寫記錄_仍把開機自啟改回去() {
    let mut world = SettingsWorld::new();
    world.with(|world| {
        world.credential_faults.set(["panic"]);
        world.save_faults.set(["", "io"]);
    });
    let mut window = open(&world);
    edit(&mut window, |draft| draft.run_at_startup = true);
    assert!(matches!(window.press(SettingsControl::ClearPat), Some(SettingsEffect::ClearPatBox)));

    assert!(save(&mut window, &mut world, "").is_none());

    assert_eq!(error_text(&window), "無法從 Windows 認證管理員刪除 PAT：Panic");
    assert_eq!(world.log_contexts(), ["刪除已存的 PAT 失敗", "還原設定檔失敗"]);
    assert_eq!(call_names(&world), ["startup on", "save", "delete", "save", "startup off"]);
    assert!(world.with(|world| world.reported.clone()).is_empty());
}

#[test]
fn 預期之外的錯誤與panic回報給引擎_視窗留著還能再存() {
    for fault in ["format", "panic"] {
        let mut world = SettingsWorld::new();
        world.with(|world| world.save_faults.set([fault]));
        let mut window = open(&world);

        assert!(save(&mut window, &mut world, "").is_none());

        assert_eq!(error_text(&window), UNEXPECTED);
        let kind = if fault == "panic" { "Panic" } else { "FormatException" };
        assert_eq!(world.with(|world| std::mem::take(&mut world.reported)), [format!("儲存設定: {kind}")]);
        assert!(window.view().can_save);
        assert!(is_close(&save(&mut window, &mut world, "")));
    }
}

// ── 儲存：PAT ──────────────────────────────────────────────────────

#[test]
fn 貼上新的pat先驗證_期間整頁停用() {
    let mut world = SettingsWorld::new();
    let mut window = open_with_pat_mode(&world);

    let request = verify_request(save(&mut window, &mut world, " pat-one\r\n"));

    assert_eq!(request.token.as_str(), "pat-one");
    assert!(world.take_calls().is_empty());
    let view = window.view();
    assert_eq!((view.can_save, view.can_edit, view.status_text.as_str()), (false, false, "正在驗證 PAT…"));
    for control in SettingsControl::TAB_ORDER {
        let expected = matches!(control, SettingsControl::TitleClose | SettingsControl::Cancel);
        assert_eq!(window.view().is_enabled(control), expected, "{control:?}");
    }

    assert!(is_close(&finish(&mut window, &mut world, &request, account())));

    assert_eq!(window.view().status_text, "");
    assert_eq!(world.with(|world| world.stored.clone()).as_deref(), Some("pat-one"));
    // 認證方式改變時，SettingsChanged 就會讓引擎重新取得 token。
    assert_eq!(call_names(&world), ["save", "write", "post SettingsChanged"]);
    assert!(window.close());
}

#[test]
fn 本來就是pat時換一把_另外請引擎重新檢查() {
    let mut world = SettingsWorld::new();
    world.settings.auth_mode = AuthMode::Pat;
    let mut window = open(&world);

    let request = verify_request(save(&mut window, &mut world, "pat-two"));
    finish(&mut window, &mut world, &request, account());

    assert_eq!(call_names(&world), ["save", "write", "post SettingsChanged", "post RecheckAuth"]);
}

/// 「忽略環境變數」改變時 SettingsChanged 就會重新取得 token，不必再送一次。
#[test]
fn 換一把pat又改了忽略環境變數_不另外請引擎重新檢查() {
    let mut world = SettingsWorld::new();
    world.settings.auth_mode = AuthMode::Pat;
    let mut window = open(&world);
    edit(&mut window, |draft| draft.ignore_gh_token_env = true);

    let request = verify_request(save(&mut window, &mut world, "pat-two"));
    finish(&mut window, &mut world, &request, account());

    assert_eq!(call_names(&world), ["save", "write", "post SettingsChanged"]);
}

/// 儲存用的是按下「儲存」那一刻的值；停用的元件遲來的操作一律忽略。
#[test]
fn 驗證期間的操作不影響這次儲存() {
    let mut world = SettingsWorld::new();
    let mut window = open_with_pat_mode(&world);
    let request = verify_request(save(&mut window, &mut world, "pat-one"));

    assert!(window.edit(|draft| draft.auth_mode = AuthMode::GhCli).is_none());
    edit(&mut window, |draft| draft.include_forks = true);
    assert!(window.press(SettingsControl::ClearPat).is_none());
    assert!(window.press(SettingsControl::CheckConnection).is_none());
    assert!(window.press(SettingsControl::OpenDataFolder).is_none());
    assert!(window.press(SettingsControl::ProjectLink).is_none());
    assert!(window.press(SettingsControl::Notices).is_none());

    assert!(is_close(&finish(&mut window, &mut world, &request, account())));
    let saved = world.settings.clone();
    assert_eq!((saved.auth_mode, saved.include_forks), (AuthMode::Pat, false));
}

#[test]
fn 驗證失敗時什麼都不套用_並說明原因() {
    let cases = [
        (refused(ApiOutcome::Unauthorized, 401), "PAT 無效或已過期（狀態碼 401），沒有儲存。"),
        (refused(ApiOutcome::RateLimited, 403), "目前被 GitHub 限流，無法驗證 PAT，沒有儲存；請稍後再試。"),
        (refused(ApiOutcome::Forbidden, 403), "無法驗證 PAT（狀態碼 403），沒有儲存。"),
        (refused(ApiOutcome::NetworkError, 0), "無法驗證 PAT（連線失敗），沒有儲存。"),
        // 200 但內容不能用。
        (refused(ApiOutcome::Ok, 200), "無法驗證 PAT（狀態碼 200），沒有儲存。"),
        (Err(CoreError::Data("x".to_owned())), UNEXPECTED),
        (Err(CoreError::Panic("x".to_owned())), UNEXPECTED),
        (Err(CoreError::Cancelled), ""),
        (Err(CoreError::Disposed), ""),
    ];
    for (result, message) in cases {
        let mut world = SettingsWorld::new();
        let mut window = open_with_pat_mode(&world);
        edit(&mut window, |draft| draft.run_at_startup = true);
        let request = verify_request(save(&mut window, &mut world, "pat-one"));
        let description = format!("{result:?}");

        let effect = finish(&mut window, &mut world, &request, result);

        assert!(matches!(effect, Some(SettingsEffect::Focus(SettingsControl::PatBox))), "{description}: {effect:?}");
        let view = window.view();
        assert_eq!(view.error_text, message, "{description}");
        assert_eq!((view.status_text.as_str(), view.can_save), ("", true), "{description}");
        assert!(world.take_calls().is_empty(), "{description}");
        assert!(!window.close(), "{description}");
    }
}

/// 連續送出無效憑證會被 GitHub 擋下（spec §13.2）。
#[test]
fn 被回401的pat在這一頁不再送第二次() {
    let mut world = SettingsWorld::new();
    let mut window = open_with_pat_mode(&world);
    let request = verify_request(save(&mut window, &mut world, "pat-one"));
    finish(&mut window, &mut world, &request, refused(ApiOutcome::Unauthorized, 401));

    assert!(save(&mut window, &mut world, "\u{3000}pat-one ").is_none());
    assert_eq!(error_text(&window), "這個 PAT 剛才驗證失敗（401），請貼上另一個 PAT。");

    // 另一把照樣可以送；其他原因失敗的可以重試。
    let request = verify_request(save(&mut window, &mut world, "pat-two"));
    finish(&mut window, &mut world, &request, refused(ApiOutcome::ServerError, 503));
    verify_request(save(&mut window, &mut world, "pat-two"));

    // 重新打開設定頁就能再試。
    let mut reopened = open_with_pat_mode(&world);
    verify_request(save(&mut reopened, &mut world, "pat-one"));
}

/// 驗證不經過引擎的節流器，要自己遵守引擎的停止條件（spec §6.4、§15）。
#[test]
fn 限流或api版本錯誤時不送驗證_未登入照樣可以() {
    const RATE_LIMITED: &str = "目前被 GitHub 限流，無法驗證 PAT，沒有儲存；請稍後再試。";
    const VERSION_ERROR: &str = "GitHub API 版本已經停止支援，無法驗證 PAT，沒有儲存；請更新程式。";
    let blocked = [
        (ConnectionIssue::RATE_LIMITED, Some(RATE_LIMITED)),
        (ConnectionIssue::VERSION_ERROR, Some(VERSION_ERROR)),
        (ConnectionIssue::RATE_LIMITED | ConnectionIssue::VERSION_ERROR, Some(VERSION_ERROR)),
        (ConnectionIssue::UNAUTHORIZED | ConnectionIssue::OFFLINE | ConnectionIssue::SERVER_ERRORS, None),
    ];
    for (issues, message) in blocked {
        let mut world = SettingsWorld::new();
        let mut window = open_with_pat_mode(&world);
        // 視窗還沒套用的快照也算：看的是最新的一份。
        world.latest_snapshot = Some(auth_snapshot(AuthStatus::Unauthorized, TokenSource::None, issues));

        let effect = save(&mut window, &mut world, "pat-one");

        match message {
            Some(message) => {
                assert!(effect.is_none(), "{effect:?}");
                assert_eq!(error_text(&window), message);
            }
            None => drop(verify_request(effect)),
        }
    }
}

#[test]
fn 放不進標頭或存不進認證管理員的pat不送() {
    const FORMAT: &str = "PAT 格式不正確（含空白、換行或非 ASCII 字元），請重新貼上。";
    const TOO_LONG: &str = "PAT 太長，超過 Windows 認證管理員的上限，沒有儲存。";
    let too_long = "x".repeat(LONGEST_PAT + 1);
    let cases = [
        ("pat one", FORMAT),
        ("pat\none", FORMAT),
        ("pat-一", FORMAT),
        ("pat\u{7f}", FORMAT),
        ("\u{200b}pat-one", FORMAT),
        (too_long.as_str(), TOO_LONG),
    ];
    for (pat, message) in cases {
        let mut world = SettingsWorld::new();
        let mut window = open_with_pat_mode(&world);
        assert!(save(&mut window, &mut world, pat).is_none(), "{pat:?}");
        assert_eq!(error_text(&window), message, "{pat:?}");
    }

    let longest = "x".repeat(LONGEST_PAT);
    for pat in ["!", "~", longest.as_str()] {
        let mut world = SettingsWorld::new();
        let mut window = open_with_pat_mode(&world);
        let request = verify_request(save(&mut window, &mut world, pat));
        assert_eq!(request.token.as_str(), pat);
    }
}

#[test]
fn 沒貼上新的pat時沿用存好的() {
    let mut world = SettingsWorld::new();
    world.with(|world| world.stored = Some("pat-old".to_owned()));
    let mut window = open_with_pat_mode(&world);

    assert!(is_close(&save(&mut window, &mut world, "  ")));

    // 只讀、不寫，也不必重新驗證；引擎因為認證方式改變而重新取得 token。
    assert_eq!(call_names(&world), ["read", "save", "post SettingsChanged"]);
}

#[test]
fn 引擎正在用pat時不必讀認證管理員() {
    let mut world = SettingsWorld::new();
    world.settings.auth_mode = AuthMode::Pat;
    world.latest_snapshot = Some(auth_snapshot(AuthStatus::Ok, TokenSource::Pat, ConnectionIssue::NONE));
    let mut window = open(&world);

    assert!(is_close(&save(&mut window, &mut world, "")));

    assert_eq!(call_names(&world), ["save", "post SettingsChanged"]);
}

#[test]
fn 選pat卻沒有可用的pat時擋下來() {
    for stored in [None, Some(""), Some(" \u{3000}")] {
        let mut world = SettingsWorld::new();
        world.with(|world| world.stored = stored.map(str::to_owned));
        let mut window = open_with_pat_mode(&world);

        assert!(save(&mut window, &mut world, "").is_none());

        assert_eq!(error_text(&window), "選擇 PAT 時要先貼上 PAT。");
        assert_eq!(world.take_calls(), ["read"]);
    }
}

#[test]
fn 讀不到認證管理員時說明原因() {
    let cases = [
        ("os", "讀取 Windows 認證管理員失敗：指定的登入工作階段不存在。（錯誤碼 1312）"),
        ("panic", "讀取 Windows 認證管理員失敗：Panic"),
    ];
    for (fault, message) in cases {
        let mut world = SettingsWorld::new();
        world.with(|world| world.credential_faults.set([fault]));
        let mut window = open_with_pat_mode(&world);

        assert!(save(&mut window, &mut world, "").is_none());

        assert_eq!(error_text(&window), message);
        assert_eq!(world.log_contexts(), ["讀取已存的 PAT 失敗"]);
    }
}

#[test]
fn gh_cli模式忽略貼上的pat() {
    let mut world = SettingsWorld::new();
    let mut window = open(&world);

    assert!(is_close(&save(&mut window, &mut world, "pat one")));

    assert_eq!(call_names(&world), ["save", "post SettingsChanged"]);
}

#[test]
fn 清除pat要改回gh_cli才刪_設定檔存好了才刪() {
    let mut world = SettingsWorld::new();
    world.settings.auth_mode = AuthMode::Pat;
    world.with(|world| world.stored = Some("pat-old".to_owned()));
    let mut window = open(&world);
    assert!(window.press(SettingsControl::ClearPat).is_some());
    assert_eq!(window.view().pat_hint, "認證方式改回 gh CLI 後按「儲存」，才會從 Windows 認證管理員刪除已存的 PAT。");

    assert!(save(&mut window, &mut world, "").is_none());
    assert_eq!(error_text(&window), "要刪除已存的 PAT，請先把認證方式改回 gh CLI；或貼上新的 PAT 取代。");
    assert!(world.take_calls().is_empty());

    let effect = window.edit(|draft| draft.auth_mode = AuthMode::GhCli);
    assert!(matches!(effect, Some(SettingsEffect::ClearPatBox)), "{effect:?}");
    assert_eq!(window.view().pat_hint, "按「儲存」後會從 Windows 認證管理員刪除已存的 PAT。");
    assert!(is_close(&save(&mut window, &mut world, "")));
    assert_eq!(call_names(&world), ["save", "delete", "post SettingsChanged"]);
    assert_eq!(world.with(|world| world.stored.clone()), None);
}

#[test]
fn 清除之後又貼上新的pat_以新的為準() {
    let mut world = SettingsWorld::new();
    let mut window = open_with_pat_mode(&world);
    assert!(matches!(window.press(SettingsControl::ClearPat), Some(SettingsEffect::ClearPatBox)));

    // 清空輸入框本身也會觸發一次。
    window.pat_changed(true);
    assert!(window.view().clear_pat_requested);
    window.pat_changed(false);
    assert!(!window.view().clear_pat_requested);

    let request = verify_request(save(&mut window, &mut world, "pat-one"));
    finish(&mut window, &mut world, &request, account());
    assert_eq!(call_names(&world), ["save", "write", "post SettingsChanged"]);
}

#[test]
fn 改回gh_cli時清掉還沒存的pat() {
    let mut window = open(&SettingsWorld::new());

    assert!(window.edit(|draft| draft.auth_mode = AuthMode::GhCli).is_none());
    assert!(window.edit(|draft| draft.auth_mode = AuthMode::Pat).is_none());
    assert!(window.view().is_enabled(SettingsControl::PatBox));
    assert!(window.edit(|draft| draft.include_forks = true).is_none());
    let effect = window.edit(|draft| draft.auth_mode = AuthMode::GhCli);

    assert!(matches!(effect, Some(SettingsEffect::ClearPatBox)), "{effect:?}");
    assert!(!window.view().is_enabled(SettingsControl::PatBox));
}

/// 認證管理員的實作不會把內容寫進錯誤訊息；就算寫了，也不可以出現在畫面、記錄或除錯輸出（spec §13.4）。
#[test]
fn pat不會出現在錯誤說明_記錄與除錯輸出() {
    const PAT: &str = "pat-one";
    let mut world = SettingsWorld::new();
    let mut window = open_with_pat_mode(&world);

    // 驗證時的錯誤夾著 PAT。
    let effect = save(&mut window, &mut world, PAT);
    let printed = format!("{effect:?} {:?} {:?}", PatText::new(PAT.to_owned()), window.view());
    assert!(!printed.contains(PAT), "{printed}");
    assert!(printed.contains("***"));
    let request = verify_request(effect);
    let error = CoreError::Data(format!("bad header {PAT}")).context("驗證失敗");
    finish(&mut window, &mut world, &request, Err(error));
    let mut shown = error_text(&window);

    // 寫入時的錯誤夾著 PAT（`fault("argument")` 的訊息）。
    world.with(|world| world.credential_faults.set(["argument"]));
    let request = verify_request(save(&mut window, &mut world, PAT));
    finish(&mut window, &mut world, &request, account());
    shown.push_str(&error_text(&window));

    assert_eq!(world.log_contexts(), ["驗證 PAT", "儲存 PAT 失敗"]);
    let log = world.log_text();
    assert!(!log.contains(PAT), "{log}");
    assert!(log.contains("ArgumentException"), "{log}");
    assert!(!shown.contains(PAT), "{shown}");
}

/// 認證管理員寫入失敗：設定改回原值，不改變目前的認證方式（spec §15）。
#[test]
fn 存不進認證管理員時不改變認證方式() {
    let mut world = SettingsWorld::new();
    let before = settings_text(&world.settings);
    world.with(|world| world.credential_faults.set(["os"]));
    let mut window = open_with_pat_mode(&world);

    let request = verify_request(save(&mut window, &mut world, "pat-one"));
    let effect = finish(&mut window, &mut world, &request, account());

    assert!(matches!(effect, Some(SettingsEffect::Focus(SettingsControl::PatBox))), "{effect:?}");
    assert_eq!(error_text(&window), "無法存進 Windows 認證管理員：指定的登入工作階段不存在。（錯誤碼 1312）");
    assert_eq!(settings_text(&world.settings), before);
    let calls = world.take_calls();
    assert_eq!(calls.last(), Some(&format!("save {before}")));
    assert!(!calls.iter().any(|call| call.starts_with("post")));
}

// ── 焦點與按鍵 ───────────────────────────────────────────────────────

fn focus_after_failure(
    before: Option<SettingsControl>,
    now: Option<SettingsControl>,
    is_active: bool,
) -> Option<SettingsControl> {
    let mut world = SettingsWorld::new();
    let mut window = open_with_pat_mode(&world);
    let request = verify_request(window.save(&mut world, before, PatText::new("pat-one".to_owned())));
    match window.finish_save(&mut world, request.id, refused(ApiOutcome::Unauthorized, 401), now, is_active) {
        Some(SettingsEffect::Focus(control)) => Some(control),
        None => None,
        other => panic!("{other:?}"),
    }
}

#[test]
fn 沒存成功時把焦點還給原本的欄位_使用者自己移走的不搶() {
    use SettingsControl::{Cancel, LogTailLines, PatBox, Save, TitleClose};

    for before in [PatBox, LogTailLines, Save] {
        assert_eq!(focus_after_failure(Some(before), None, true), Some(before));
        // 有的 UI 套件會把焦點留在停用的元件上。
        assert_eq!(focus_after_failure(Some(before), Some(before), true), Some(before));
    }
    for now in [Cancel, TitleClose] {
        assert_eq!(focus_after_failure(Some(PatBox), Some(now), true), None);
    }
    assert_eq!(focus_after_failure(Some(PatBox), None, false), None);
    assert_eq!(focus_after_failure(None, None, true), None);
}

#[test]
fn 儲存途中預期之外的錯誤也把焦點還回去() {
    let mut world = SettingsWorld::new();
    world.with(|world| world.save_faults.set(["panic"]));
    let mut window = open_with_pat_mode(&world);
    let request = verify_request(save(&mut window, &mut world, "pat-one"));

    let effect = finish(&mut window, &mut world, &request, account());

    assert!(matches!(effect, Some(SettingsEffect::Focus(SettingsControl::PatBox))), "{effect:?}");
    assert_eq!(error_text(&window), UNEXPECTED);
}

#[test]
fn esc等於取消_驗證期間也一樣() {
    let mut world = SettingsWorld::new();
    let mut window = open_with_pat_mode(&world);
    let press = |window: &mut SettingsWindow, key, modifiers| window.key_down(key, modifiers, None);
    let closed = |outcome: &KeyOutcome<SettingsEffect>| outcome.handled && is_close(&outcome.effect);
    assert!(closed(&press(&mut window, Key::Escape, Modifiers::NONE)));
    for (key, modifiers) in [(Key::Escape, Modifiers::SHIFT), (Key::F5, Modifiers::NONE), (Key::F, Modifiers::CONTROL)]
    {
        let outcome = press(&mut window, key, modifiers);
        assert!(!outcome.handled && outcome.effect.is_none(), "{key:?} {modifiers:?}");
    }

    verify_request(save(&mut window, &mut world, "pat-one"));
    assert!(closed(&press(&mut window, Key::Escape, Modifiers::NONE)));
}

#[test]
fn enter按的是焦點所在的按鈕_其他地方是儲存() {
    use SettingsControl::{
        Cancel, CheckConnection, CheckForUpdates, ClearPat, English, LogTailLines, Notices, OpenDataFolder, PatBox,
        ProjectLink, Save, TitleClose,
    };
    /// 按下的是哪一顆。
    fn pressed(window: &mut SettingsWindow, focused: Option<SettingsControl>) -> Option<SettingsControl> {
        let outcome = window.key_down(Key::Enter, Modifiers::NONE, focused);
        assert_eq!(outcome.handled, outcome.effect.is_some());
        Some(match outcome.effect? {
            SettingsEffect::Close => Cancel,
            SettingsEffect::Save => Save,
            SettingsEffect::CheckConnection(_) => CheckConnection,
            SettingsEffect::ClearPatBox => ClearPat,
            SettingsEffect::OpenDataFolder => OpenDataFolder,
            SettingsEffect::OpenLink(_) => ProjectLink,
            SettingsEffect::ShowNotices(_) => Notices,
            other => panic!("{other:?}"),
        })
    }
    let mut world = SettingsWorld::new();
    let mut window = open_with_pat_mode(&world);

    for button in [CheckConnection, ClearPat, OpenDataFolder, ProjectLink, Notices, Cancel, Save] {
        assert_eq!(pressed(&mut window, Some(button)), Some(button));
    }
    assert_eq!(pressed(&mut window, Some(TitleClose)), Some(Cancel));
    // 已經在檢查：按鈕停用，不會變成按下「儲存」。
    assert_eq!(pressed(&mut window, Some(CheckConnection)), None);
    for other in [None, Some(PatBox), Some(LogTailLines), Some(CheckForUpdates), Some(English)] {
        assert_eq!(pressed(&mut window, other), Some(Save));
    }

    verify_request(save(&mut window, &mut world, "pat-one"));
    assert_eq!(pressed(&mut window, None), None);
    assert_eq!(pressed(&mut window, Some(Cancel)), Some(Cancel));
}

/// 選項、核取方塊與輸入框不是按鈕，改變用 `edit`。
#[test]
fn 按下只對按鈕與連結有作用() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    let before = window.view();

    for control in SettingsControl::TAB_ORDER {
        let is_button =
            ["TitleClose", "CheckConnection", "ClearPat", "OpenDataFolder", "ProjectLink", "Notices", "Cancel", "Save"]
                .contains(&format!("{control:?}").as_str());
        assert_eq!(window.press(control).is_some(), is_button, "{control:?}");
    }
    assert_eq!(window.view().draft, before.draft);
}

// ── 關閉 ───────────────────────────────────────────────────────────

#[test]
fn 取消時一切維持原樣() {
    let world = SettingsWorld::new();
    let before = world.settings.clone();
    let mut window = open(&world);
    edit(&mut window, |draft| {
        draft.include_forks = true;
        draft.run_at_startup = true;
    });
    assert!(matches!(window.press(SettingsControl::ClearPat), Some(SettingsEffect::ClearPatBox)));

    assert!(!window.close());

    assert_eq!(world.settings.clone(), before);
    assert!(world.take_calls().is_empty());
}

#[test]
fn 關閉時取消進行中的驗證與檢查() {
    let mut world = SettingsWorld::new();
    let mut window = open_with_pat_mode(&world);
    let check = check_request(window.press(SettingsControl::CheckConnection));
    let verify = verify_request(save(&mut window, &mut world, "pat-one"));
    assert!(!check.cancel.is_cancelled() && !verify.cancel.is_cancelled());

    assert!(!window.close());

    assert!(check.cancel.is_cancelled() && verify.cancel.is_cancelled());
    assert!(world.take_calls().is_empty());
}

/// 關掉又重新打開設定頁：上一頁遲來的結果不能被當成這一頁的。
#[test]
fn 上一頁遲來的結果不影響這一頁() {
    let mut world = SettingsWorld::new();
    let mut closed = open_with_pat_mode(&world);
    let old_check = check_request(closed.press(SettingsControl::CheckConnection));
    let old_verify = verify_request(save(&mut closed, &mut world, "pat-old"));
    drop(closed);

    let mut window = open_with_pat_mode(&world);
    let check = check_request(window.press(SettingsControl::CheckConnection));
    let verify = verify_request(save(&mut window, &mut world, "pat-new"));
    assert!(finish(&mut window, &mut world, &old_verify, account()).is_none());
    window.finish_check_connection(&world, old_check.id, Err(CoreError::Cancelled));

    let view = window.view();
    assert_eq!((view.can_save, view.can_check_connection), (false, false));
    assert_eq!(view.connection_text, "正在檢查連線…");
    assert!(world.take_calls().is_empty());

    assert!(is_close(&finish(&mut window, &mut world, &verify, account())));
    window.finish_check_connection(&world, check.id, Err(CoreError::Cancelled));
    assert!(window.view().can_check_connection);
    assert_eq!(world.with(|world| world.stored.clone()).as_deref(), Some("pat-new"));
}

// ── 檢查連線與其他動作 ─────────────────────────────────────────────────

fn checked(login: Option<&str>, scopes_note: Option<&str>) -> Result<ConnectionCheckResult> {
    Ok(ConnectionCheckResult {
        ok: login.is_some(),
        login: login.map(str::to_owned),
        visible_repos: 3,
        private_repos: 1,
        scopes_note: scopes_note.map(str::to_owned),
        message: "看得到 3 個 repo（其中私有 1 個）".to_owned(),
    })
}

#[test]
fn 檢查連線的結果與scopes判讀() {
    let mut world = SettingsWorld::new();
    world.latest_snapshot = Some(auth_snapshot(AuthStatus::Ok, TokenSource::GhStored, ConnectionIssue::NONE));
    let mut window = open(&world);

    let request = check_request(window.press(SettingsControl::CheckConnection));
    assert!(window.press(SettingsControl::CheckConnection).is_none());
    assert_eq!(window.view().connection_text, "正在檢查連線…");
    window.finish_check_connection(&world, request.id, checked(Some("carol"), None));
    let view = window.view();
    assert_eq!(view.connection_text, "看得到 3 個 repo（其中私有 1 個）");
    assert_eq!(view.scopes_text, "X-OAuth-Scopes 判讀：沒有需要提示的問題");
    assert_eq!(view.account_text, "carol");

    let request = check_request(window.press(SettingsControl::CheckConnection));
    assert_eq!(window.view().scopes_text, "");
    window.finish_check_connection(&world, request.id, checked(Some("carol"), Some("可能看不到私有 repo")));
    assert_eq!(window.view().scopes_text, "X-OAuth-Scopes 判讀：可能看不到私有 repo");

    // E1 沒有成功：只有原因，沒有判讀。
    let request = check_request(window.press(SettingsControl::CheckConnection));
    window.finish_check_connection(&world, request.id, checked(None, Some("不會顯示")));
    assert_eq!(window.view().scopes_text, "");
    assert_eq!(window.view().account_text, "carol");
}

#[test]
fn 檢查連線被取消時清空_出錯時寫記錄() {
    for (error, message, logged) in [
        (CoreError::Cancelled, "", false),
        (CoreError::Disposed, "", false),
        (CoreError::Panic("x".to_owned()), UNEXPECTED, true),
    ] {
        let world = SettingsWorld::new();
        let mut window = open(&world);
        let request = check_request(window.press(SettingsControl::CheckConnection));

        window.finish_check_connection(&world, request.id, Err(error));

        let view = window.view();
        assert_eq!((view.connection_text.as_str(), view.can_check_connection), (message, true));
        assert_eq!(world.log_contexts() == ["檢查連線"], logged);
    }
}

#[test]
fn 專案連結是允許開啟的網址_開不起來時顯示錯誤() {
    let world = SettingsWorld::new();
    let mut window = open(&world);

    let effect = window.press(SettingsControl::ProjectLink);
    let Some(SettingsEffect::OpenLink(uri)) = effect else { panic!("{effect:?}") };
    assert!(web_links::is_allowed(&uri));
    assert_eq!(uri.to_string(), SettingsControl::ProjectLink.label());

    window.finish_open_link(&world, Ok(()));
    assert_eq!(error_text(&window), "");
    let missing = CoreError::Os { code: 1155, message: "沒有預設瀏覽器".to_owned() };
    window.finish_open_link(&world, Err(missing));
    assert_eq!(error_text(&window), "無法開啟瀏覽器，詳細內容已記錄到 error.log。");
    assert_eq!(world.log_contexts(), ["開啟連結失敗"]);
}

#[test]
fn 開不了資料夾或授權對話框時顯示錯誤_下次儲存時清掉() {
    let mut world = SettingsWorld::new();
    let mut window = open(&world);

    assert!(matches!(window.press(SettingsControl::OpenDataFolder), Some(SettingsEffect::OpenDataFolder)));
    window.finish_open_data_folder(&world, Ok(()));
    assert_eq!(error_text(&window), "");
    window.finish_open_data_folder(&world, Err(CoreError::Os { code: 5, message: "存取被拒".to_owned() }));
    assert_eq!(error_text(&window), "無法開啟資料夾，詳細內容已記錄到 error.log。");
    assert_eq!(world.log_contexts(), ["開啟資料夾失敗"]);

    assert!(matches!(window.press(SettingsControl::Notices), Some(SettingsEffect::ShowNotices(_))));
    window.finish_show_notices(&world, Ok(()));
    window.finish_show_notices(&world, Err(CoreError::InvalidOperation("x".to_owned())));
    assert_eq!(error_text(&window), "無法顯示授權與第三方聲明，詳細內容已記錄到 error.log。");
    assert_eq!(world.with(|world| world.reported.clone()), ["顯示授權與第三方聲明: InvalidOperationException"]);

    assert!(is_close(&save(&mut window, &mut world, "")));
    assert_eq!(error_text(&window), "");
}

/// 焦點與文字都從 XAML 讀出來比：順序、種類、名稱，以及不是繫結的文字（`{l:T 名稱}` 或直接寫的字）。
#[test]
fn tab順序與元件的文字同csharp版的xaml() {
    use SettingsControl as C;
    let expected = [
        ("Button", None, C::TitleClose),
        ("RadioButton", Some("GhCliRadio"), C::GhCli),
        ("RadioButton", Some("PatRadio"), C::Pat),
        ("Button", Some("CheckConnectionButton"), C::CheckConnection),
        ("PasswordBox", Some("PatBox"), C::PatBox),
        ("Button", Some("ClearPatButton"), C::ClearPat),
        ("CheckBox", Some("IgnoreEnvBox"), C::IgnoreGhTokenEnv),
        ("CheckBox", Some("IncludeForksBox"), C::IncludeForks),
        ("CheckBox", Some("IncludeCollaboratorsBox"), C::IncludeCollaboratorRepos),
        ("CheckBox", Some("NotifyFailureBox"), C::NotifyTrackedFailure),
        ("CheckBox", Some("NotifySuccessBox"), C::NotifyMyRunSuccess),
        ("CheckBox", Some("NotifyWatchedBox"), C::NotifyWatchedRunDone),
        ("TextBox", Some("FailureSecondsBox"), C::FailureToastSeconds),
        ("TextBox", Some("SuccessSecondsBox"), C::SuccessToastSeconds),
        ("TextBox", Some("LogLinesBox"), C::LogTailLines),
        ("CheckBox", Some("AllowWriteActionsBox"), C::AllowWriteActions),
        ("CheckBox", Some("RunAtStartupBox"), C::RunAtStartup),
        ("CheckBox", Some("MinimizeToTrayBox"), C::MinimizeToTray),
        ("CheckBox", Some("AlwaysOnTopBox"), C::AlwaysOnTop),
        ("CheckBox", Some("CheckForUpdatesBox"), C::CheckForUpdates),
        ("RadioButton", Some("EnglishRadio"), C::English),
        ("RadioButton", Some("TraditionalChineseRadio"), C::TraditionalChinese),
        ("Button", Some("OpenFolderButton"), C::OpenDataFolder),
        ("Hyperlink", None, C::ProjectLink),
        ("Hyperlink", None, C::Notices),
        ("Button", Some("CancelButton"), C::Cancel),
        ("Button", Some("SaveButton"), C::Save),
    ];

    let tags = tags_in_xaml();
    let focusable = tags.iter().filter(|tag| {
        ["Button", "RadioButton", "CheckBox", "TextBox", "PasswordBox", "Hyperlink"].contains(&tag.kind.as_str())
    });
    let mut compared = 0;
    let mut found = Vec::new();
    for (tag, (_, _, control)) in focusable.zip(&expected) {
        // 核取方塊的內容可能是另一個元素，那時文字在報讀名稱裡。
        if let Some(text) = tag.text("Content").or_else(|| tag.text("AutomationProperties.Name")) {
            assert_eq!(control.label(), text, "{control:?}");
            compared += 1;
        }
        found.push((tag.kind.clone(), tag.attribute("x:Name")));
    }
    let names: Vec<_> = expected.iter().map(|(kind, name, _)| ((*kind).to_owned(), name.map(str::to_owned))).collect();
    assert_eq!(found, names);
    assert_eq!(SettingsControl::TAB_ORDER, expected.map(|(_, _, control)| control));
    // 其他的是繫結：三個數字欄位、檢查新版本、兩個連結，由 `settings_and_repos` 比對。
    assert_eq!(compared, expected.len() - 6);
}

#[test]
fn 卡片的標題與順序同csharp版的xaml() {
    let titles: Vec<String> = tags_in_xaml()
        .iter()
        .filter(|tag| tag.kind == "TextBlock" && tag.attributes.contains("Style.Text.Muted}"))
        // 同樣的樣式、會換行的是說明，不是標題。
        .filter(|tag| tag.attribute("TextWrapping").is_none())
        .filter_map(|tag| tag.text("Text"))
        .collect();

    assert_eq!(titles, SettingsSection::ALL.map(SettingsSection::title));
}

struct Tag {
    kind: String,
    attributes: String,
}

/// 設定頁 XAML 的每一個開始標籤，依文件順序（也就是 Tab 的順序）。
fn tags_in_xaml() -> Vec<Tag> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../src/IsItGreenYet.App/Views/SettingsWindow.xaml");
    let xaml = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let tag = |text: &str| {
        let (kind, attributes) = text.split_once(char::is_whitespace)?;
        let attributes = attributes.split('>').next().unwrap_or_default();
        Some(Tag { kind: kind.to_owned(), attributes: attributes.to_owned() })
    };
    xaml.split('<').filter_map(tag).collect()
}

impl Tag {
    fn attribute(&self, name: &str) -> Option<String> {
        let (_, rest) = self.attributes.split_once(&format!("{name}=\""))?;
        rest.split_once('"').map(|(value, _)| value.to_owned())
    }

    /// 屬性寫的字（`{l:T 名稱}` 換成目前語言的文字）；沒有這個屬性或是繫結時是 `None`。
    fn text(&self, name: &str) -> Option<String> {
        let value = self.attribute(name)?;
        let Some(key) = value.strip_prefix("{l:T ").and_then(|rest| rest.strip_suffix('}')) else {
            return (!value.starts_with('{')).then_some(value);
        };
        let entries = localization::of(localization::current()).entries();
        let (_, text) = entries.into_iter().find(|(name, _)| *name == key).unwrap_or_else(|| panic!("no text {key}"));
        Some(text.to_owned())
    }
}
