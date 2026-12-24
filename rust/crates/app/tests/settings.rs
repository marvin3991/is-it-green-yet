//! 設定頁：滑鼠、鍵盤與報讀軟體做的每一件事怎麼進到畫面邏輯，結果怎麼回到畫面上。

#[path = "support/mod.rs"]
mod support;

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use iigy_app::app_window::{WindowId, WindowNotice};
use iigy_app::events::{Event, Opener};
use iigy_app::outside::Outside;
use iigy_app::ui::{self, SettingsItem};
use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::localization::AppLanguage;
use iigy_core::models::{AppSettings, AuthMode, ConnectionIssue};
use iigy_presenter::app_host::HostEvent;
use iigy_presenter::settings_view_model::{SettingsControl, SettingsEffect};
use iigy_test_support::Reply;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Global, LogicalSize};
use support::headless;
use support::picture::{Picture, luminance};
use support::settings::{FakeHost, PAT, account};
use support::settings_app::{SettingsStage, account_reply, refused};

const BUTTON: AccessibleRole = AccessibleRole::Button;
const CHECK_BOX: AccessibleRole = AccessibleRole::Checkbox;
const RADIO: AccessibleRole = AccessibleRole::RadioButton;
const FIELD: AccessibleRole = AccessibleRole::TextInput;

fn opened() -> SettingsStage {
    SettingsStage::opened(|_| {})
}

fn opened_with_pat() -> SettingsStage {
    SettingsStage::opened(|settings| settings.auth_mode = AuthMode::Pat)
}

/// 每個元件的角色，依 Tab 的順序。
fn role(control: SettingsControl) -> AccessibleRole {
    match control {
        SettingsControl::GhCli
        | SettingsControl::Pat
        | SettingsControl::English
        | SettingsControl::TraditionalChinese => RADIO,
        SettingsControl::PatBox
        | SettingsControl::FailureToastSeconds
        | SettingsControl::SuccessToastSeconds
        | SettingsControl::LogTailLines => FIELD,
        SettingsControl::TitleClose
        | SettingsControl::CheckConnection
        | SettingsControl::ClearPat
        | SettingsControl::OpenDataFolder
        | SettingsControl::ProjectLink
        | SettingsControl::Notices
        | SettingsControl::Cancel
        | SettingsControl::Save => BUTTON,
        _ => CHECK_BOX,
    }
}

// ── 焦點 ────────────────────────────────────────────────────────────────

/// 按 Tab 走一圈，記下每一站。
fn tour(stage: &SettingsStage, backwards: bool) -> Vec<SettingsItem> {
    let mut stops = Vec::new();
    loop {
        if backwards {
            stage.press_with(&[Key::Shift], Key::Backtab);
        } else {
            stage.press(Key::Tab);
        }
        let stop = stage.focused();
        if stops.first() == Some(&stop) {
            return stops;
        }
        stops.push(stop);
        assert!(stops.len() <= SettingsControl::TAB_ORDER.len(), "{stops:?}");
    }
}

/// .slint 的名稱和畫面邏輯的一樣，直接比名稱。
fn names(items: &[SettingsItem]) -> Vec<String> {
    items.iter().map(|item| format!("{item:?}")).collect()
}

#[test]
fn tab的順序同畫面邏輯_停用的不停_繞一圈() {
    let stage = opened_with_pat();
    assert_eq!(stage.focused(), SettingsItem::None, "一開始焦點在視窗本身");
    let expected: Vec<String> = SettingsControl::TAB_ORDER.iter().map(|control| format!("{control:?}")).collect();
    let stops = tour(&stage, false);
    assert_eq!(names(&stops), expected);

    stage.press(Key::Escape);
    let stage = opened();
    let without_pat: Vec<String> = expected.iter().filter(|name| *name != "PatBox").cloned().collect();
    let mut backwards = names(&tour(&stage, true));
    backwards.reverse();
    // 從視窗本身往回走，第一站是最後一個。
    assert_eq!(backwards, without_pat);
}

/// 焦點移到看不見的元件時捲過去，剛好看得到為止（捲動的位置同 C# 版量到的）。
#[test]
fn 焦點帶著捲動_每一站都看得到() {
    let stage = opened_with_pat();
    let ui = stage.ui();
    for control in SettingsControl::TAB_ORDER {
        stage.press(Key::Tab);
        let element = stage.find(role(control), &control.label());
        let (top, height) = (element.absolute_position().y, element.size().height);
        let fixed = matches!(control, SettingsControl::TitleClose | SettingsControl::Cancel | SettingsControl::Save);
        let visible = if fixed { 0.0..=560.0 } else { 44.0..=505.5 };
        assert!(visible.contains(&top) && visible.contains(&(top + height)), "{control:?}：{top}＋{height}");
        match control {
            SettingsControl::IncludeCollaboratorRepos => assert_eq!(ui.get_scrolled(), 0.0),
            // 用中的輸入框高 35、按鈕高 37。
            SettingsControl::FailureToastSeconds => assert_eq!(ui.get_scrolled(), 199.0),
            SettingsControl::OpenDataFolder => assert_eq!(ui.get_scrolled(), 921.0),
            SettingsControl::Notices => assert_eq!(ui.get_scrolled(), 983.0),
            _ => {}
        }
    }
}

