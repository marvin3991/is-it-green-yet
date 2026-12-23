use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use iigy_core::discovery::SkipReason;
use iigy_core::engine::RepoStatusRow;
use iigy_core::models::{RepoCategory, RepoInfo, RepoOverride};
use iigy_presenter::dialogs::{Key, Modifiers};
use iigy_presenter::repo_manager_view_model::{
    NAME_MIN_WIDTH, RepoListWidth, RepoManagerEffect, RepoManagerWindow, RepoRowView, column_labels,
};

use super::settings_world::{SettingsWorld, repo_snapshot};

const MUTED: RepoOverride = RepoOverride { muted: true, force_included: false };
const FORCED: RepoOverride = RepoOverride { muted: false, force_included: true };

fn repo(id: i64, full_name: &str) -> RepoStatusRow {
    RepoStatusRow {
        repo: Arc::new(RepoInfo {
            id,
            full_name: full_name.to_owned(),
            name: full_name.to_owned(),
            owner_id: 1,
            owner_login: "octo-org".to_owned(),
            owner_type: "Organization".to_owned(),
            is_private: false,
            is_fork: false,
            is_archived: false,
            is_disabled: false,
            default_branch: "main".to_owned(),
            html_url: format!("https://github.com/{full_name}"),
            pushed_at: None,
            category: RepoCategory::Organization,
        }),
        monitored: true,
        reason: SkipReason::None,
        can_force_include: false,
        override_: RepoOverride::NONE,
        problem_note: None,
    }
}

/// 太久沒有更新而略過，可以強制納入。
fn stale(id: i64, full_name: &str) -> RepoStatusRow {
    RepoStatusRow { monitored: false, reason: SkipReason::Stale, can_force_include: true, ..repo(id, full_name) }
}

fn open(world: &SettingsWorld) -> RepoManagerWindow {
    RepoManagerWindow::new(world.feed.clone(), || {})
}

fn row(window: &RepoManagerWindow, id: i64) -> Rc<RepoRowView> {
    window.view().rows.into_iter().find(|row| row.repo_id == id).expect("a visible row")
}

fn ids(window: &RepoManagerWindow) -> Vec<i64> {
    window.view().rows.iter().map(|row| row.repo_id).collect()
}

fn publish(world: &SettingsWorld, window: &mut RepoManagerWindow, repos: Vec<RepoStatusRow>) {
    world.feed.publish(&repo_snapshot(repos, true));
    window.apply_incoming_snapshot();
}

#[test]
fn 一打開就有最新的清單() {
    let world = SettingsWorld::new();
    world.feed.publish(&repo_snapshot(vec![repo(1, "octo-org/a"), stale(2, "octo-org/b")], true));

    let window = open(&world);

    assert_eq!(ids(&window), [1, 2]);
    assert_eq!(window.view().count_text, "共 2 個 repo · 監看中 1 · 略過 1");
    // 請引擎抓清單 B 的指令由開啟視窗的那一層送。
    assert!(world.take_calls().is_empty());
}

#[test]
fn 還沒有快照或還沒抓完清單時寫正在載入() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    assert_eq!((window.view().empty_text.as_str(), window.view().count_text.as_str()), ("正在載入", ""));

    world.feed.publish(&repo_snapshot(Vec::new(), false));
    window.apply_incoming_snapshot();
    assert_eq!(window.view().empty_text, "正在載入");

    publish(&world, &mut window, Vec::new());
    assert_eq!(window.view().empty_text, "沒有看得到的 repo。");
    assert!(window.view().has_empty_state());

    publish(&world, &mut window, vec![repo(1, "octo-org/a")]);
    window.set_search_text("找不到");
    assert_eq!(window.view().empty_text, "沒有符合條件的 repo。");
}

#[test]
fn 開著的期間收到快照通知_套用後內容沒變的列沿用同一份() {
    let world = SettingsWorld::new();
    let woken = Arc::new(AtomicUsize::new(0));
    let count = woken.clone();
    let mut window = RepoManagerWindow::new(world.feed.clone(), move || {
        count.fetch_add(1, Ordering::SeqCst);
    });
    publish(&world, &mut window, vec![repo(1, "octo-org/a"), repo(2, "octo-org/b")]);
    let (first, second) = (row(&window, 1), row(&window, 2));

    let changed = RepoStatusRow { problem_note: Some("權限不足".to_owned()), ..repo(2, "octo-org/b") };
    publish(&world, &mut window, vec![repo(1, "octo-org/a"), changed]);

    assert_eq!(woken.load(Ordering::SeqCst), 2);
    assert!(Rc::ptr_eq(&first, &row(&window, 1)));
    assert!(!Rc::ptr_eq(&second, &row(&window, 2)));
    assert_eq!(row(&window, 2).reason_text, "權限不足");
}

