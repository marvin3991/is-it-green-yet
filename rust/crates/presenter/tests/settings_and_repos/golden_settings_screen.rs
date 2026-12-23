use std::sync::Arc;

use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::engine::{ConnectionCheckResult, MonitorSnapshot};
use iigy_core::github::{ApiOutcome, ApiResult};
use iigy_core::localization::AppLanguage;
use iigy_core::models::{AccountInfo, AppSettings, AuthMode, ConnectionIssue, RefreshMode};
use iigy_core::{CoreError, Result};
use iigy_presenter::settings_view_model::{
    CheckConnectionRequest, PatText, SaveStart, SettingsControl, SettingsDraft, SettingsView, SettingsViewModel,
    VerifyTokenRequest,
};
use serde_json::{Value, json};

use super::settings_world::{LONG_NAMES, SettingsWorld, auth_snapshot, fault, settings_text, shorten};
use super::{Language, Properties, differences, flag, lines, list, merge, text};

/// 固定種子的 260 組操作裡的一部分；每一步比對所有屬性、對外部資源的每一次呼叫與回傳值，最後比對設定與 error.log 的標題。
#[test]
fn 設定頁的每一步和csharp版相同() {
    let language = Language::exclusive();
    for (number, line) in lines("settings_screen").iter().enumerate() {
        run(number, line, &language);
    }
}

fn run(number: usize, line: &Value, language: &Language) {
    let start = &line["start"];
    language.switch(&start["language"]);
    let mut world = SettingsWorld::new();
    world.settings = parse_settings(text(&start["settings"]));
    world.with(|world| {
        world.startup_enabled = flag(&start["startup"]);
        world.startup_legacy = flag(&start["legacy"]);
        world.account = maybe(&start["account"]);
        world.stored = maybe(&start["stored"]);
    });
    if !start["snapshot"].is_null() {
        world.latest_snapshot = Some(read_snapshot(&start["snapshot"]));
    }

    let mut screen = Screen {
        model: SettingsViewModel::new(&world),
        world,
        lifetime: CancellationToken::new(),
        verify: None,
        check: None,
    };
    let mut expected = Properties::new();
    for (index, step) in list(&line["steps"]).iter().enumerate() {
        let op = &step["op"];
        let result = screen.apply(op, language);

        let place = format!("第 {number} 組第 {index} 步 {op}");
        assert_eq!(result.map_or(Value::Null, Value::from), step["result"], "{place}");
        assert_eq!(json!(screen.world.take_calls()), step["calls"], "{place}");
        merge(&mut expected, &step["set"]);
        let differences = differences(&expected, &properties(&screen.model.view()));
        assert!(differences.is_empty(), "{place}\n{}", differences.join("\n"));
    }
    assert_eq!(json!(screen.world.log_contexts()), line["contexts"], "第 {number} 組");
    assert_eq!(settings_text(&screen.world.settings), line["settings"], "第 {number} 組");
}

struct Screen {
    model: SettingsViewModel,
    world: SettingsWorld,
    lifetime: CancellationToken,
    verify: Option<VerifyTokenRequest>,
    check: Option<CheckConnectionRequest>,
}