/// Slint 每次視窗變成用中時照 Windows 的「動畫效果」重設；之後焦點帶著捲動還是要馬上到位。
#[test]
fn 切回來之後捲動也沒有動畫() {
    let stage = opened();
    i_slint_backend_testing::set_motion_preference(i_slint_backend_testing::MotionPreference::NoPreference);
    stage.set_active(true);
    let ui = stage.ui();
    ui.invoke_focus_item(SettingsItem::Notices, false);
    assert_eq!(ui.get_scrolled(), 983.0);
}

#[test]
fn 方向鍵移到旁邊的元件_輸入框自己用() {
    let stage = opened_with_pat();
    stage.focus(SettingsItem::GhCli);
    let go = |key: Key, expected: SettingsItem| {
        stage.press(key);
        assert_eq!(stage.focused(), expected, "{key:?}");
    };
    go(Key::RightArrow, SettingsItem::Pat);
    go(Key::RightArrow, SettingsItem::Pat);
    go(Key::LeftArrow, SettingsItem::GhCli);
    go(Key::UpArrow, SettingsItem::TitleClose);
    go(Key::UpArrow, SettingsItem::TitleClose);
    go(Key::DownArrow, SettingsItem::GhCli);
    go(Key::DownArrow, SettingsItem::CheckConnection);
    go(Key::UpArrow, SettingsItem::GhCli);
    go(Key::DownArrow, SettingsItem::CheckConnection);
    go(Key::DownArrow, SettingsItem::PatBox);
    // 輸入框：上下不離開，左右移動插入點。
    go(Key::DownArrow, SettingsItem::PatBox);
    go(Key::RightArrow, SettingsItem::PatBox);
    assert_eq!(stage.view().draft.auth_mode, AuthMode::Pat, "只移動焦點，不改選擇");

    stage.focus(SettingsItem::Notices);
    stage.press(Key::DownArrow);
    assert_eq!(stage.focused(), SettingsItem::Cancel);
    stage.press(Key::RightArrow);
    assert_eq!(stage.focused(), SettingsItem::Save);
    // 帶著 Ctrl 的不算。
    stage.press_with(&[Key::Control], Key::LeftArrow);
    assert_eq!(stage.focused(), SettingsItem::Save);
    stage.press(Key::UpArrow);
    assert_eq!(stage.focused(), SettingsItem::Notices);

    // 停用的跳過去：gh CLI 模式下 PAT 輸入框不能用。
    let stage = opened();
    stage.focus(SettingsItem::CheckConnection);
    stage.press(Key::DownArrow);
    assert_eq!(stage.focused(), SettingsItem::ClearPat);
    stage.press(Key::LeftArrow);
    assert_eq!(stage.focused(), SettingsItem::ClearPat);
}

/// 強調色按鈕左緣中間是不是焦點框的顏色。
fn has_ring(window: &impl ComponentHandle, button: &ElementHandle) -> bool {
    const RING: [u8; 3] = [0xF2, 0xF5, 0xF7];
    Picture::of(window).at(button.absolute_position().x as u32, headless::center(button).1 as u32) == RING
}

/// 方向鍵移到的連結與「儲存」也看得到焦點框（程式設定焦點時不畫，同 FocusVisualStyle）。
#[test]
fn 方向鍵移到的連結有焦點框() {
    let stage = opened();
    let ring = |stage: &SettingsStage| has_ring(&stage.ui(), &stage.find(BUTTON, "儲存"));
    stage.focus(SettingsItem::Save);
    assert!(!ring(&stage));
    stage.press(Key::LeftArrow);
    stage.press(Key::RightArrow);
    assert!(ring(&stage));
}

#[test]
fn 翻頁鍵捲動內容_焦點不動() {
    let stage = opened();
    let ui = stage.ui();
    // 焦點在視窗本身時不捲（同 ScrollViewer 收不到）。
    stage.press(Key::PageDown);
    assert_eq!(ui.get_scrolled(), 0.0);

    stage.focus(SettingsItem::IncludeForks);
    stage.press(Key::PageDown);
    assert_eq!(ui.get_scrolled(), 460.0, "看得見的高度");
    stage.press_with(&[Key::Control], Key::End);
    assert_eq!(ui.get_scrolled(), 995.0);
    stage.press(Key::PageUp);
    assert_eq!(ui.get_scrolled(), 535.0);
    stage.press_with(&[Key::Control], Key::Home);
    assert_eq!(ui.get_scrolled(), 0.0);
    assert_eq!(stage.focused(), SettingsItem::IncludeForks);
}

