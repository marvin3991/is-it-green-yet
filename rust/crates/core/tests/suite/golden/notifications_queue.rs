use std::sync::Arc;

use iigy_core::localization::AppLanguage;
use iigy_core::models::RunInfo;
use iigy_core::notifications::{NotificationKind, NotificationQueue, PlannedNotification, ToastContent, UpdateNotice};
use iigy_core::time::TimeSpan;
use iigy_core::tracking::map_run_in;
use iigy_core::uri::Uri;
use iigy_test_support::ManualClock;
use serde_json::{Value, json};

use super::logic_samples::{compare, flag, int, list, maybe_owned, now, run, small, span, text};

const FAILURE_DURATION: TimeSpan = TimeSpan::from_secs(30);
const SUCCESS_DURATION: TimeSpan = TimeSpan::from_secs(7);

/// C# 版送出之前先等這麼久。
const WAIT: TimeSpan = TimeSpan::from_secs(2);

fn read_item(value: &Value) -> PlannedNotification {
    let [id, number, attempt, status, conclusion, workflow, path, title, branch, actor, url, repo] = list(value) else {
        panic!("item: {value}")
    };
    let run = RunInfo {
        id: int(id),
        run_number: small(number),
        run_attempt: small(attempt),
        status: maybe_owned(status),
        conclusion: maybe_owned(conclusion),
        workflow_name: maybe_owned(workflow),
        path: text(path).into(),
        display_title: text(title).into(),
        head_branch: maybe_owned(branch),
        actor_login: maybe_owned(actor),
        html_url: text(url).into(),
        ..run()
    };
    PlannedNotification {
        state: map_run_in(&run, AppLanguage::English),
        run: Arc::new(run),
        repo_full_name: text(repo).into(),
        kind: NotificationKind::TrackedFailure,
    }
}

fn read_notice(version: &str) -> UpdateNotice {
    let url = Uri::parse(&format!("https://github.com/o/r/releases/tag/v{version}")).unwrap();
    UpdateNotice { version: version.into(), url }
}

fn write(toast: Option<ToastContent>) -> Value {
    let url = |uri: &Option<Uri>| json!(uri.as_ref().map(Uri::to_string));
    json!(toast.map(|toast| {
        let lines: Vec<Value> =
            toast.lines.iter().map(|line| json!([line.text, url(&line.url), format!("{:?}", line.tone)])).collect();
        let tone = format!("{:?}", toast.tone);
        json!([toast.title, lines, toast.more_text, tone, toast.duration.ticks(), url(&toast.open_url)])
    }))
}

#[test]
fn 每一次送出的提示相同() {
    let mut differences = Vec::new();
    for line in super::lines("notifications_queue") {
        let time = ManualClock::new(now());
        let queue = NotificationQueue::new(time.clone());
        for (index, step) in list(&line["steps"]).iter().enumerate() {
            let input = &step[1];
            let output = match text(&step[0]) {
                "add" => {
                    queue.add(&list(input).iter().map(read_item).collect::<Vec<_>>());
                    Value::Null
                }
                "advance" => {
                    time.advance(span(input));
                    Value::Null
                }
                "lock" => {
                    queue.set_locked(flag(input));
                    Value::Null
                }
                "notice" => {
                    queue.add_notice(read_notice(text(input)));
                    Value::Null
                }
                "dismiss" => {
                    queue.dismissed();
                    Value::Null
                }
                "drop" => {
                    queue.drop_notice();
                    Value::Null
                }
                "take" => json!(queue.take_flushed_notice().map(|notice| notice.version)),
                "flush" => {
                    if flag(&input[0]) {
                        time.advance(WAIT);
                    }
                    let language = match text(&input[1]) {
                        "English" => AppLanguage::English,
                        _ => AppLanguage::TraditionalChinese,
                    };
                    write(queue.try_flush_in(FAILURE_DURATION, SUCCESS_DURATION, language))
                }
                other => panic!("{other}"),
            };
            if step[2] != output {
                compare(&mut differences, &line, &format!("第 {index} 步"), &step[2], &output);
                break;
            }
        }
    }
    super::assert_same("notifications_queue", &differences);
}