#[test]
fn 視窗關閉之後不再收到通知() {
    let world = SettingsWorld::new();
    let woken = Arc::new(AtomicUsize::new(0));
    let count = woken.clone();
    let window = RepoManagerWindow::new(world.feed.clone(), move || {
        count.fetch_add(1, Ordering::SeqCst);
    });

    drop(window);
    world.feed.publish(&repo_snapshot(Vec::new(), true));

    assert_eq!(woken.load(Ordering::SeqCst), 0);
}

/// `SetOverride` 是整筆覆寫：快照回來之前再按另一顆按鈕，要帶著前一次的變更。
#[test]
fn 快照回來前連按兩顆按鈕_後一個指令帶著前一個的變更() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    publish(&world, &mut window, vec![stale(1, "octo-org/a")]);
    world.take_calls();

    window.toggle_force(1);
    window.toggle_mute(1);

    assert_eq!(
        world.take_calls(),
        ["post SetOverride 1 muted=false forced=true", "post SetOverride 1 muted=true forced=true"]
    );
    let shown = row(&window, 1);
    assert_eq!((shown.mute_button_text.as_str(), shown.force_button_text.as_str()), ("取消靜音", "取消強制納入"));
}

#[test]
fn 只反映了前一個指令的快照不蓋掉送出中的值_全部反映之後以快照為準() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    publish(&world, &mut window, vec![stale(1, "octo-org/a")]);
    window.toggle_force(1);
    window.toggle_mute(1);

    publish(&world, &mut window, vec![RepoStatusRow { override_: FORCED, ..stale(1, "octo-org/a") }]);
    assert_eq!(row(&window, 1).mute_button_text, "取消靜音");

    let both = RepoOverride { muted: true, force_included: true };
    publish(&world, &mut window, vec![RepoStatusRow { override_: both, ..stale(1, "octo-org/a") }]);
    assert_eq!(row(&window, 1).mute_button_text, "取消靜音");

    // 之後別的地方（主清單的「靜音此 repo」）改了，照快照。
    publish(&world, &mut window, vec![stale(1, "octo-org/a")]);
    assert_eq!(row(&window, 1).mute_button_text, "靜音");
}

/// 連按兩次等於沒變：送出中的值和快照相同，換語言時就視為已經反映，之後一律以快照為準（同 C# 版）。
#[test]
fn 反悔之後換語言_以之後的快照為準() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    publish(&world, &mut window, vec![repo(1, "octo-org/a")]);
    let muted = || vec![RepoStatusRow { override_: MUTED, ..repo(1, "octo-org/a") }];

    window.toggle_mute(1);
    window.toggle_mute(1);
    publish(&world, &mut window, muted());
    assert_eq!(row(&window, 1).mute_button_text, "靜音");

    publish(&world, &mut window, vec![repo(1, "octo-org/a")]);
    window.toggle_mute(1);
    window.toggle_mute(1);
    window.refresh_language();
    publish(&world, &mut window, muted());
    assert_eq!(row(&window, 1).mute_button_text, "取消靜音");
}

#[test]
fn 不能強制納入時不送指令_已經不見的repo也不送() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    publish(&world, &mut window, vec![repo(1, "octo-org/a")]);
    world.take_calls();

    window.toggle_force(1);
    window.toggle_force(7);
    window.toggle_mute(7);

    assert!(world.take_calls().is_empty());
    let shown = row(&window, 1);
    assert!(!shown.can_toggle_force);
    assert_eq!(shown.force_tooltip.as_deref(), Some("已在監看中，不需要強制納入"));
}

/// 命中「封存」等救不回來的規則時不能強制納入，但殘留的強制納入要能取消。
#[test]
fn 殘留的強制納入可以取消() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    let archived = RepoStatusRow { can_force_include: false, reason: SkipReason::Archived, ..stale(1, "octo-org/a") };
    publish(&world, &mut window, vec![RepoStatusRow { override_: FORCED, ..archived }]);
    world.take_calls();
    assert_eq!(row(&window, 1).force_tooltip, None);

    window.toggle_force(1);

    assert_eq!(world.take_calls(), ["post SetOverride 1 muted=false forced=false"]);
    assert_eq!(row(&window, 1).force_tooltip.as_deref(), Some("已封存，不能強制納入"));
}

#[test]
fn 按下靜音後強制納入立刻停用_取消靜音後不寫不正確的原因() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    publish(&world, &mut window, vec![stale(1, "octo-org/a")]);

    window.toggle_mute(1);
    assert_eq!(row(&window, 1).force_tooltip.as_deref(), Some("已靜音：取消靜音即可，不需要強制納入"));

    let muted = RepoStatusRow {
        reason: SkipReason::Muted,
        can_force_include: false,
        override_: MUTED,
        ..stale(1, "octo-org/a")
    };
    publish(&world, &mut window, vec![muted]);
    window.toggle_mute(1);
    let shown = row(&window, 1);
    assert_eq!((shown.can_toggle_force, shown.force_tooltip.as_deref()), (false, None));
}