/// 拖過捲軸之後，用別的方法捲動時拇指還是跟著走。
#[test]
fn 捲軸拖過之後仍跟著內容() {
    const THUMB: f32 = 698.0;
    let stage = opened();
    let ui = stage.ui();
    let window = ui.window();
    let at = |y: f32| slint::LogicalPosition::new(THUMB, y);
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerMoved { position: at(60.0) });
    window.dispatch_event(WindowEvent::PointerPressed { position: at(60.0), button });
    window.dispatch_event(WindowEvent::PointerMoved { position: at(560.0) });
    window.dispatch_event(WindowEvent::PointerReleased { position: at(560.0), button });
    headless::settle();
    assert_eq!(ui.get_scrolled(), 995.0, "拖到最下面");

    /// 視窗的底色：軌道上沒有拇指的地方。
    const TRACK: [u8; 3] = [0x12, 0x17, 0x1C];
    let has_thumb = |y: u32| Picture::of(&ui).at(THUMB as u32, y) != TRACK;
    assert!(has_thumb(480) && !has_thumb(60));
    // 滾輪往上捲，滑鼠先在內容上，再在捲軸上。
    let area = ElementHandle::find_by_element_id(&ui, "SettingsDialog::area").next().expect("the page");
    let step = headless::wheel_step(area.size().height);
    headless::wheel(&ui, 300.0, 300.0, -1.0);
    assert_eq!(ui.get_scrolled(), 995.0 - step, "直接到位，沒有動畫");
    headless::wheel(&ui, THUMB, 300.0, -0.5);
    assert_eq!(ui.get_scrolled(), 995.0 - 1.5 * step);
    headless::wheel(&ui, THUMB, 300.0, -100.0);
    assert_eq!(ui.get_scrolled(), 0.0);
    assert!(has_thumb(60) && !has_thumb(480), "拇指跟著回到最上面");
}

// ── 畫面 ────────────────────────────────────────────────────────────────

/// 視窗比內容高（最大化）：內容照原本的間距排在上面，不會被拉開。
#[test]
fn 視窗很高時內容不會被拉開() {
    let stage = opened();
    let ui = stage.ui();
    let place = |label: &str| stage.find(BUTTON, label).absolute_position().y;
    ui.window().set_size(LogicalSize::new(720.0, 1555.0));
    stage.settle();
    let fits = place("開啟資料夾");
    ui.window().set_size(LogicalSize::new(720.0, 1900.0));
    stage.settle();
    assert_eq!(place("開啟資料夾"), fits);
}

/// 整頁不必捲動時，每個元件的上緣（參考圖 settings-full-720 量到的）。名稱接錯、少一個間距都會對不上。
#[test]
fn 每個元件的位置同參考圖() {
    use SettingsControl::*;
    const TOPS: [(SettingsControl, f32); 27] = [
        (TitleClose, 5.0),
        (GhCli, 107.0),
        (Pat, 107.0),
        (CheckConnection, 191.0),
        (PatBox, 259.0),
        (ClearPat, 259.0),
        (IgnoreGhTokenEnv, 339.0),
        (IncludeForks, 430.0),
        (IncludeCollaboratorRepos, 462.0),
        (NotifyTrackedFailure, 553.0),
        (NotifyMyRunSuccess, 585.0),
        (NotifyWatchedRunDone, 617.0),
        (FailureToastSeconds, 669.0),
        (SuccessToastSeconds, 734.0),
        (LogTailLines, 858.0),
        (AllowWriteActions, 962.0),
        (RunAtStartup, 1085.0),
        (MinimizeToTray, 1117.0),
        (AlwaysOnTop, 1149.0),
        (CheckForUpdates, 1181.0),
        (English, 1272.0),
        (TraditionalChinese, 1272.0),
        (OpenDataFolder, 1389.0),
        (ProjectLink, 1454.0),
        (Notices, 1474.0),
        (Cancel, 1506.0),
        (Save, 1506.0),
    ];
    let settings = FakeHost::new(AppLanguage::TraditionalChinese).open(720.0, 1555.0);
    if !headless::has_font("Consolas") || !headless::has_font("Microsoft JhengHei UI") {
        println!("這台電腦沒有 Consolas 或微軟正黑體 UI，行高不同，跳過");
        return;
    }
    let ui = settings.window.ui();
    let mut left = 0.0;
    for ((control, top), expected) in TOPS.into_iter().zip(SettingsControl::TAB_ORDER) {
        assert_eq!(control, expected);
        let label = control.label();
        let mut found = ElementHandle::find_by_accessible_label(ui, &label);
        let element = found.find(|element| element.accessible_role() == Some(role(control))).unwrap();
        let position = element.absolute_position();
        assert_eq!(position.y, top, "{control:?}");
        // 同一排的第二個在右邊。
        if matches!(control, Pat | ClearPat | TraditionalChinese | Save) {
            assert!(position.x > left, "{control:?}");
        }
        left = position.x;
    }
    // 內容剛好放得下，沒有捲軸。
    assert_eq!(headless::dead_areas(ui), [""; 0]);
    ui.invoke_scroll_to(100.0);
    assert_eq!(ui.get_scrolled(), 0.0);
}

