use iigy_core::engine::engine_text as text;
use iigy_core::engine::{PollTarget, TargetKind};
use iigy_core::github::WriteAction;
use iigy_core::localization::AppLanguage;
use iigy_core::time::TimeSpan;
use serde_json::Value;

use super::{assert_no_differences, lines};

#[test]
fn 引擎的文字和csharp版相同() {
    let mut differences = Vec::new();
    for line in lines("engine_text") {
        let language = if line["english"] == true { AppLanguage::English } else { AppLanguage::TraditionalChinese };
        let actual = call(line["function"].as_str().unwrap(), line["args"].as_array().unwrap(), language);
        if line["text"] != actual {
            differences.push(format!("{line}: got {actual}"));
        }
    }
    assert_no_differences(&differences);
}

fn call(function: &str, args: &[Value], language: AppLanguage) -> String {
    let word = |index: usize| args[index].as_str();
    let number = |index: usize| args[index].as_i64().unwrap() as i32;
    match function {
        "offline" => text::offline(word(0), language),
        "serverErrors" => text::server_errors(word(0), language),
        "primaryLimit" => text::primary_limit(word(0).unwrap(), language),
        "jobHeader" => text::job_header(word(0).unwrap(), word(1).unwrap(), language),
        "needs" => text::forbidden(true, word(0), word(1), Some("不看"), language),
        "denied" => text::forbidden(false, Some("不看"), Some("不看"), word(0), language),
        "staleRepos" => text::stale_repos(number(0), language),
        "logUnavailable" => text::log_unavailable(number(0), language),
        "jobsUnavailable" => text::jobs_unavailable(number(0), language),
        "connectionFailed" => text::connection_failed(number(0), language),
        "reposUnavailable" => text::repos_unavailable(number(0), language),
        "secondary" => {
            text::secondary_limit_without_retry_after(number(0), args[1] == true, word(2).unwrap(), language)
        }
        "copied" => text::copied(number(0), number(1), language),
        "visibleRepos" => text::visible_repos(number(0), number(1), language),
        "fixed" => fixed(language),
        "capped" => text::rate_limit_wait_capped_log(TimeSpan::from_ticks(args[0].as_i64().unwrap()), "primary {0}"),
        "target" => {
            let target = PollTarget {
                kind: TargetKind::ALL[number(0) as usize],
                repo_id: args[1].as_i64(),
                item_id: Some(5),
                sha: Some("abc".into()),
            };
            text::target_error_log(&target, "ServerError", number(2), word(3))
        }
        "write" => text::write_error_log(WriteAction::ALL[number(0) as usize], "o/r", number(1), word(2)),
        "badTag" => text::update_check_bad_tag_log(word(0)),
        "badUrl" => text::update_check_bad_url_log(word(0), word(1)),
        "misc" => [
            text::update_check_failed_log("ParseError", 200),
            text::update_check_failed_log("NetworkError", 0),
            text::update_check_bad_current_log("v?"),
            text::database_discarded_log(4096, 3),
        ]
        .join("|"),
        other => panic!("unknown function {other}"),
    }
}

/// 沒有參數、或參數只是一個時間的文字。
fn fixed(language: AppLanguage) -> String {
    [
        text::unauthorized(language),
        text::unauthorized_from_environment(language),
        text::version_error(language),
        text::deprecated(language),
        text::unexpected_error(language),
        text::tray_unauthorized(language),
        text::tray_offline(language),
        text::tray_server_errors(language),
        text::tray_version_error(language),
        text::problem_separator(language),
        text::actions_not_found(language),
        text::pull_requests_unavailable(language),
        text::no_failed_jobs(language),
        text::not_logged_in(language),
        text::repo_unknown(language),
        text::scopes_without_repo(language),
        &text::secondary_limit_with_retry_after("10:31", language),
        &text::forbidden_burst("10:31", language),
        &text::tray_rate_limited("10:31", language),
        &text::paused("10:31", language),
        &text::forbidden_burst_log(),
        text::SEPARATOR,
    ]
    .join("|")
}
