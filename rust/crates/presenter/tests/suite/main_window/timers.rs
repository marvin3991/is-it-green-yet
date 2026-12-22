use iigy_core::time::TimeSpan;
use iigy_core::tuning;
use iigy_presenter::main_window::SNACKBAR_DURATION;

use super::support::{World, in_progress, row, run, snapshot, succeeded};

/// 沒有會變的時間文字時只剩每 30 秒的相對時間。
#[test]
fn 沒有進行中的列時只跑30秒的計時器() {
    let world = World::showing(snapshot(vec![succeeded(1)]));
    assert_eq!(world.main.next_tick(), Some(tuning::RELATIVE_TEXT_REFRESH));
}

#[test]
fn 有進行中或排隊中的列時每秒跑一次() {
    for status in ["in_progress", "queued"] {
        let mut world = World::showing(snapshot(vec![row(run(1, status, None))]));
        assert_eq!(world.main.next_tick(), Some(tuning::ELAPSED_REFRESH), "{status}");
        world.advance(tuning::ELAPSED_REFRESH);
        assert_eq!(world.main.next_tick(), Some(tuning::ELAPSED_REFRESH), "{status}");
        world.apply(snapshot(vec![succeeded(1)]));
        assert_eq!(world.main.next_tick(), Some(tuning::RELATIVE_TEXT_REFRESH - tuning::ELAPSED_REFRESH), "{status}");
    }
}

/// 快照每秒都會來，不可以讓計時器一直重新起算。
#[test]
fn 新的快照不會讓計時器重新起算() {
    let mut world = World::showing(snapshot(vec![in_progress(1)]));
    world.clock.advance(TimeSpan::from_millis(600));
    world.apply(snapshot(vec![in_progress(1)]));
    assert_eq!(world.main.next_tick(), Some(TimeSpan::from_millis(400)));
}

/// 收在系統匣時不喚醒 UI 執行緒。
#[test]
fn 隱藏時沒有計時器() {
    let mut world = World::showing(snapshot(vec![in_progress(1)]));
    world.main.set_visible(&mut world.host, false);
    assert_eq!(world.main.next_tick(), None);
    world.main.set_visible(&mut world.host, true);
    assert_eq!(world.main.next_tick(), Some(tuning::ELAPSED_REFRESH));
}

#[test]
fn 還沒到期時不做事() {
    let mut world = World::showing(snapshot(vec![in_progress(1)]));
    world.clock.advance(TimeSpan::from_millis(999));
    assert!(world.main.tick().is_empty());
    assert_eq!(world.row(1).duration_text, "已執行 5m 00s");
}

/// spec §10.8：相對時間每 30 秒重算一次文字，不重排清單。
#[test]
fn 相對時間每30秒重算() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    world.advance(TimeSpan::from_secs(59));
    assert_eq!(world.row(1).start_text, "5 分鐘前");
    world.advance(TimeSpan::from_secs(1));
    assert_eq!(world.row(1).start_text, "6 分鐘前");
}

#[test]
fn 訊息條停留4秒而且同樣的文字會重新起算() {
    let mut world = World::new();
    world.main.show_message("hello");
    world.advance(TimeSpan::from_secs(3));
    world.main.show_message("hello");
    world.advance(SNACKBAR_DURATION - TimeSpan::from_millis(1));
    assert_eq!(world.snackbar().as_deref(), Some("hello"));
    world.advance(TimeSpan::from_millis(1));
    assert_eq!(world.snackbar(), None);
}

#[test]
fn 新的訊息換掉舊的() {
    let mut world = World::new();
    world.main.show_message("first");
    world.main.show_message("second");
    assert_eq!(world.snackbar().as_deref(), Some("second"));
}

/// 視窗隱藏時訊息條照樣到期，叫出來不會看到舊訊息。
#[test]
fn 隱藏期間訊息條照樣到期() {
    let mut world = World::new();
    world.main.show_message("hello");
    world.main.set_visible(&mut world.host, false);
    assert_eq!(world.main.next_tick(), Some(SNACKBAR_DURATION));
    world.advance(SNACKBAR_DURATION);
    assert_eq!(world.main.next_tick(), None);
    assert_eq!(world.snackbar(), None);
}