#[test]
fn 說明文字放在自己的位置_錯誤是紅字() {
    const DANGER: [u8; 3] = [0xFF, 0x7B, 0x79];
    let stage = opened();
    let result = iigy_core::engine::ConnectionCheckResult {
        ok: true,
        login: Some("octocat".to_owned()),
        visible_repos: 12,
        private_repos: 3,
        scopes_note: None,
        message: "看得到 12 個 repo（其中私有 3 個）".to_owned(),
    };
    stage.change(|app| {
        let settings = app.ui.settings.as_mut().unwrap();
        let Some(SettingsEffect::CheckConnection(request)) = settings.logic.press(SettingsControl::CheckConnection)
        else {
            panic!("a request")
        };
        settings.logic.finish_check_connection(&app.host, request.id, Ok(result));
    });
    stage.send(Event::LinkOpened(Opener::Settings, refused()));
    let top = |text: &str| stage.find(AccessibleRole::Text, text).absolute_position().y;
    let account = format!("目前登入：{}", stage.view().account_text);
    let order = [
        top(&account),
        top("token 來源：沒有可用的 token"),
        headless::center(&stage.find(BUTTON, "檢查連線")).1,
        top("看得到 12 個 repo（其中私有 3 個）"),
        top("X-OAuth-Scopes 判讀：沒有需要提示的問題"),
        headless::center(&stage.find(FIELD, "PAT")).1,
        top(stage.view().pat_hint),
        headless::center(&stage.find(CHECK_BOX, "執行 gh 時忽略 GH_TOKEN／GITHUB_TOKEN 環境變數")).1,
        top(&stage.messages().0),
    ];
    assert!(order.is_sorted_by(|above, below| above < below), "{order:?}");

    let red = |stage: &SettingsStage| Picture::of(&stage.ui()).area(13, 506, 560, 50).filter(|p| *p == DANGER).count();
    assert!(red(&stage) > 0);
    assert_eq!(red(&opened()), 0);
}

/// Slint 的不透明度是每一塊各自疊上去：不處理的話，停用時的勾幾乎看不見、框線比填色亮。
#[test]
fn 停用的核取方塊看得出有勾() {
    let stage = opened_with_pat();
    stage.click(FIELD, "PAT");
    stage.type_text(PAT);
    stage.press(Key::Return);
    assert!(!stage.view().can_edit);
    let position = stage.find(CHECK_BOX, "關閉時收到系統匣").absolute_position();
    let (x, y) = (position.x as u32, position.y as u32);
    let picture = Picture::of(&stage.ui());
    let fill = luminance(picture.at(x + 10, y + 2));
    // 圓角外面是卡片的底色，和勾差不多暗，所以只看裡面。
    let darkest = picture.area(x + 4, y + 4, 12, 12).map(luminance).fold(f64::MAX, f64::min);
    let brightest = picture.area(x, y, 20, 20).map(luminance).fold(0.0, f64::max);
    // 填色大約 81，勾大約 26（底色與深色各占一部分）。
    assert!((75.0..90.0).contains(&fill), "{fill}");
    assert!(darkest < 35.0, "{darkest}");
    assert!(brightest < fill + 5.0, "{brightest} 比填色 {fill} 亮");
}

// ── 報讀 ────────────────────────────────────────────────────────────────

#[test]
fn 每個元件報讀得到名稱_角色與能不能用() {
    let stage = opened();
    for control in SettingsControl::TAB_ORDER {
        let element = stage.find(role(control), &control.label());
        let enabled = stage.view().is_enabled(control);
        assert_eq!(element.accessible_enabled(), Some(enabled), "{control:?}");
    }
    assert_eq!(stage.find(RADIO, "gh CLI").accessible_checked(), Some(true));
    assert_eq!(stage.find(RADIO, "PAT").accessible_checked(), Some(false));
    assert_eq!(stage.find(CHECK_BOX, "關閉時收到系統匣").accessible_checked(), Some(true));
    assert_eq!(stage.find(CHECK_BOX, "視窗置頂").accessible_checked(), Some(false));
    assert_eq!(stage.find(FIELD, "失敗提示停留秒數（3–120）").accessible_value().as_deref(), Some("12"));
    // 底線照原文，不當成快速鍵。
    assert!(headless::exists(&stage.ui(), "執行 gh 時忽略 GH_TOKEN／GITHUB_TOKEN 環境變數"));

    // 報讀軟體按下預設動作，和滑鼠一樣。
    stage.find(CHECK_BOX, "視窗置頂").invoke_accessible_default_action();
    stage.find(RADIO, "PAT").invoke_accessible_default_action();
    stage.settle();
    assert!(stage.view().draft.always_on_top);
    assert_eq!(stage.find(FIELD, "PAT").accessible_enabled(), Some(true));
    stage.find(BUTTON, "取消").invoke_accessible_default_action();
    stage.settle();
    assert!(!stage.is_open());
}

// ── 選項與數字 ──────────────────────────────────────────────────────────

/// 每一個核取方塊與選項都點一次再存：設定裡的每個欄位都要變，而且是對的那一個。
#[test]
fn 每個選項都存得進去() {
    let stage = opened();
    // 先用滑鼠點一半、用空白鍵按另一半。
    let toggles: Vec<SettingsControl> =
        SettingsControl::TAB_ORDER.into_iter().filter(|control| role(*control) == CHECK_BOX).collect();
    assert_eq!(toggles.len(), 11);
    for (index, control) in toggles.iter().enumerate() {
        let before = stage.view().draft;
        if index % 2 == 0 {
            stage.click(CHECK_BOX, &control.label());
        } else {
            stage.find(CHECK_BOX, &control.label()).invoke_accessible_default_action();
            stage.settle();
        }
        assert_ne!(stage.view().draft, before, "{control:?}");
    }
    stage.click(BUTTON, "儲存");
    assert!(!stage.is_open());

    let defaults = AppSettings::default();
    let expected = AppSettings {
        ignore_gh_token_env: !defaults.ignore_gh_token_env,
        include_forks: !defaults.include_forks,
        include_collaborator_repos: !defaults.include_collaborator_repos,
        notify_tracked_failure: !defaults.notify_tracked_failure,
        notify_my_run_success: !defaults.notify_my_run_success,
        notify_watched_run_done: !defaults.notify_watched_run_done,
        allow_write_actions: !defaults.allow_write_actions,
        run_at_startup: !defaults.run_at_startup,
        minimize_to_tray: !defaults.minimize_to_tray,
        always_on_top: !defaults.always_on_top,
        check_for_updates: !defaults.check_for_updates,
        language: AppLanguage::TraditionalChinese,
        ..defaults
    };
    assert_eq!(stage.saved(), expected);
    assert_eq!(stage.system.take_calls(), ["startup true"]);
}

