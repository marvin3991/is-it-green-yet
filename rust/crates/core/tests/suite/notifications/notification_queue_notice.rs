//! Notifications/NotificationQueueNoticeTests.cs：新版本提示進佇列之後的合併、鎖定與版面；只有 run 的行為在 `notification_queue`。

use iigy_core::notifications::{NotificationQueue, ToastTone, UpdateNotice};
use iigy_core::time::TimeSpan;
use iigy_core::tuning;

use super::samples::{
    FAILURE_DURATION, SUCCESS_DURATION, WINDOW, base_run, flush, new_queue, planned, planned_run, require_flush,
    run_url, texts, uri, urls,
};
use crate::tracking::samples::{mins, secs, some};

const AVAILABLE_TITLE: &str = "有新版本：0.3.0";
const OPEN_LINE: &str = "點這裡開啟 release 頁面";
const UPDATE_LINE: &str = "有新版本：0.3.0（點這裡開啟）";

fn notice() -> UpdateNotice {
    super::samples::notice("0.3.0")
}

fn newer_notice() -> UpdateNotice {
    super::samples::notice("0.4.0")
}

#[test]
fn 只有新版本時單筆版面_OpenUrl是release() {
    let (time, queue) = new_queue();

    queue.add_notice(notice());
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    assert_eq!(AVAILABLE_TITLE, toast.title);
    assert_eq!([OPEN_LINE], *texts(&toast));
    assert_eq!([notice().url], *urls(&toast));
    assert_eq!(ToastTone::Neutral, toast.lines[0].tone);
    assert_eq!(None, toast.more_text);
    assert_eq!(ToastTone::Neutral, toast.tone);
    assert_eq!(Some(notice().url), toast.open_url);

    // 已經送出的內容不會再出一次。
    assert_eq!(None, flush(&queue));
}

#[test]
fn 新版本也等合併視窗() {
    let (time, queue) = new_queue();
    let millisecond = TimeSpan::from_millis(1);

    queue.add_notice(notice());
    time.advance(WINDOW - millisecond);
    assert_eq!(None, flush(&queue));

    time.advance(millisecond);
    require_flush(&queue);
}

#[test]
fn 新版本不重新起算run的合併視窗() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "failure")]);
    time.advance(secs(1));
    queue.add_notice(notice());
    time.advance(secs(1));

    require_flush(&queue);
}

#[test]
fn run不重新起算新版本的合併視窗() {
    let (time, queue) = new_queue();

    queue.add_notice(notice());
    time.advance(secs(1));
    queue.add(&[planned(1, "failure")]);
    time.advance(secs(1));

    require_flush(&queue);
}

#[test]
fn 新版本和一筆run合併_兩行且OpenUrl是run() {
    let (time, queue) = new_queue();
    let run = iigy_core::models::RunInfo { conclusion: some("success"), ..base_run() };

    queue.add(&[planned_run(run)]);
    queue.add_notice(notice());
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    assert_eq!("成功：octo-org/sample-app · CI #42", toast.title);
    assert_eq!(["修正登入流程 · feature/login · by alice", UPDATE_LINE], *texts(&toast));
    assert_eq!(Some(notice().url), toast.lines[1].url);
    assert_eq!(ToastTone::Neutral, toast.lines[1].tone);
    assert_eq!(Some(uri(&base_run().html_url)), toast.open_url);
    assert_eq!(ToastTone::Success, toast.tone);
}

#[test]
fn 新版本和多筆run合併_OpenUrl是null() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "failure"), planned(2, "success")]);
    queue.add_notice(notice());
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    assert_eq!("2 筆執行有變化（1 失敗、1 成功）", toast.title);
    assert_eq!([run_url(1), run_url(2), notice().url], *urls(&toast));
    assert_eq!(UPDATE_LINE, toast.lines[2].text);
    assert_eq!(None, toast.open_url);
    assert_eq!(ToastTone::Failure, toast.tone);
}

#[test]
fn 超過5筆run時新版本行不會被擠掉() {
    let (time, queue) = new_queue();

    queue.add(&[1, 2, 3, 4, 5, 6, 7].map(|id| planned(id, "failure")));
    queue.add_notice(notice());
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    assert_eq!(tuning::SUMMARY_TOAST_MAX_LINES + 1, toast.lines.len());
    assert_eq!(Some(&UPDATE_LINE), texts(&toast).last());
    assert_eq!(Some("還有 2 筆"), toast.more_text.as_deref());
}

