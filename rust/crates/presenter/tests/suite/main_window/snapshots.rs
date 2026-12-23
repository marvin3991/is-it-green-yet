use iigy_core::engine::{BannerInfo, BannerKind, MonitorSnapshot};
use iigy_core::models::RefreshMode;
use iigy_core::time::TimeSpan;
use iigy_core::tuning;
use iigy_presenter::main_window::view::Dropdown;

use super::support::{World, failed, in_progress, now, snapshot, succeeded};

/// 收在系統匣時不做任何畫面更新，叫出來才套用最新的一份。
#[test]
fn 隱藏期間的快照等顯示時才套用最新的一份() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    world.main.set_visible(&world.host, false);
    world.apply(snapshot(vec![succeeded(1), succeeded(2)]));
    world.apply(snapshot(vec![succeeded(3)]));
    assert_eq!(world.row_ids(), [1]);

    world.main.set_visible(&world.host, true);
    assert_eq!(world.row_ids(), [3]);
}

#[test]
fn 重新顯示時時間文字補成現在() {
    let mut world = World::showing(snapshot(vec![in_progress(1)]));
    world.main.set_visible(&world.host, false);
    world.clock.advance(TimeSpan::from_mins(10));
    assert_eq!(world.row(1).duration_text, "已執行 5m 00s");

    world.main.set_visible(&world.host, true);
    let row = world.row(1);
    assert_eq!((row.start_text.as_str(), row.duration_text.as_str()), ("15 分鐘前", "已執行 15m 00s"));
}

/// spec §10.10：選單開著時既有的列照常更新，新增、移除、重排延後到選單關閉。
#[test]
fn 選單開著時重排延後到關掉選單() {
    let mut world = World::showing(snapshot(vec![in_progress(2), succeeded(1)]));
    assert!(world.main.open_run_menu(2));
    world.apply(snapshot(vec![succeeded(3), failed(2)]));
    assert_eq!(world.row_ids(), [2, 1]);
    assert_eq!(world.row(2).state.label, "失敗");

    world.main.close_run_menu();
    assert_eq!(world.row_ids(), [3, 2]);
}

/// spec §10.10：最多延後 30 秒（`REORDER_FREEZE_MAX`），從第一個被延後的變更算起。
#[test]
fn 滑鼠停在按鈕上時最多延後30秒() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    world.main.set_pointer_over_row_button(true);
    world.apply(snapshot(vec![succeeded(2), succeeded(1)]));
    world.advance(TimeSpan::from_secs(20));
    world.apply(snapshot(vec![succeeded(3), succeeded(2), succeeded(1)]));
    world.advance(tuning::REORDER_FREEZE_MAX - TimeSpan::from_secs(21));
    assert_eq!(world.row_ids(), [1]);

    world.advance(TimeSpan::from_secs(1));
    assert_eq!(world.row_ids(), [3, 2, 1]);
}

#[test]
fn 選單關了但滑鼠還在按鈕上時繼續延後() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    assert!(world.main.open_run_menu(1));
    world.main.set_pointer_over_row_button(true);
    world.apply(snapshot(vec![succeeded(2)]));
    world.main.close_run_menu();
    assert_eq!(world.row_ids(), [1]);
    world.main.set_pointer_over_row_button(false);
    assert_eq!(world.row_ids(), [2]);
}

#[test]
fn 使用者自己改篩選時不延後() {
    let mut world = World::showing(snapshot(vec![succeeded(1), failed(2)]));
    world.main.set_pointer_over_row_button(true);
    world.main.set_search_text(&mut world.host, "run 2");
    assert_eq!(world.row_ids(), [2]);
}

/// 選取以 run id 記住：重排之後還在，那一列不在畫面上就沒有選取的列。
#[test]
fn 選取的列跟著那一筆run() {
    let mut world = World::showing(snapshot(vec![succeeded(1), succeeded(2)]));
    world.main.select_run(1);
    world.main.select_run(99);
    world.apply(snapshot(vec![succeeded(2), succeeded(1)]));
    assert_eq!(world.view().run_list.selected_run_id, Some(1));

    world.apply(snapshot(vec![succeeded(2)]));
    world.apply(snapshot(vec![succeeded(1)]));
    assert_eq!(world.view().run_list.selected_run_id, None);
}

