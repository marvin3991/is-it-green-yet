//! Notifications/NotificationQueueTests.cs。

use iigy_core::models::RunInfo;
use iigy_core::notifications::{NotificationQueue, ToastTone};
use iigy_core::time::TimeSpan;
use iigy_core::tuning;

use super::samples::{
    FAILURE_DURATION, SUCCESS_DURATION, WINDOW, base_run, flush, new_queue, planned, planned_run, require_flush,
    run_url, start, texts, uri, urls,
};
use crate::tracking::samples::{hours, mins, secs, some};

#[test]
fn _2秒內合併成一則() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "failure")]);
    time.advance(secs(1));
    queue.add(&[planned(2, "success")]);
    time.advance(TimeSpan::from_millis(900));

    // 合併視窗從第一筆起算，還沒滿 2 秒不出。
    assert_eq!(None, flush(&queue));

    time.advance(TimeSpan::from_millis(100));
    let toast = require_flush(&queue);

    assert_eq!("2 筆執行有變化（1 失敗、1 成功）", toast.title);
    assert_eq!([run_url(1), run_url(2)], *urls(&toast));
    assert_eq!(None, toast.more_text);
    assert_eq!(None, toast.open_url);
    // 已經送出的內容不會再出一次。
    assert_eq!(None, flush(&queue));
}

#[test]
fn 超過5筆顯示還有N筆() {
    let (time, queue) = new_queue();

    queue.add(&[1, 2, 3, 4, 5, 6, 7].map(|id| planned(id, "failure")));
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    assert_eq!("7 筆執行有變化（7 失敗）", toast.title);
    assert_eq!(tuning::SUMMARY_TOAST_MAX_LINES, toast.lines.len());
    assert_eq!([1, 2, 3, 4, 5].map(run_url), *urls(&toast));
    assert_eq!(Some("還有 2 筆"), toast.more_text.as_deref());
}

#[test]
fn 剛好5筆不顯示還有N筆() {
    let (time, queue) = new_queue();

    queue.add(&[1, 2, 3, 4, 5].map(|id| planned(id, "success")));
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    assert_eq!(5, toast.lines.len());
    assert_eq!(None, toast.more_text);
}

#[test]
fn 含失敗用失敗語氣與停留() {
    let (time, single) = new_queue();
    let mixed = NotificationQueue::new(time.clone());

    single.add(&[planned(1, "timed_out")]);
    mixed.add(&[planned(1, "success"), planned(2, "cancelled"), planned(3, "failure")]);
    time.advance(WINDOW);
    let single = require_flush(&single);
    let mixed = require_flush(&mixed);

    assert_eq!((ToastTone::Failure, FAILURE_DURATION), (single.tone, single.duration));
    assert_eq!((ToastTone::Failure, FAILURE_DURATION), (mixed.tone, mixed.duration));
    assert_eq!("3 筆執行有變化（1 失敗、1 成功、1 其他）", mixed.title);
    // 每一行保有自己的語氣。
    let tones: Vec<_> = mixed.lines.iter().map(|line| line.tone).collect();
    assert_eq!([ToastTone::Success, ToastTone::Neutral, ToastTone::Failure], *tones);
}

#[test]
fn 成功用成功語氣與停留() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "success")]);
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    assert_eq!("成功：octo-org/sample-app · CI #1", toast.title);
    assert_eq!((ToastTone::Success, SUCCESS_DURATION), (toast.tone, toast.duration));
}

#[test]
fn 灰色結論用Neutral與成功的停留() {
    for (conclusion, label) in [("cancelled", "取消"), ("skipped", "略過"), ("brand_new", "未知（brand_new）")]
    {
        let (time, single) = new_queue();
        let summary = NotificationQueue::new(time.clone());

        single.add(&[planned(1, conclusion)]);
        summary.add(&[planned(1, conclusion), planned(2, conclusion)]);
        time.advance(WINDOW);
        let single = require_flush(&single);
        let summary = require_flush(&summary);

        assert_eq!(format!("{label}：octo-org/sample-app · CI #1"), single.title);
        assert_eq!((ToastTone::Neutral, SUCCESS_DURATION), (single.tone, single.duration));
        assert_eq!(1, single.lines.len());
        assert_eq!(ToastTone::Neutral, single.lines[0].tone);
        assert_eq!("2 筆執行有變化（2 其他）", summary.title);
        assert_eq!((ToastTone::Neutral, SUCCESS_DURATION), (summary.tone, summary.duration));
    }
}