/// 一次只勾一個：確定每一個元件接到的是自己的欄位，不是隔壁的。
#[test]
fn 點一個只變一個_畫面跟著勾() {
    let stage = opened();
    let toggles = SettingsControl::TAB_ORDER.into_iter().filter(|control| role(*control) == CHECK_BOX);
    let checked = |control: SettingsControl| stage.find(CHECK_BOX, &control.label()).accessible_checked();
    let all: Vec<SettingsControl> = toggles.collect();
    for control in &all {
        let before: Vec<_> = all.iter().map(|other| checked(*other)).collect();
        stage.find(CHECK_BOX, &control.label()).invoke_accessible_default_action();
        stage.settle();
        for (other, before) in all.iter().zip(before) {
            let expected = if other == control { before.map(|checked| !checked) } else { before };
            assert_eq!(checked(*other), expected, "點 {control:?} 之後的 {other:?}");
        }
    }
}

#[test]
fn 數字不合格時留在原處_改好才存() {
    let stage = opened();
    let field = SettingsItem::SuccessToastSeconds;
    stage.focus(field);
    stage.press_with(&[Key::Control], 'a');
    stage.type_text("61");
    stage.press(Key::Return);
    assert_eq!(stage.messages().0, "成功提示停留秒數必須是 2 到 60 之間的整數。");
    assert!(stage.is_open());
    assert_eq!(stage.focused(), field, "焦點還在輸入框");
    assert_eq!(stage.saved().success_toast_seconds, 5);

    // 全形數字（中文輸入法）。
    stage.press_with(&[Key::Control], 'a');
    stage.type_text("３０");
    stage.focus(SettingsItem::LogTailLines);
    stage.press_with(&[Key::Control], 'a');
    stage.type_text("5000");
    stage.focus(SettingsItem::FailureToastSeconds);
    stage.press_with(&[Key::Control], 'a');
    stage.type_text("120");
    stage.press(Key::Return);
    assert!(!stage.is_open());
    let saved = stage.saved();
    assert_eq!((saved.failure_toast_seconds, saved.success_toast_seconds, saved.log_tail_lines), (120, 30, 5000));
    let text = std::fs::read_to_string(stage.workspace.paths().settings_path()).unwrap();
    assert!(text.contains("\"failureToastSeconds\": 120"), "{text}");
}

/// 引擎的快照隨時會來：不可以蓋掉打到一半的字，也不可以動到插入點。
#[test]
fn 快照只更新帳號_不動輸入框() {
    let stage = opened();
    stage.focus(SettingsItem::LogTailLines);
    stage.press(Key::End);
    stage.press(Key::Backspace);
    stage.snapshot(account(AuthStatus::Unauthorized, TokenSource::None, ConnectionIssue::NONE));
    stage.type_text("7");
    assert_eq!(ui::SettingsData::get(&stage.ui()).get_log_tail_lines(), "207");
    assert_eq!(stage.view().draft.log_tail_lines, "207");
    stage.find(AccessibleRole::Text, "目前登入：尚未登入");
}

// ── PAT ─────────────────────────────────────────────────────────────────

fn pat_text(stage: &SettingsStage) -> String {
    ui::SettingsData::get(&stage.ui()).get_pat().into()
}