impl Screen {
    /// 回傳儲存的結果；其他操作沒有。
    fn apply(&mut self, op: &Value, language: &Language) -> Option<&'static str> {
        let cancel = Cancel::from(self.lifetime.clone());
        match text(&op["op"]) {
            "open" => {}
            "edit" => edit(self.model.draft_mut(), op),
            "auth" => {
                self.model.draft_mut().auth_mode = if flag(&op["pat"]) { AuthMode::Pat } else { AuthMode::GhCli };
            }
            "snapshot" => {
                let snapshot = read_snapshot(op);
                self.world.latest_snapshot = Some(snapshot.clone());
                self.model.apply_snapshot(&self.world, &snapshot);
            }
            "clear" => self.model.request_clear_pat(),
            "keep" => self.model.cancel_clear_pat(),
            "faults" => self.world.with(|world| {
                let names = |name: &str| list(&op[name]).iter().map(|fault| text(fault).to_owned()).collect::<Vec<_>>();
                world.save_faults.set(names("save"));
                world.startup_faults.set(names("startup"));
                world.credential_faults.set(names("credential"));
            }),
            "outside" => {
                self.world.settings = parse_settings(text(&op["settings"]));
                self.world.with(|world| {
                    world.startup_enabled = flag(&op["startup"]);
                    world.startup_legacy = flag(&op["legacy"]);
                    world.account = maybe(&op["account"]);
                    world.account_fault = text(&op["accountFault"]).to_owned();
                });
            }
            // 換語言之後不必呼叫任何方法：重讀一次就是新的語言。
            "language" => language.switch(&op["language"]),
            "check" => self.check = self.model.begin_check_connection(&cancel),
            "checked" => {
                let id = self.check.take().expect("a running check").id;
                self.model.finish_check_connection(&self.world, id, check_result(op));
            }
            "cancel" => self.lifetime.cancel(),
            "link" => self.model.report_link_failed(&self.world, &CoreError::InvalidOperation("x".to_owned())),
            "save" => {
                let pat = PatText::new(expand(text(&op["pat"])));
                return Some(match self.model.begin_save(&mut self.world, pat, &cancel) {
                    Ok(SaveStart::Verify(request)) => {
                        let call = format!("verify {}", shorten(request.token.as_str()));
                        self.world.with(|world| world.calls.push(call));
                        self.verify = Some(request);
                        "pending"
                    }
                    Ok(SaveStart::Saved) => "saved",
                    Ok(SaveStart::NotSaved) => "not saved",
                    Err(error) => error.type_name(),
                });
            }
            "verified" => {
                let id = self.verify.take().expect("a running verification").id;
                return Some(match self.model.finish_save(&mut self.world, id, verify_result(op)) {
                    Ok(true) => "saved",
                    Ok(false) => "not saved",
                    Err(error) => error.type_name(),
                });
            }
            other => panic!("{other}"),
        }
        None
    }
}

fn expand(pat: &str) -> String {
    LONG_NAMES.iter().fold(pat.to_owned(), |text, (name, length)| text.replace(name, &"x".repeat(*length)))
}