#[test]
fn 報讀名稱帶repo名稱_沒有原因時不留空的一段() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    publish(&world, &mut window, vec![repo(1, "octo-org/a_b"), stale(2, "octo-org/c")]);

    let (monitored, skipped) = (row(&window, 1), row(&window, 2));

    assert_eq!(monitored.automation_name, "octo-org/a_b，組織，監看中");
    assert_eq!(monitored.mute_automation_name, "靜音 octo-org/a_b");
    assert_eq!(skipped.automation_name, format!("octo-org/c，組織，略過，{}", skipped.reason_text));
    assert_eq!(skipped.force_automation_name, "強制納入 octo-org/c");
}

#[test]
fn 搜尋與只看略過一起套用_數量不受影響() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    publish(
        &world,
        &mut window,
        vec![repo(1, "octo-org/App"), stale(2, "octo-org/app-old"), stale(3, "octo-org/tools")],
    );

    window.set_search_text("  APP ");
    assert_eq!(ids(&window), [1, 2]);
    window.set_skipped_only(true);
    assert_eq!(ids(&window), [2]);
    window.set_search_text("");
    assert_eq!(ids(&window), [2, 3]);
    assert!(window.view().is_search_empty());

    assert_eq!(window.view().count_text, "共 3 個 repo · 監看中 1 · 略過 2");
}

#[test]
fn esc先清空搜尋再關閉_焦點不在搜尋框時直接關閉() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    window.set_search_text("app");

    assert_eq!(window.key_pressed(Key::Escape, Modifiers::NONE, true), Some(RepoManagerEffect::ClearSearch));
    assert!(window.view().is_search_empty());
    assert_eq!(window.key_pressed(Key::Escape, Modifiers::NONE, true), Some(RepoManagerEffect::Close));

    window.set_search_text("app");
    assert_eq!(window.key_pressed(Key::Escape, Modifiers::NONE, false), Some(RepoManagerEffect::Close));
    assert_eq!(window.view().search_text, "app");
}

#[test]
fn ctrl_f到搜尋框_其他按鍵照常處理() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    let shift = Modifiers { shift: true, ..Modifiers::NONE };

    assert_eq!(window.key_pressed(Key::F, Modifiers::CONTROL, false), Some(RepoManagerEffect::FocusSearch));
    assert_eq!(window.key_pressed(Key::F, Modifiers::NONE, false), None);
    assert_eq!(window.key_pressed(Key::F, Modifiers { shift: true, ..Modifiers::CONTROL }, false), None);
    assert_eq!(window.key_pressed(Key::Escape, shift, true), None);
    assert_eq!(window.key_pressed(Key::Enter, Modifiers::NONE, true), None);
}

/// design-notes「repo 管理頁的窄版」：名稱欄能用的寬度剛好 160 還是寬版。
#[test]
fn 名稱欄比門檻窄才用窄版_捲軸一律扣掉() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    let others = RepoListWidth { list: 0.0, list_padding: 4.0, scroll_bar: 10.0, row_chrome: 22.0, columns: 280.0 };
    let edge = NAME_MIN_WIDTH + 4.0 + 10.0 + 22.0 + 280.0;
    assert!(!window.compact_rows());

    window.list_resized(RepoListWidth { list: edge, ..others });
    assert!(!window.compact_rows());
    window.list_resized(RepoListWidth { list: edge - 1.0, ..others });
    assert!(window.compact_rows());

    // 還沒排版時維持原狀。
    window.list_resized(others);
    assert!(window.compact_rows());

    // 換成比較短的語言，四欄變窄。
    window.list_resized(RepoListWidth { list: edge - 1.0, columns: 200.0, ..others });
    assert!(!window.compact_rows());
}

#[test]
fn 列的最大寬度跟著清單的可見寬度() {
    let world = SettingsWorld::new();
    let mut window = open(&world);
    assert_eq!(window.row_max_width(), None);

    window.viewport_resized(700.0);
    window.viewport_resized(0.0);
    assert_eq!(window.row_max_width(), Some(700.0));
    window.viewport_resized(435.0);
    assert_eq!(window.row_max_width(), Some(435.0));
}

/// 欄寬只跟語言有關：畫面上可能出現的每一種文字都要在裡面。
#[test]
fn 四欄的文字包含每一種可能() {
    let [categories, statuses, mutes, forces] = column_labels();
    assert_eq!(categories, ["自己的", "組織", "協作", "fork"]);
    assert_eq!(statuses, ["監看中", "略過"]);
    assert_eq!(mutes, ["靜音", "取消靜音"]);
    assert_eq!(forces, ["強制納入", "取消強制納入"]);
}

#[test]
fn 窄版的門檻同csharp版的xaml() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../src/IsItGreenYet.App/Themes/Controls.xaml");
    let xaml = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let (_, rest) = xaml.split_once("x:Key=\"Size.RepoRow.NameMinWidth\">").expect("the threshold");
    let value: f64 = rest.split('<').next().and_then(|value| value.parse().ok()).expect("a number");
    assert_eq!(value, NAME_MIN_WIDTH);
}