/// 貼上、按 Enter：輸入框立刻清空，整區停用；GitHub 回 401 之後焦點回到輸入框，可以直接貼下一把。
#[test]
fn pat被拒之後焦點回到輸入框() {
    let stage = opened();
    stage.click(RADIO, "PAT");
    stage.click(FIELD, "PAT");
    assert_eq!(stage.focused(), SettingsItem::PatBox);
    stage.type_text(PAT);
    assert_eq!(pat_text(&stage), PAT);
    stage.press(Key::Return);

    assert_eq!(pat_text(&stage), "", "讀出來就清空");
    assert_eq!(stage.messages(), (String::new(), "正在驗證 PAT…".to_owned()));
    assert_eq!(stage.focused(), SettingsItem::None, "停用的元件不留著焦點");
    for control in SettingsControl::TAB_ORDER {
        let enabled = matches!(control, SettingsControl::TitleClose | SettingsControl::Cancel);
        let element = stage.find(role(control), &control.label());
        assert_eq!(element.accessible_enabled(), Some(enabled), "{control:?}");
    }
    // 停用期間點了、按了都沒有反應。
    stage.click(CHECK_BOX, "包含 fork");
    stage.press(Key::Return);
    assert!(!stage.view().draft.include_forks);

    stage.answer(Reply::json(401, r#"{ "message": "Bad credentials" }"#));
    assert_eq!(stage.messages(), ("PAT 無效或已過期（狀態碼 401），沒有儲存。".to_owned(), String::new()));
    assert_eq!(stage.focused(), SettingsItem::PatBox);
    assert_eq!(stage.saved().auth_mode, AuthMode::GhCli);
    assert_eq!(stage.system.take_calls(), [""; 0]);

    // 同一把不再送。
    stage.type_text(PAT);
    stage.press(Key::Return);
    assert_eq!(stage.messages().0, "這個 PAT 剛才驗證失敗（401），請貼上另一個 PAT。");
    assert_eq!(stage.github.requests().len(), 1);
    assert_eq!(pat_text(&stage), "");
    // 復原也叫不回來。
    stage.press_with(&[Key::Control], 'z');
    assert_eq!(pat_text(&stage), "");
}

#[test]
fn pat通過之後存進認證管理員_視窗關掉_哪裡都看不到內容() {
    let stage = opened_with_pat();
    stage.click(FIELD, "PAT");
    stage.type_text(PAT);
    stage.click(BUTTON, "儲存");
    assert!(stage.is_open());
    stage.answer(account_reply());

    assert!(!stage.is_open());
    assert_eq!(stage.system.stored().as_deref(), Some(PAT));
    assert_eq!(stage.system.take_calls(), ["write"]);
    let requests = stage.github.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url.to_string(), "https://api.github.com/user");
    assert!(requests[0].header("Authorization").is_some_and(|value| value.ends_with(PAT)));

    let seen = stage.seen.borrow().join("\n");
    assert!(seen.contains("PatEdited"), "{seen}");
    // 打字的途中也不行：任何長度的開頭都算。
    assert!(!seen.contains(&PAT[..5]), "{seen}");
    let folder = stage.workspace.paths().root_directory();
    for file in std::fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        let content = std::fs::read(&path).unwrap_or_default();
        assert!(!String::from_utf8_lossy(&content).contains(&PAT[..12]), "{}", path.display());
    }
}

/// 「儲存」失敗之後焦點回到它上面。用鍵盤按的要看得到焦點框，用滑鼠按的不畫（2026-12-24 量過 C# 版，兩種都一樣）。
#[test]
fn 儲存失敗之後_用鍵盤的人看得到焦點框() {
    let stage = opened_with_pat();
    let fail = |stage: &SettingsStage| {
        assert_eq!(stage.focused(), SettingsItem::None);
        stage.answer(Reply::json(503, "{}"));
        assert_eq!(stage.messages().0, "無法驗證 PAT（狀態碼 503），沒有儲存。");
        assert_eq!(stage.focused(), SettingsItem::Save);
        has_ring(&stage.ui(), &stage.find(BUTTON, "儲存"))
    };
    stage.click(FIELD, "PAT");
    stage.type_text(PAT);
    stage.click(BUTTON, "儲存");
    assert!(!fail(&stage), "滑鼠");

    stage.click(FIELD, "PAT");
    stage.type_text(PAT);
    stage.focus(SettingsItem::Save);
    stage.press(Key::Return);
    assert!(fail(&stage), "鍵盤");
}

/// 使用者在等的時候自己移到「取消」：不搶回來，按 Enter 就是取消；之後才來的結果沒有人要。
#[test]
fn 驗證途中移到取消_關掉之後結果不算() {
    let stage = opened_with_pat();
    stage.click(FIELD, "PAT");
    stage.type_text(PAT);
    stage.press(Key::Return);
    stage.press_with(&[Key::Shift], Key::Backtab);
    assert_eq!(stage.focused(), SettingsItem::Cancel, "「儲存」停用，前一個就是「取消」");
    stage.press(Key::Return);
    assert!(!stage.is_open());

    // 取消了，不必等 GitHub 回答。
    stage.wait_for_host();
    assert!(!stage.is_open());
    assert_eq!(stage.saved().auth_mode, AuthMode::Pat);
    assert_eq!(stage.system.take_calls(), [""; 0]);

    // 重新打開的是全新的一頁。
    stage.open();
    assert_eq!((stage.messages(), pat_text(&stage)), ((String::new(), String::new()), String::new()));
    assert!(stage.view().can_save);
}

#[test]
fn 驗證途中移到別的按鈕_失敗之後不搶焦點() {
    let stage = opened_with_pat();
    stage.click(FIELD, "PAT");
    stage.type_text(PAT);
    stage.press(Key::Return);
    stage.press(Key::Tab);
    assert_eq!(stage.focused(), SettingsItem::TitleClose);
    stage.answer(Reply::json(503, "{}"));
    assert_eq!(stage.messages().0, "無法驗證 PAT（狀態碼 503），沒有儲存。");
    assert_eq!(stage.focused(), SettingsItem::TitleClose);
}