fn maybe(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn edit(draft: &mut SettingsDraft, op: &Value) {
    let on = flag(&op["flag"]);
    let number = text(&op["number"]).to_owned();
    match op["field"].as_i64().expect("field") {
        0 => draft.ignore_gh_token_env = on,
        1 => draft.include_forks = on,
        2 => draft.include_collaborator_repos = on,
        3 => draft.notify_tracked_failure = on,
        4 => draft.notify_my_run_success = on,
        5 => draft.notify_watched_run_done = on,
        6 => draft.allow_write_actions = on,
        7 => draft.always_on_top = on,
        8 => draft.run_at_startup = on,
        9 => draft.minimize_to_tray = on,
        10 => draft.check_for_updates = on,
        11 => draft.language = if on { AppLanguage::English } else { AppLanguage::TraditionalChinese },
        12 => draft.failure_toast_seconds = number,
        13 => draft.success_toast_seconds = number,
        14 => draft.log_tail_lines = number,
        other => panic!("{other}"),
    }
}

fn read_snapshot(op: &Value) -> Arc<MonitorSnapshot> {
    let auth = match text(&op["auth"]) {
        "Unknown" => AuthStatus::Unknown,
        "Ok" => AuthStatus::Ok,
        "Unauthorized" => AuthStatus::Unauthorized,
        other => panic!("{other}"),
    };
    let source = match text(&op["source"]) {
        "None" => TokenSource::None,
        "GhStored" => TokenSource::GhStored,
        "GhEnvironment" => TokenSource::GhEnvironment,
        "Pat" => TokenSource::Pat,
        other => panic!("{other}"),
    };
    let issues = ConnectionIssue(op["issues"].as_u64().expect("issues") as u32);
    auth_snapshot(auth, source, issues)
}

fn check_result(op: &Value) -> Result<ConnectionCheckResult> {
    let name = text(&op["fault"]);
    if !name.is_empty() {
        return Err(fault(name));
    }
    let login = maybe(&op["login"]);
    Ok(ConnectionCheckResult {
        ok: login.is_some(),
        login,
        visible_repos: 3,
        private_repos: 1,
        scopes_note: maybe(&op["note"]),
        message: text(&op["message"]).to_owned(),
    })
}

fn verify_result(op: &Value) -> Result<ApiResult<AccountInfo>> {
    let outcome = match text(&op["outcome"]) {
        "Ok" | "OkWithoutValue" => ApiOutcome::Ok,
        "Unauthorized" => ApiOutcome::Unauthorized,
        "RateLimited" => ApiOutcome::RateLimited,
        "Forbidden" => ApiOutcome::Forbidden,
        "ServerError" => ApiOutcome::ServerError,
        "NetworkError" => ApiOutcome::NetworkError,
        name => return Err(fault(name)),
    };
    let value = (text(&op["outcome"]) == "Ok").then(|| AccountInfo { user_id: 1, login: "alice".to_owned() });
    Ok(ApiResult { value, status_code: op["status"].as_i64().expect("status") as i32, ..ApiResult::of(outcome) })
}

fn parse_settings(written: &str) -> AppSettings {
    let parts: Vec<&str> = written.split(',').collect();
    let [auth_mode, language, refresh_mode, flags, failure, success, log_tail_lines] = parts[..] else {
        panic!("{written}")
    };
    let on = |index: usize| flags.as_bytes()[index] == b'1';
    let number = |text: &str| text.parse().expect("number");
    AppSettings {
        auth_mode: if auth_mode == "Pat" { AuthMode::Pat } else { AuthMode::GhCli },
        language: if language == "English" { AppLanguage::English } else { AppLanguage::TraditionalChinese },
        refresh_mode: match refresh_mode {
            "Auto" => RefreshMode::Auto,
            "Seconds30" => RefreshMode::Seconds30,
            "Minute1" => RefreshMode::Minute1,
            "Minutes5" => RefreshMode::Minutes5,
            "Paused" => RefreshMode::Paused,
            other => panic!("{other}"),
        },
        ignore_gh_token_env: on(0),
        include_forks: on(1),
        include_collaborator_repos: on(2),
        notify_tracked_failure: on(3),
        notify_my_run_success: on(4),
        notify_watched_run_done: on(5),
        allow_write_actions: on(6),
        always_on_top: on(7),
        run_at_startup: on(8),
        minimize_to_tray: on(9),
        check_for_updates: on(10),
        failure_toast_seconds: number(failure),
        success_toast_seconds: number(success),
        log_tail_lines: number(log_tail_lines),
        ..AppSettings::default()
    }
}

/// C# 的 ViewModel 的每一個公開屬性。
fn properties(view: &SettingsView) -> Properties {
    let draft = &view.draft;
    let values = json!({
        "IsGhCliMode": draft.auth_mode == AuthMode::GhCli,
        "IsPatMode": draft.auth_mode == AuthMode::Pat,
        "IgnoreGhTokenEnv": draft.ignore_gh_token_env,
        "IncludeForks": draft.include_forks,
        "IncludeCollaboratorRepos": draft.include_collaborator_repos,
        "NotifyTrackedFailure": draft.notify_tracked_failure,
        "NotifyMyRunSuccess": draft.notify_my_run_success,
        "NotifyWatchedRunDone": draft.notify_watched_run_done,
        "FailureToastSecondsText": draft.failure_toast_seconds,
        "SuccessToastSecondsText": draft.success_toast_seconds,
        "LogTailLinesText": draft.log_tail_lines,
        "AllowWriteActions": draft.allow_write_actions,
        "AlwaysOnTop": draft.always_on_top,
        "RunAtStartup": draft.run_at_startup,
        "MinimizeToTray": draft.minimize_to_tray,
        "IsEnglish": draft.language == AppLanguage::English,
        "IsTraditionalChinese": draft.language == AppLanguage::TraditionalChinese,
        "CheckForUpdates": draft.check_for_updates,
        "AccountText": view.account_text,
        "TokenSourceText": view.token_source_text,
        "IsChecking": !view.can_check_connection,
        "CanCheckConnection": view.can_check_connection,
        "ConnectionText": view.connection_text,
        "HasConnectionText": !view.connection_text.is_empty(),
        "ScopesText": view.scopes_text,
        "HasScopesText": !view.scopes_text.is_empty(),
        "ClearPatRequested": view.clear_pat_requested,
        "PatHint": view.pat_hint,
        "FailureToastLabel": SettingsControl::FailureToastSeconds.label(),
        "SuccessToastLabel": SettingsControl::SuccessToastSeconds.label(),
        "LogTailLinesLabel": SettingsControl::LogTailLines.label(),
        "CheckForUpdatesLabel": SettingsControl::CheckForUpdates.label(),
        "ProjectRepoText": SettingsControl::ProjectLink.label(),
        "VersionLabel": view.version_label,
        "IsBusy": !view.can_save,
        "CanSave": view.can_save,
        "CanEdit": view.can_edit,
        "StatusText": view.status_text,
        "HasStatusText": !view.status_text.is_empty(),
        "ErrorText": view.error_text,
        "HasError": !view.error_text.is_empty(),
    });
    let Value::Object(values) = values else { unreachable!() };
    values.into_iter().collect()
}
