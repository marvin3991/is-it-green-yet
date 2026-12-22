//! TrayIconController.cs、TrayIconFactory.cs（C# 版沒有測試）；spec §7.3、§7.4、§12。截短規則另外和 C# 版逐行比對（`golden_tray`）。

use iigy_core::models::ConnectionIssue;
use iigy_core::time::TimeSpan;
use iigy_presenter::tray::{
    BADGE, MAX_TOOLTIP_LENGTH, TrayAction, TrayIconController, TrayMenuEntry, TrayUpdate, fit_tooltip, icon_frame,
};
use iigy_test_support::{ManualClock, TAIPEI};

use crate::snapshots::{snapshot, summary, updated_at};

fn controller() -> TrayIconController {
    TrayIconController::new(ManualClock::with_offset(updated_at() + TimeSpan::from_mins(3), TAIPEI))
}

#[test]
fn 加入系統匣時只有名稱沒有角標() {
    // Windows 11 把加入當下的說明文字記成圖示的名稱。
    let mut tray = controller();

    assert_eq!((tray.tooltip(), tray.badge()), ("IsItGreenYet", false));
    // 還沒有快照時換語言不改。
    assert_eq!(tray.refresh_language(), TrayUpdate::default());
}

#[test]
fn 快照換成狀態文字_時間是本地時區() {
    let mut tray = controller();

    let update = tray.apply_snapshot(&snapshot(summary(2, 1, ConnectionIssue::NONE), None));

    let text = "IsItGreenYet\n2 進行中 · 1 失敗 · 更新於 10:07";
    assert_eq!(update, TrayUpdate { badge: None, tooltip: Some(text.to_owned()) });
    assert_eq!(tray.tooltip(), text);
}

#[test]
fn 還沒更新過() {
    let mut tray = controller();
    let mut never = snapshot(summary(0, 0, ConnectionIssue::NONE), None);
    never.last_updated_utc = None;

    let _ = tray.apply_snapshot(&never);

    assert_eq!(tray.tooltip(), "IsItGreenYet\n0 進行中 · 0 失敗 · 尚未更新");
}

#[test]
fn 有連線問題才有角標_只回報有變的部分() {
    let mut tray = controller();
    let ok = snapshot(summary(0, 0, ConnectionIssue::NONE), None);
    let offline = snapshot(summary(0, 0, ConnectionIssue::OFFLINE), Some("離線"));
    let _ = tray.apply_snapshot(&ok);

    assert_eq!(tray.apply_snapshot(&ok), TrayUpdate::default());

    let update = tray.apply_snapshot(&offline);
    assert_eq!(update.badge, Some(true));
    assert!(update.tooltip.unwrap().ends_with("\n離線"));
    assert!(tray.badge());

    // 原因行變了、角標沒變。
    let renamed = snapshot(summary(0, 0, ConnectionIssue::OFFLINE), Some("離線（重試中）"));
    let update = tray.apply_snapshot(&renamed);
    assert_eq!(update.badge, None);
    assert!(update.tooltip.is_some());

    assert_eq!(tray.apply_snapshot(&ok).badge, Some(false));
}

#[test]
fn 選單的項目與動作() {
    fn items(is_paused: bool) -> Vec<(&'static str, Option<TrayAction>)> {
        TrayIconController::menu(is_paused)
            .into_iter()
            .map(|entry| match entry {
                TrayMenuEntry::Item { text, action } => (text, Some(action)),
                TrayMenuEntry::Separator => ("-", None),
            })
            .collect()
    }

    let expected = [
        ("開啟", Some(TrayAction::Open)),
        ("-", None),
        ("立即刷新", Some(TrayAction::Refresh)),
        ("暫停自動更新", Some(TrayAction::TogglePause)),
        ("-", None),
        ("repo 管理", Some(TrayAction::RepoManager)),
        ("設定", Some(TrayAction::Settings)),
        ("開啟資料夾", Some(TrayAction::OpenFolder)),
        ("-", None),
        ("結束", Some(TrayAction::Exit)),
    ];
    assert_eq!(items(false), expected);

    let paused = items(true);
    assert_eq!(paused[3], ("恢復自動更新", Some(TrayAction::TogglePause)));
    assert_eq!(paused.iter().zip(&expected).filter(|(left, right)| left != right).count(), 1);
}

#[test]
fn 太長時先截短原因行() {
    let summary = summary(2, 0, ConnectionIssue::OFFLINE);
    let line = "離線 · ".repeat(40);

    let text = fit_tooltip(&summary, Some(updated_at()), Some(&line));

    assert_eq!(text.encode_utf16().count(), MAX_TOOLTIP_LENGTH - 1);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(&lines[..2], ["IsItGreenYet", "2 進行中 · 0 失敗 · 更新於 02:07"]);
    // 截斷處剛好在分隔的地方：分隔去掉，才接省略號。
    assert!(lines[2].ends_with("離線…"), "{}", lines[2]);
}

#[test]
fn 不把emoji切成兩半() {
    let summary = summary(0, 0, ConnectionIssue::OFFLINE);
    for padding in 0..2 {
        let line = format!("{}{}", "x".repeat(padding), "😀".repeat(80));

        let text = fit_tooltip(&summary, Some(updated_at()), Some(&line));

        assert!(text.encode_utf16().count() <= MAX_TOOLTIP_LENGTH);
        assert!(text.ends_with("😀…"), "{text}");
    }
}

#[test]
fn 角標貼齊右下角() {
    assert_eq!((BADGE.ring.x + BADGE.ring.radius, BADGE.ring.y + BADGE.ring.radius), (32.0, 32.0));
    // 含圓頭後直線佔 18–24、點佔 26–29。
    let cap = BADGE.mark_stroke / 2.0;
    assert_eq!((BADGE.mark_top - cap, BADGE.mark_bottom + cap), (18.0, 24.0));
    let dot = BADGE.mark_dot;
    assert_eq!((dot.y - dot.radius, dot.y + dot.radius), (26.0, 29.0));
}

#[test]
fn 圖示取大小最接近的一格() {
    let frames = [16, 20, 24, 32, 256];
    for (size, expected) in [(16, 0), (20, 1), (24, 2), (28, 2), (29, 3), (40, 3), (1, 0), (300, 4)] {
        assert_eq!(icon_frame(&frames, size), Some(expected), "{size}");
    }
    assert_eq!(icon_frame(&[], 16), None);
}