/// 「自動更新」以使用者剛選的為準；引擎那邊真的改變時才跟著快照（spec §10.3）。
#[test]
fn 還沒處理完的舊快照不會蓋掉剛選的自動更新() {
    let mut world = World::showing(snapshot(vec![]));
    world.main.set_refresh_mode(&mut world.host, RefreshMode::Minute1);
    world.apply(snapshot(vec![]));
    assert_eq!(world.view().refresh_mode_text, "自動更新：1 分");
    world.apply(MonitorSnapshot { refresh_mode: RefreshMode::Paused, ..snapshot(vec![]) });
    assert_eq!(world.view().refresh_mode_text, "自動更新：暫停");
}

/// spec §15：套用快照失敗不跳對話框，交給背景錯誤的橫幅。
#[test]
fn 套用快照時的例外只回報不往外丟() {
    let mut world = World::new();
    world.clock.before_utc_now(|| panic!("clock failed"));
    world.apply(snapshot(vec![succeeded(1)]));
    world.clock.clear_before_utc_now();
    assert_eq!(world.host.reported.borrow().len(), 1);
    assert!(world.host.reported.borrow()[0].starts_with("更新主畫面: clock failed"));

    world.apply(snapshot(vec![succeeded(1)]));
    assert_eq!(world.row_ids(), [1]);
}

#[test]
fn 視窗關掉之後不再處理快照與背景錯誤() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    world.main.closed();
    world.apply(snapshot(vec![succeeded(2)]));
    world.main.show_background_error(BannerInfo::new(BannerKind::UnexpectedError, "late", None));
    assert_eq!(world.row_ids(), [1]);
    assert_eq!(world.view().banner, None);
}

/// spec §10.3、§7.4。
#[test]
fn 摘要列一段一段而且接起來就是全文() {
    let mut busy = snapshot(vec![succeeded(1), failed(2)]);
    busy.summary.pending_count = 3;
    busy.summary.failing_count = 1;
    busy.summary.stale_repo_count = 2;
    busy.last_updated_utc = Some(now());
    let world = World::showing(busy);
    let summary = world.view().summary;
    assert_eq!(summary.text, "2 筆執行 · 3 進行中 · 1 失敗 · 最後更新 02:00:00 · 2 個 repo 無法更新");
    assert_eq!(summary.parts[1], "3 進行中 · ");
    assert_eq!(summary.parts.concat(), summary.text);
}

/// 套用到一半出錯之後使用者改了搜尋：快照裡有、還沒建立的列不顯示（同 C# 版），不可以讓畫面一直畫不出來。
#[test]
fn 套用快照失敗之後改篩選_畫面照樣畫得出來() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    world.clock.before_utc_now(|| panic!("clock failed"));
    world.apply(snapshot(vec![succeeded(2), succeeded(1)]));
    world.clock.clear_before_utc_now();

    world.main.set_search_text(&mut world.host, "run");

    assert_eq!(world.view().run_list.rows.iter().map(|row| row.run_id).collect::<Vec<_>>(), [1]);
    world.apply(snapshot(vec![succeeded(2), succeeded(1)]));
    assert_eq!(world.row_ids(), [2, 1]);
}

/// 視窗藏起來時不一定收得到「選單關了」「滑鼠移開」：再顯示時不會看到舊的選單，重排也不會白白延後。
#[test]
fn 隱藏視窗時關掉選單並且不再延後重排() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    assert!(world.main.open_run_menu(1));
    world.main.set_pointer_over_row_button(true);

    world.main.set_visible(&world.host, false);
    assert!(!world.main.is_visible());
    world.apply(snapshot(vec![succeeded(2)]));
    world.main.set_visible(&world.host, true);

    assert_eq!(world.view().run_menu, None);
    assert_eq!(world.row_ids(), [2]);

    world.main.toggle_dropdown(Dropdown::RefreshMode);
    world.main.set_visible(&world.host, false);
    assert_eq!(world.view().dropdown, None);
}