#[test]
fn 提示開著時新版本併入() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "success")]);
    time.advance(WINDOW);
    assert_eq!(SUCCESS_DURATION, require_flush(&queue).duration);

    queue.add_notice(notice());
    time.advance(WINDOW);
    let merged = require_flush(&queue);

    assert_eq!("成功：octo-org/sample-app · CI #1", merged.title);
    assert_eq!(2, merged.lines.len());
    assert_eq!(UPDATE_LINE, merged.lines[1].text);
    assert_eq!(Some(run_url(1)), merged.open_url);
    assert_eq!(FAILURE_DURATION, merged.duration);
}

#[test]
fn 新版本提示開著時run併入_新版本行保留() {
    let (time, queue) = new_queue();

    queue.add_notice(notice());
    time.advance(WINDOW);
    assert_eq!(AVAILABLE_TITLE, require_flush(&queue).title);

    queue.add(&[planned(1, "failure")]);
    time.advance(WINDOW);
    let with_one_run = require_flush(&queue);

    assert_eq!("失敗：octo-org/sample-app · CI #1", with_one_run.title);
    assert_eq!(2, with_one_run.lines.len());
    assert_eq!(UPDATE_LINE, with_one_run.lines[1].text);
    assert_eq!(Some(run_url(1)), with_one_run.open_url);

    queue.add(&[planned(2, "success")]);
    time.advance(WINDOW);
    let with_two_runs = require_flush(&queue);

    assert_eq!("2 筆執行有變化（1 失敗、1 成功）", with_two_runs.title);
    assert_eq!(3, with_two_runs.lines.len());
    assert_eq!(UPDATE_LINE, with_two_runs.lines[2].text);
    assert_eq!(None, with_two_runs.open_url);
}

#[test]
fn 新版本提示開著時重複的run不再更新提示() {
    let (time, queue) = new_queue();
    let same = [planned(1, "failure")];

    queue.add(&same);
    queue.add_notice(notice());
    time.advance(WINDOW);
    require_flush(&queue);

    queue.add(&same);
    time.advance(WINDOW);

    assert_eq!(None, flush(&queue));
}

#[test]
fn Dismissed後新版本行不再併入() {
    let (time, queue) = new_queue();

    queue.add_notice(notice());
    time.advance(WINDOW);
    require_flush(&queue);
    queue.dismissed();

    queue.add(&[planned(1, "failure")]);
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    assert_eq!([run_url(1)], *urls(&toast));
    assert_eq!(FAILURE_DURATION, toast.duration);
}

#[test]
fn 鎖定時不出_解鎖後只有新版本時不是鎖定彙總() {
    let (time, queue) = new_queue();

    queue.set_locked(true);
    queue.add_notice(notice());
    time.advance(mins(5));
    assert_eq!(None, flush(&queue));

    queue.set_locked(false);
    let toast = require_flush(&queue);

    assert_eq!(AVAILABLE_TITLE, toast.title);
    assert_eq!(Some(notice().url), toast.open_url);
    assert_eq!(None, flush(&queue));
}

#[test]
fn 提示開著時鎖定_期間只有新版本_解鎖後併入開著的提示() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "failure")]);
    time.advance(WINDOW);
    require_flush(&queue);

    queue.set_locked(true);
    queue.add_notice(notice());
    time.advance(WINDOW);
    assert_eq!(None, flush(&queue));

    queue.set_locked(false);
    let toast = require_flush(&queue);

    assert_eq!("失敗：octo-org/sample-app · CI #1", toast.title);
    assert_eq!(2, toast.lines.len());
    assert_eq!(UPDATE_LINE, toast.lines[1].text);
}

#[test]
fn 鎖定期間有run也有新版本_解鎖後是鎖定彙總加新版本行() {
    let (time, queue) = new_queue();

    queue.set_locked(true);
    queue.add(&[planned(1, "failure")]);
    queue.add_notice(notice());
    time.advance(mins(5));
    queue.set_locked(false);
    let toast = require_flush(&queue);

    assert_eq!("鎖定期間的變化（1 失敗）", toast.title);
    assert_eq!([run_url(1), notice().url], *urls(&toast));
    assert_eq!(UPDATE_LINE, toast.lines[1].text);
    assert_eq!(None, toast.open_url);
}