/// 結果回來時使用者在別的程式裡：不動焦點；切回來才還給輸入框。
#[test]
fn 不在前景時不搶焦點_切回來才還() {
    let stage = opened_with_pat();
    stage.click(FIELD, "PAT");
    stage.type_text(PAT);
    stage.press(Key::Return);
    stage.set_active(false);
    stage.answer(Reply::json(401, "{}"));
    assert_eq!(stage.focused(), SettingsItem::None);
    stage.set_active(true);
    assert_eq!(stage.focused(), SettingsItem::PatBox);
    // 只還一次：之後焦點由使用者決定。
    stage.press(Key::Tab);
    stage.set_active(false);
    stage.set_active(true);
    assert_eq!(stage.focused(), SettingsItem::ClearPat);
}

#[test]
fn 清除_貼上新的就不刪_改回gh才刪得掉() {
    let stage = SettingsStage::new(|settings| settings.auth_mode = AuthMode::Pat);
    stage.system.store("old-pat");
    stage.open();
    stage.click(FIELD, "PAT");
    stage.type_text("typo");
    stage.click(BUTTON, "清除");
    assert_eq!(pat_text(&stage), "");
    assert!(headless::exists(&stage.ui(), stage.view().pat_hint));
    assert!(stage.view().clear_pat_requested);
    stage.click(BUTTON, "儲存");
    assert_eq!(stage.messages().0, "要刪除已存的 PAT，請先把認證方式改回 gh CLI；或貼上新的 PAT 取代。");

    // 又打了新的：不刪了。
    stage.click(FIELD, "PAT");
    stage.type_text("n");
    assert!(!stage.view().clear_pat_requested);
    stage.click(BUTTON, "清除");

    // 改回 gh CLI：輸入框停用、內容一併清掉。
    stage.click(FIELD, "PAT");
    stage.type_text("x");
    stage.click(BUTTON, "清除");
    stage.click(RADIO, "gh CLI");
    assert_eq!(stage.find(FIELD, "PAT").accessible_enabled(), Some(false));
    stage.click(BUTTON, "儲存");
    assert!(!stage.is_open());
    assert_eq!((stage.system.stored(), stage.system.take_calls()), (None, vec!["delete".to_owned()]));
}

#[test]
fn 改回gh時清掉還沒存的pat() {
    let stage = opened_with_pat();
    stage.click(FIELD, "PAT");
    stage.type_text(PAT);
    stage.click(RADIO, "gh CLI");
    assert_eq!(pat_text(&stage), "");
    stage.click(RADIO, "PAT");
    stage.click(FIELD, "PAT");
    stage.press_with(&[Key::Control], 'z');
    assert_eq!(pat_text(&stage), "");
}

/// 有焦點時通知 App 關掉輸入法；右鍵選單的 Esc 只關選單，不關視窗。
#[test]
fn pat輸入框關掉輸入法_右鍵選單的esc不關視窗() {
    let stage = opened_with_pat();
    stage.focus(SettingsItem::PatBox);
    let seen = stage.seen.borrow().join("\n");
    assert!(seen.contains("PasswordFocused"), "{seen}");
    stage.press_with(&[Key::Shift], Key::F10);
    assert!(headless::exists(&stage.ui(), "貼上(P)"));
    stage.press(Key::Escape);
    assert!(stage.is_open() && !headless::exists(&stage.ui(), "貼上(P)"));
    assert_eq!(stage.focused(), SettingsItem::PatBox);
    stage.press(Key::Escape);
    assert!(!stage.is_open());
}

// ── 檢查連線、連結與授權 ────────────────────────────────────────────────

#[test]
fn 檢查連線_進行中停用_結果顯示在下面() {
    let stage = opened();
    stage.focus(SettingsItem::CheckConnection);
    stage.press(" ");
    assert!(headless::exists(&stage.ui(), "正在檢查連線…"));
    assert_eq!(stage.find(BUTTON, "檢查連線").accessible_enabled(), Some(false));
    assert_eq!(stage.focused(), SettingsItem::None);
    // 其他的照常可以用。
    assert!(stage.view().can_edit);

    // 這裡沒有安裝 gh：不必問 GitHub 就知道結果。
    stage.wait_for_host();
    let view = stage.view();
    assert!(view.can_check_connection && !view.connection_text.is_empty());
    assert!(headless::exists(&stage.ui(), &view.connection_text), "{}", view.connection_text);
    assert_eq!(stage.find(BUTTON, "檢查連線").accessible_enabled(), Some(true));
}

#[test]
fn 連結與資料夾交給系統打開_打不開時顯示原因() {
    let stage = opened();
    let project = "https://github.com/marvin3991/is-it-green-yet";
    stage.click(BUTTON, project);
    let outside = stage.take_outside();
    let [Outside::OpenLink(Opener::Settings, url)] = &outside[..] else { panic!("{outside:?}") };
    assert_eq!(url.to_string(), project);
    stage.send(Event::LinkOpened(Opener::Settings, Ok(())));
    assert_eq!(stage.messages().0, "");
    stage.send(Event::LinkOpened(Opener::Settings, refused()));
    assert_eq!(stage.messages().0, "無法開啟瀏覽器，詳細內容已記錄到 error.log。");

    stage.focus(SettingsItem::OpenDataFolder);
    stage.press(Key::Return);
    assert!(matches!(&stage.take_outside()[..], [Outside::OpenDataFolder(Opener::Settings)]));
    stage.send(Event::FolderOpened(Opener::Settings, refused()));
    assert_eq!(stage.messages().0, "無法開啟資料夾，詳細內容已記錄到 error.log。");
    assert!(stage.error_log().contains("開啟連結失敗"), "{}", stage.error_log());
}

