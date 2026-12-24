use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use iigy_core::engine::{BannerInfo, BannerKind, CancellingInfo, MonitorSnapshot};
use iigy_core::models::{DisplayState, RunInfo};
use iigy_core::time::TimeSpan;
use iigy_core::tracking::EtaInfo;
use iigy_presenter::main_view_model::{EmptyStateKind, MainAction};
use iigy_presenter::run_row_view_model::status_icon::StatusRing;
use iigy_presenter::window_navigator::DialogWindow;

use super::support::{World, in_progress, now, row, run, snapshot, succeeded};

fn eta(elapsed: TimeSpan, median: TimeSpan) -> Arc<HashMap<i64, EtaInfo>> {
    let eta = EtaInfo { elapsed, median: Some(median), remaining: None, overrun: None, progress: None };
    Arc::new([(1, eta)].into())
}

/// spec §10.5：狀態、標題、repo、workflow、觸發、觸發者、分支、時間。
#[test]
fn 一列的文字與報讀名稱() {
    let world = World::showing(snapshot(vec![succeeded(1)]));
    let row = world.row(1);
    assert_eq!(row.repo_name, "octo-org/sample-app");
    let second_line =
        [&row.repo_name, &row.workflow_segment, row.trigger_separator, &row.trigger_text, &row.actor_segment];
    assert_eq!(second_line.concat(), "octo-org/sample-app · CI #41 · Commit dcf27ad · by alice");
    assert_eq!(row.start_text, "5 分鐘前");
    assert_eq!(
        row.automation_name,
        "成功，Run 1，octo-org/sample-app，CI #41，Commit dcf27ad，by alice，main，5 分鐘前"
    );
}

/// UI 用 `Rc::ptr_eq` 判斷哪幾列要重畫。
#[test]
fn 內容沒變的列沿用同一個Rc() {
    let mut world = World::showing(snapshot(vec![succeeded(1), succeeded(2)]));
    let before = [world.row(1), world.row(2)];
    let renamed = row(RunInfo { display_title: "Renamed".into(), ..run(2, "completed", Some("success")) });
    world.apply(snapshot(vec![succeeded(1), renamed]));
    assert!(Rc::ptr_eq(&before[0], &world.row(1)));
    assert!(!Rc::ptr_eq(&before[1], &world.row(2)));
    assert_eq!(world.row(2).title, "Renamed");
}

/// spec §8.2：超過預估時進度條滿格、改用 Warning 色。
#[test]
fn 進行中的已執行時間與預估每秒更新() {
    let mut world = World::new();
    let eta = eta(TimeSpan::from_mins(5), TimeSpan::from_mins(6));
    world.apply(MonitorSnapshot { eta, ..snapshot(vec![in_progress(1)]) });
    assert_eq!(world.row(1).duration_text, "已執行 5m 00s · 約剩 1m");
    assert!(world.row(1).show_progress && !world.row(1).progress_overrun);

    world.advance(TimeSpan::from_secs(61));
    let row = world.row(1);
    assert_eq!(row.duration_text, "已執行 6m 01s · 超過預估不到 1m");
    assert_eq!((row.progress_percent, row.progress_overrun), (100.0, true));
}

/// 第二階段 spec §9.3：圖示與分類不變，文字換成「取消中」。
#[test]
fn 取消中只換文字不換圖示() {
    let mut world = World::new();
    let info = CancellingInfo { accepted_at_utc: now(), force_sent: false };
    let queued = row(run(2, "queued", None));
    world.apply(MonitorSnapshot {
        cancelling: Arc::new([(1, info), (2, info)].into()),
        eta: eta(TimeSpan::from_mins(5), TimeSpan::from_mins(6)),
        ..snapshot(vec![in_progress(1), queued])
    });

    let running = world.row(1);
    assert_eq!((running.state.label.as_ref(), running.state.display), ("取消中", DisplayState::InProgress));
    assert_eq!(running.icon.ring, StatusRing::Arc);
    assert_eq!(running.duration_text, "已執行 5m 00s · 取消中");
    assert!(!running.show_progress);
    assert_eq!(world.row(2).duration_text, "取消中");
}

#[test]
fn 還沒有快照時顯示正在載入() {
    let world = World::new();
    let empty = world.view().empty_state.expect("empty state");
    assert_eq!((empty.kind, empty.title.as_str()), (EmptyStateKind::Loading, "正在載入"));
    assert!(empty.buttons.is_empty());
}

/// spec §10.11：監看中 0 個 repo 時再加一句。
#[test]
fn 沒有資料時可以開啟repo管理() {
    let mut empty = snapshot(vec![]);
    empty.loading.total = 0;
    empty.loading.completed = 0;
    let world = World::showing(empty);
    let shown = world.view().empty_state.expect("empty state");
    assert_eq!(shown.kind, EmptyStateKind::NoData);
    assert_eq!(shown.detail, "到 repo 管理看看哪些被略過");
    assert_eq!(
        shown.buttons.iter().map(|button| button.action).collect::<Vec<_>>(),
        [MainAction::OpenDialog(DialogWindow::RepoManager)]
    );
}

/// spec §15「既有資料不清空」。
#[test]
fn 離線時照常顯示既有的清單() {
    let world = World::showing(MonitorSnapshot { offline: true, ..snapshot(vec![succeeded(1)]) });
    assert_eq!(world.view().empty_state, None);
    assert_eq!(world.row_ids(), [1]);
}

/// spec §10.2：只顯示最重要的一則；關掉的不再出現，換下一則。
#[test]
fn 關掉橫幅之後顯示下一則而且不再出現() {
    let mut world = World::new();
    let notice = |kind, id| BannerInfo { notice_id: id, ..BannerInfo::new(kind, format!("notice {id}"), None) };
    let recovered =
        || MonitorSnapshot { banner: Some(notice(BannerKind::DatabaseRecovered, 7)), ..snapshot(vec![succeeded(1)]) };
    world.main.show_background_error(notice(BannerKind::UnexpectedError, 8));
    world.apply(recovered());
    assert_eq!(world.view().banner.expect("banner").text, "notice 7");

    world.main.dismiss_banner();
    world.apply(recovered());
    let banner = world.view().banner.expect("banner");
    assert_eq!((banner.text.as_str(), banner.dismiss_label), ("notice 8", Some("關閉")));
    world.main.dismiss_banner();
    assert_eq!(world.view().banner, None);
}

#[test]
fn 未登入的橫幅不能關掉() {
    let mut world = World::new();
    let banner = Some(BannerInfo::new(BannerKind::Unauthorized, "not signed in", None));
    world.apply(MonitorSnapshot { banner, ..snapshot(vec![]) });
    world.main.dismiss_banner();
    let banner = world.view().banner.expect("banner");
    assert_eq!(banner.dismiss_label, None);
    assert_eq!(banner.buttons.iter().map(|button| button.text).collect::<Vec<_>>(), ["重新檢查", "開啟設定"]);
}