#[test]
fn 成功與灰色混合的彙總用成功語氣() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "cancelled"), planned(2, "success")]);
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    assert_eq!("2 筆執行有變化（1 成功、1 其他）", toast.title);
    assert_eq!((ToastTone::Success, SUCCESS_DURATION), (toast.tone, toast.duration));
}

#[test]
fn 單筆提示的標題與內文() {
    let (time, queue) = new_queue();

    queue.add(&[planned_run(RunInfo { conclusion: some("timed_out"), ..base_run() })]);
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    let url = Some(uri(&base_run().html_url));
    assert_eq!("失敗（逾時）：octo-org/sample-app · CI #42", toast.title);
    assert_eq!(["修正登入流程 · feature/login · by alice"], *texts(&toast));
    assert_eq!(url, toast.lines[0].url);
    assert_eq!(ToastTone::Failure, toast.lines[0].tone);
    assert_eq!(None, toast.more_text);
    assert_eq!(url, toast.open_url);
}

#[test]
fn 彙總每一行用單筆的標題文字() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "failure"), planned(2, "success")]);
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    assert_eq!(["失敗：octo-org/sample-app · CI #1", "成功：octo-org/sample-app · CI #2"], *texts(&toast));
}

#[test]
fn 欄位缺值或含換行時不丟例外且留白() {
    let (time, with_newlines) = new_queue();
    let all_missing = NotificationQueue::new(time.clone());
    let multiline = RunInfo {
        workflow_name: None,
        path: ".github/workflows/build.yml".into(),
        display_title: "  第一行\r\n第二行\n\n第三行  ".into(),
        head_branch: None,
        actor_id: None,
        actor_login: None,
        ..base_run()
    };
    let empty = RunInfo {
        workflow_name: some("  "),
        path: String::new(),
        display_title: String::new(),
        head_branch: None,
        actor_login: None,
        ..base_run()
    };

    with_newlines.add(&[planned_run(multiline)]);
    all_missing.add(&[planned_run(empty)]);
    time.advance(WINDOW);
    let multiline = require_flush(&with_newlines);
    let empty = require_flush(&all_missing);

    // name 是 None 時用 path 的檔名（spec §10.5）；缺值的欄位連同分隔符號一起省略。
    assert_eq!("失敗：octo-org/sample-app · build.yml #42", multiline.title);
    assert_eq!(["第一行 第二行 第三行"], *texts(&multiline));
    assert_eq!("失敗：octo-org/sample-app · #42", empty.title);
    assert_eq!([""], *texts(&empty));
}

#[test]
fn run網址格式錯誤時不丟例外() {
    let (time, queue) = new_queue();

    queue.add(&[planned_run(RunInfo { html_url: "not a url".into(), ..base_run() })]);
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    // 單筆沒有可開的網址時，點空白處退回開主視窗；行也沒有網址可開。
    assert_eq!(None, toast.open_url);
    assert_eq!(1, toast.lines.len());
    assert_eq!(None, toast.lines[0].url);
}

#[test]
fn 鎖定期間不出_解鎖後一則鎖定期間的變化() {
    let (time, queue) = new_queue();

    queue.set_locked(true);
    assert!(queue.locked());
    queue.add(&[planned(1, "failure")]);
    time.advance(mins(5));
    assert_eq!(None, flush(&queue));
    queue.add(&[planned(2, "success")]);
    time.advance(mins(5));
    assert_eq!(None, flush(&queue));

    queue.set_locked(false);
    assert!(!queue.locked());
    let toast = require_flush(&queue);

    assert_eq!("鎖定期間的變化（1 失敗、1 成功）", toast.title);
    assert_eq!([run_url(1), run_url(2)], *urls(&toast));
    assert_eq!(None, toast.open_url);
    assert_eq!(ToastTone::Failure, toast.tone);
    assert_eq!(None, flush(&queue));
}

#[test]
fn 鎖定期間只有一筆也合併成鎖定期間的變化() {
    let (time, queue) = new_queue();

    queue.set_locked(true);
    queue.add(&[planned(1, "success")]);
    time.advance(mins(1));
    queue.set_locked(false);
    let toast = require_flush(&queue);

    assert_eq!("鎖定期間的變化（1 成功）", toast.title);
    assert_eq!(["成功：octo-org/sample-app · CI #1"], *texts(&toast));
    assert_eq!(None, toast.open_url);
}

