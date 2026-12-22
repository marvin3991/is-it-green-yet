//! Notifications/NotificationQueueEnglishTests.cs：提示視窗的標題與內文的英文（spec §9.4 的英文版）。

use iigy_core::localization::AppLanguage::{English, TraditionalChinese};
use iigy_core::models::RunInfo;
use iigy_core::notifications::{NotificationQueue, PlannedNotification, ToastContent};
use iigy_core::time::TimeSpan;
use iigy_core::tracking::map_run_in;

use super::samples::{WINDOW, base_run, new_queue, notice, planned_run, texts};
use crate::tracking::samples::some;

const DURATION: TimeSpan = TimeSpan::from_secs(5);

fn planned(id: i64, conclusion: &str) -> PlannedNotification {
    let run = RunInfo {
        id,
        run_number: id as i32,
        display_title: "Fix login".into(),
        conclusion: some(conclusion),
        html_url: format!("https://github.com/octo-org/sample-app/actions/runs/{id}"),
        ..base_run()
    };
    PlannedNotification { state: map_run_in(&run, English), ..planned_run(run) }
}

fn flush(queue: &NotificationQueue) -> ToastContent {
    queue.try_flush_in(DURATION, DURATION, English).expect("應該有提示")
}

#[test]
fn 單筆的標題與內文() {
    let (time, queue) = new_queue();
    queue.add(&[planned(1, "timed_out")]);
    time.advance(WINDOW);

    let toast = flush(&queue);

    assert_eq!("Failed (timed out): octo-org/sample-app · CI #1", toast.title);
    assert_eq!(["Fix login · feature/login · by alice"], *texts(&toast));
}

#[test]
fn 彙總的標題計數與還有N筆() {
    let (time, queue) = new_queue();
    queue.add(&[
        planned(1, "failure"),
        planned(2, "success"),
        planned(3, "cancelled"),
        planned(4, "success"),
        planned(5, "skipped"),
        planned(6, "success"),
    ]);
    time.advance(WINDOW);

    let toast = flush(&queue);

    assert_eq!("6 runs changed (1 failed, 3 succeeded, 2 other)", toast.title);
    assert_eq!("Failed: octo-org/sample-app · CI #1", toast.lines[0].text);
    assert_eq!("Cancelled: octo-org/sample-app · CI #3", toast.lines[2].text);
    assert_eq!(Some("1 more"), toast.more_text.as_deref());
}

#[test]
fn 鎖定期間的彙總() {
    let (time, queue) = new_queue();
    queue.set_locked(true);
    queue.add(&[planned(1, "failure")]);
    time.advance(WINDOW);
    assert_eq!(None, queue.try_flush_in(DURATION, DURATION, English));

    queue.set_locked(false);

    assert_eq!("Changes while locked (1 failed)", flush(&queue).title);
}

#[test]
fn 加入時的狀態是中文也用送出時的語言() {
    let (time, queue) = new_queue();
    let run = RunInfo { id: 7, run_number: 7, ..base_run() };
    queue.add(&[PlannedNotification { state: map_run_in(&run, TraditionalChinese), ..planned_run(run) }]);
    time.advance(WINDOW);

    assert_eq!("Failed: octo-org/sample-app · CI #7", flush(&queue).title);
}

#[test]
fn 新版本提示的英文文字() {
    let (time, single) = new_queue();
    let merged = NotificationQueue::new(time.clone());
    single.add_notice(notice("0.3.0"));
    merged.add(&[planned(1, "failure")]);
    merged.add_notice(notice("0.3.0"));
    time.advance(WINDOW);

    let only = flush(&single);
    let with_run = flush(&merged);

    assert_eq!("New version available: 0.3.0", only.title);
    assert_eq!(["Click to open the release page"], *texts(&only));
    assert_eq!(Some(&"New version: 0.3.0 (click to open)"), texts(&with_run).last());
}
