use iigy_core::localization::AppLanguage;
use iigy_core::models::{AppSettings, AuthMode, FilterPreferences, RefreshMode, WindowPlacement};
use iigy_core::settings::to_json;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use serde_json::Value;

use super::{assert_same, lines};

#[test]
fn 寫出的設定檔和csharp版逐位元組相同() {
    let differences: Vec<String> = lines("settings_write")
        .iter()
        .filter_map(|line| {
            let actual = to_json(&settings(&line["input"]).normalized());
            let expected = line["json"].as_str().expect("json");
            (actual != expected).then(|| format!("{actual}\n!=\n{expected}"))
        })
        .collect();

    assert_same("settings_write", &differences);
}

fn settings(input: &Value) -> AppSettings {
    let flag = |index: usize| input["flags"][index].as_bool().expect("flag");
    let number = |index: usize| i32::try_from(input["numbers"][index].as_i64().expect("number")).expect("number");
    let bits = |index: usize| {
        input["window"][index].as_str().map(|hex| f64::from_bits(u64::from_str_radix(hex, 16).expect("bits")))
    };
    let texts = |index: usize| {
        let list = input["filters"][index].as_array().expect("filters");
        list.iter().map(|text| text.as_str().expect("text").to_owned()).collect::<Vec<_>>()
    };
    AppSettings {
        auth_mode: match input["authMode"].as_str() {
            Some("GhCli") => AuthMode::GhCli,
            Some("Pat") => AuthMode::Pat,
            other => panic!("{other:?}"),
        },
        ignore_gh_token_env: flag(0),
        include_forks: flag(1),
        include_collaborator_repos: flag(2),
        refresh_mode: refresh_mode(&input["refreshMode"]),
        previous_refresh_mode: refresh_mode(&input["previousRefreshMode"]),
        notify_tracked_failure: flag(3),
        notify_my_run_success: flag(4),
        notify_watched_run_done: flag(5),
        failure_toast_seconds: number(0),
        success_toast_seconds: number(1),
        log_tail_lines: number(2),
        always_on_top: flag(6),
        run_at_startup: flag(7),
        minimize_to_tray: flag(8),
        allow_write_actions: flag(9),
        check_for_updates: flag(10),
        last_update_check_utc: input["lastCheckTicks"].as_i64().map(|ticks| {
            let offset = input["lastCheckOffset"].as_f64().expect("offset");
            DateTimeOffset::from_utc_ticks(ticks).to_offset(TimeSpan::from_mins(offset as i64))
        }),
        last_notified_version: input["version"].as_str().map(str::to_owned),
        language: match input["language"].as_str() {
            Some("TraditionalChinese") => AppLanguage::TraditionalChinese,
            Some("English") => AppLanguage::English,
            other => panic!("{other:?}"),
        },
        window: WindowPlacement {
            left: bits(0),
            top: bits(1),
            width: bits(2).expect("width"),
            height: bits(3).expect("height"),
            maximized: flag(11),
        },
        filters: FilterPreferences {
            repos: texts(0),
            workflows: texts(1),
            events: texts(2),
            statuses: texts(3),
            branches: texts(4),
            actors: texts(5),
            attention_only: flag(12),
        },
    }
}

fn refresh_mode(value: &Value) -> RefreshMode {
    match value.as_str() {
        Some("Auto") => RefreshMode::Auto,
        Some("Seconds30") => RefreshMode::Seconds30,
        Some("Minute1") => RefreshMode::Minute1,
        Some("Minutes5") => RefreshMode::Minutes5,
        Some("Paused") => RefreshMode::Paused,
        other => panic!("{other:?}"),
    }
}