#[test]
fn 解鎖時沒有暫存就不顯示() {
    let (time, queue) = new_queue();

    queue.set_locked(true);
    time.advance(mins(5));
    queue.set_locked(false);
    assert_eq!(None, flush(&queue));

    // 之後的通知照一般規則顯示，不帶「鎖定期間」的標題。
    queue.add(&[planned(1, "failure")]);
    time.advance(WINDOW);
    assert_eq!("失敗：octo-org/sample-app · CI #1", require_flush(&queue).title);
}

#[test]
fn 解鎖後仍等滿合併視窗() {
    let (time, queue) = new_queue();

    queue.set_locked(true);
    queue.add(&[planned(1, "failure")]);
    time.advance(secs(1));
    queue.set_locked(false);

    assert_eq!(None, flush(&queue));
    time.advance(secs(1));
    assert_eq!("鎖定期間的變化（1 失敗）", require_flush(&queue).title);
}

#[test]
fn 鎖定前顯示中的提示不併入鎖定期間的變化() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "failure")]);
    time.advance(WINDOW);
    require_flush(&queue);
    queue.set_locked(true);
    queue.add(&[planned(2, "success")]);
    time.advance(WINDOW);
    queue.set_locked(false);
    let toast = require_flush(&queue);

    assert_eq!("鎖定期間的變化（1 成功）", toast.title);
    assert_eq!([run_url(2)], *urls(&toast));
}

#[test]
fn 提示還開著時新內容併入() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "success")]);
    time.advance(WINDOW);
    assert_eq!("成功：octo-org/sample-app · CI #1", require_flush(&queue).title);

    queue.add(&[planned(2, "failure")]);
    time.advance(secs(1));
    // 新內容同樣等合併視窗。
    assert_eq!(None, flush(&queue));
    time.advance(secs(1));
    let merged = require_flush(&queue);

    assert_eq!("2 筆執行有變化（1 失敗、1 成功）", merged.title);
    assert_eq!([run_url(1), run_url(2)], *urls(&merged));
    assert_eq!(None, merged.open_url);
    // 併入失敗後改用失敗的語氣與停留（App 依此重新計時）。
    assert_eq!((ToastTone::Failure, FAILURE_DURATION), (merged.tone, merged.duration));
}

#[test]
fn Dismissed後不再併入() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "failure")]);
    time.advance(WINDOW);
    require_flush(&queue);
    queue.dismissed();
    queue.add(&[planned(2, "success")]);
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    assert_eq!("成功：octo-org/sample-app · CI #2", toast.title);
    assert_eq!([run_url(2)], *urls(&toast));
    assert_eq!(Some(run_url(2)), toast.open_url);
}

#[test]
fn 重複加入同一筆只列一次() {
    let (time, queue) = new_queue();
    let same = planned(1, "failure");

    queue.add(&[same.clone(), same.clone()]);
    time.advance(WINDOW);
    let toast = require_flush(&queue);
    queue.add(&[same]);
    time.advance(WINDOW);

    assert_eq!("失敗：octo-org/sample-app · CI #1", toast.title);
    // 已經顯示過的同一筆再加入，沒有新內容可出。
    assert_eq!(None, flush(&queue));
}

#[test]
fn 合併視窗只看單調時鐘() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "failure")]);
    // 牆鐘往前跳一小時（NTP 校時）不算經過時間。
    time.set_utc_now(start() + hours(1));
    assert_eq!(None, flush(&queue));

    // 牆鐘往回調、單調時鐘照走，視窗照樣到期。
    time.set_utc_now(start() - hours(1));
    time.advance_monotonic(WINDOW);
    require_flush(&queue);
}

#[test]
fn 沒有內容時回null() {
    let (time, queue) = new_queue();

    assert_eq!(None, flush(&queue));
    queue.add(&[]);
    time.advance(WINDOW);
    assert_eq!(None, flush(&queue));

    // 空清單不會提早啟動合併視窗。
    queue.add(&[planned(1, "failure")]);
    assert_eq!(None, flush(&queue));
    time.advance(WINDOW);
    require_flush(&queue);
}