#[test]
fn 授權開在設定頁上面_關掉之後還沒存的變更都在() {
    let stage = opened();
    stage.click(CHECK_BOX, "包含 fork");
    stage.focus(SettingsItem::Notices);
    stage.press(Key::Return);
    assert!(stage.change(|app| app.ui.notices.is_some()));
    // 再按一次不會開第二個；關設定頁時一起關。
    stage.send(Event::Notices(iigy_app::windows::NoticesEvent::CloseClicked));
    assert!(stage.change(|app| app.ui.notices.is_none()));
    assert!(stage.view().draft.include_forks);
    assert_eq!(stage.focused(), SettingsItem::Notices);

    stage.press(Key::Return);
    stage.click(BUTTON, "取消");
    assert!(stage.change(|app| app.ui.notices.is_none() && app.ui.settings.is_none()));
}

/// 用鍵盤打開的，一開始就看得到焦點在「關閉」上；用滑鼠打開的不畫（同 C# 版的錯誤與授權對話框）。
#[test]
fn 用鍵盤打開的授權_看得到焦點框() {
    for by_keyboard in [true, false] {
        let stage = opened();
        stage.focus(SettingsItem::Notices);
        if by_keyboard {
            stage.press(Key::Return);
        } else {
            stage.click(BUTTON, "授權與第三方聲明");
        }
        let ui = stage.change(|app| app.ui.notices.as_ref().expect("the notices").window.ui().clone_strong());
        headless::show(&ui, 720.0, 560.0);
        // 右下角的「關閉」；標題列還有一顆同名的 ✕。
        let buttons = ElementHandle::find_by_accessible_label(&ui, "關閉");
        let close = buttons.max_by(|a, b| headless::center(a).1.total_cmp(&headless::center(b).1)).unwrap();
        assert_eq!(has_ring(&ui, &close), by_keyboard);
    }
}

// ── 關閉 ────────────────────────────────────────────────────────────────

/// ✕ 的提示和報讀名稱相同；這一頁其他地方都沒有提示。
#[test]
fn 關閉鈕有滑鼠停留提示() {
    let stage = opened();
    let ui = stage.ui();
    let tip = || ui::Tips::get(&ui).get_text();
    headless::hover_on(&ui, "關閉");
    assert_eq!(tip(), "關閉");
    headless::hover_on(&ui, "儲存");
    assert_eq!(tip(), "");
}

#[test]
fn 每一種關閉都不存() {
    for name in ["取消", "✕", "Esc", "Alt+F4"] {
        let stage = opened();
        stage.click(CHECK_BOX, "視窗置頂");
        stage.click(RADIO, "English");
        let (weak, window) = (stage.ui().as_weak(), stage.ui());
        match name {
            "取消" => stage.click(BUTTON, "取消"),
            "✕" => stage.click(BUTTON, "關閉"),
            "Esc" => stage.press(Key::Escape),
            _ => {
                window.window().dispatch_event(WindowEvent::CloseRequested);
                stage.settle();
            }
        }
        assert!(!stage.is_open(), "{name}");
        let saved = stage.saved();
        assert!(!saved.always_on_top && saved.language == AppLanguage::TraditionalChinese, "{name}");
        assert!(!stage.workspace.paths().settings_path().exists(), "{name}");
        // 視窗真的放掉了，PAT 不會留在記憶體裡的舊視窗。
        drop(window);
        assert!(weak.upgrade().is_none(), "{name}：還有人握著視窗");
    }
}

/// 上一個視窗遲來的通知不算在這一個上。
#[test]
fn 重新打開之後_舊視窗的關閉通知不算() {
    let stage = opened();
    stage.press(Key::Escape);
    stage.open();
    let notice = || WindowNotice::CloseRequested;
    stage.send(Event::Window { window: WindowId::Settings, serial: 0, notice: notice() });
    assert!(stage.is_open());
}

/// 開機自動啟動寫不進去：什麼都不存，勾選回到登錄檔的樣子。
#[test]
fn 開機啟動寫不進去時勾選回到原狀() {
    let stage = opened();
    stage.system.break_startup();
    let label = "開機自動啟動（開機時只出現在系統匣）";
    stage.click(CHECK_BOX, label);
    assert_eq!(stage.find(CHECK_BOX, label).accessible_checked(), Some(true));
    stage.click(BUTTON, "儲存");
    assert!(stage.is_open());
    assert_eq!(stage.messages().0, "登錄檔寫不進去");
    assert_eq!(stage.find(CHECK_BOX, label).accessible_checked(), Some(false));
    assert!(!stage.workspace.paths().settings_path().exists());
}

/// 沒有設定頁時才來的引擎事件不會出錯。
#[test]
fn 檢查連線途中關掉() {
    let stage = opened();
    stage.click(BUTTON, "檢查連線");
    stage.press(Key::Escape);
    stage.wait_for_host();
    assert!(!stage.is_open());
    let left = stage.take_host_events();
    assert!(!left.iter().any(|event| matches!(event, HostEvent::BackgroundError(_))), "{left:?}");
}