#[test]
fn 鎖定彙總不帶之前顯示中的新版本行() {
    let (time, queue) = new_queue();

    queue.add_notice(notice());
    time.advance(WINDOW);
    require_flush(&queue);
    assert_eq!(Some(notice()), queue.take_flushed_notice());

    queue.set_locked(true);
    queue.add(&[planned(1, "failure")]);
    time.advance(WINDOW);
    queue.set_locked(false);
    let toast = require_flush(&queue);

    assert_eq!("鎖定期間的變化（1 失敗）", toast.title);
    assert_eq!([run_url(1)], *urls(&toast));
    assert_eq!(None, queue.take_flushed_notice());
}

#[test]
fn DropNotice後不出() {
    let (time, queue) = new_queue();

    queue.add_notice(notice());
    queue.drop_notice();
    time.advance(WINDOW);

    assert_eq!(None, flush(&queue));
    assert_eq!(None, queue.take_flushed_notice());
}

#[test]
fn DropNotice不影響排隊中的run() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "failure")]);
    queue.add_notice(notice());
    queue.drop_notice();
    time.advance(WINDOW);

    assert_eq!([run_url(1)], *urls(&require_flush(&queue)));
    assert_eq!(None, queue.take_flushed_notice());
}

#[test]
fn DropNotice後顯示中的新版本行不再併入() {
    let (time, queue) = new_queue();

    queue.add_notice(notice());
    time.advance(WINDOW);
    require_flush(&queue);
    queue.drop_notice();

    queue.add(&[planned(1, "failure")]);
    time.advance(WINDOW);

    assert_eq!([run_url(1)], *urls(&require_flush(&queue)));
}

#[test]
fn 送出之後呼叫端拿走之前DropNotice_不再回傳() {
    let (time, queue) = new_queue();

    queue.add_notice(notice());
    time.advance(WINDOW);
    require_flush(&queue);
    queue.drop_notice();

    assert_eq!(None, queue.take_flushed_notice());
}

#[test]
fn TakeFlushedNotice只回傳一次() {
    let (time, queue) = new_queue();

    assert_eq!(None, queue.take_flushed_notice());

    queue.add_notice(notice());
    assert_eq!(None, queue.take_flushed_notice());
    time.advance(WINDOW);
    assert_eq!(None, queue.take_flushed_notice());

    require_flush(&queue);

    assert_eq!(Some(notice()), queue.take_flushed_notice());
    assert_eq!(None, queue.take_flushed_notice());
}

#[test]
fn 只有run送出時TakeFlushedNotice是null() {
    let (time, queue) = new_queue();

    queue.add(&[planned(1, "failure")]);
    time.advance(WINDOW);
    require_flush(&queue);

    assert_eq!(None, queue.take_flushed_notice());
}

#[test]
fn 較新的新版本取代排隊中的新版本() {
    let (time, queue) = new_queue();

    queue.set_locked(true);
    queue.add_notice(notice());
    queue.add_notice(newer_notice());
    time.advance(WINDOW);
    queue.set_locked(false);

    assert_eq!("有新版本：0.4.0", require_flush(&queue).title);
    assert_eq!(Some(newer_notice()), queue.take_flushed_notice());
}

#[test]
fn 新版本提示開著時又有更新的版本_換成新的() {
    let (time, queue) = new_queue();

    queue.add_notice(notice());
    time.advance(WINDOW);
    require_flush(&queue);

    queue.add_notice(newer_notice());
    time.advance(WINDOW);
    let toast = require_flush(&queue);

    assert_eq!("有新版本：0.4.0", toast.title);
    assert_eq!(Some(newer_notice().url), toast.open_url);
    assert_eq!(Some(newer_notice()), queue.take_flushed_notice());
}

#[test]
fn 新版本的停留用失敗秒數() {
    let (time, single) = new_queue();
    let with_run = NotificationQueue::new(time.clone());

    single.add_notice(notice());
    with_run.add(&[planned(1, "success")]);
    with_run.add_notice(notice());
    time.advance(WINDOW);

    assert_eq!(FAILURE_DURATION, require_flush(&single).duration);
    assert_eq!(FAILURE_DURATION, require_flush(&with_run).duration);
}
