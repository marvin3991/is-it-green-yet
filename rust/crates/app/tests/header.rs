//! 主視窗清單以外的部分，接上真的 `App`：滑鼠與鍵盤做的事怎麼進到畫面邏輯，結果怎麼回到畫面。
//!
//! 引擎沒有在跑：「立即重試」「重新檢查」真的送到引擎的測試在 `real_main_window.rs`。

#[path = "support/mod.rs"]
mod support;

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use iigy_app::app_window::{WindowId, WindowNotice};
use iigy_app::events::{Event, Opener};
use iigy_app::outside::Outside;
use iigy_app::ui;
use iigy_app::windows::{HeaderEvent, SettingsEvent};
use iigy_core::CoreError;
use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::engine::{BannerInfo, BannerKind, LoadingProgress, MonitorSnapshot};
use iigy_core::localization::AppLanguage;
use iigy_core::models::{AppSettings, RefreshMode};
use iigy_core::settings::SettingsService;
use iigy_core::time::TimeSpan;
use iigy_presenter::filter_view_model::FilterField;
use iigy_presenter::main_window::SNACKBAR_DURATION;
use iigy_presenter::main_window::keyboard::FocusTarget;
use iigy_presenter::main_window::view::DropdownChoice;
use iigy_presenter::settings_view_model::SettingsControl;
use iigy_presenter::tray::TrayAction;
use iigy_win::TrayEvent;
use iigy_win::display::Point;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Global, LogicalSize, Model};
use support::app_stage::AppStage;
use support::data;
use support::headless::{self, center, dead_areas};
use support::picture::{Picture, luminance};
use support::stage::row_count;

const WIDTH: f32 = 1000.0;
const HEIGHT: f32 = 640.0;
const SMALLEST: (f32, f32) = (600.0, 400.0);

fn stage_with(settings: impl FnOnce(&mut AppSettings), snapshot: impl FnOnce() -> Option<MonitorSnapshot>) -> AppStage {
    AppStage::showing(AppLanguage::TraditionalChinese, settings, snapshot, WIDTH, HEIGHT)
}

fn docs() -> AppStage {
    stage_with(|_| {}, || Some(data::snapshot("docs")))
}

fn click(stage: &AppStage, label: &str) {
    headless::click_on(&stage.ui(), label);
    stage.settle();
}

/// 在下拉裡按這個選項（清單的狀態圖示可能同名）。
fn choose(stage: &AppStage, text: &str) {
    let ui = stage.ui();
    let option = ElementHandle::find_by_accessible_label(&ui, text)
        .find(|element| element.accessible_role() == Some(AccessibleRole::Checkbox));
    let (x, y) = center(&option.unwrap_or_else(|| panic!("no option {text}")));
    headless::click(&ui, x, y, PointerEventButton::Left);
    stage.settle();
}

fn press(stage: &AppStage, text: impl Into<slint::SharedString>) {
    stage.press_with(&[], text);
}

fn press_with(stage: &AppStage, modifier: Key, text: impl Into<slint::SharedString>) {
    stage.press_with(&[modifier], text);
}

fn type_text(stage: &AppStage, text: &str) {
    for character in text.chars() {
        press(stage, character);
    }
}

fn exists(stage: &AppStage, label: &str) -> bool {
    headless::exists(&stage.ui(), label)
}

fn find(stage: &AppStage, label: &str) -> ElementHandle {
    headless::find(&stage.ui(), label)
}

/// 左、上、右、下。
fn place(stage: &AppStage, label: &str) -> [f32; 4] {
    let element = find(stage, label);
    let (position, size) = (element.absolute_position(), element.size());
    [position.x, position.y, position.x + size.width, position.y + size.height]
}

fn rows(stage: &AppStage) -> usize {
    row_count(&stage.ui())
}

fn focused(stage: &AppStage) -> ui::HeaderControl {
    stage.ui().invoke_focused_control()
}

fn options(stage: &AppStage) -> Vec<(String, bool)> {
    let entries = ui::HeaderData::get(&stage.ui()).get_options();
    entries.iter().map(|entry| (entry.text.into(), entry.checked)).collect()
}

/// 磁碟上的設定檔現在的內容。
fn saved(stage: &AppStage) -> AppSettings {
    let app = stage.app();
    let path = app.host.paths().settings_path();
    SettingsService::new(path, stage.clock.clone(), AppLanguage::TraditionalChinese).load().expect("a settings file")
}

fn banner(kind: BannerKind, text: &str, notice_id: i64) -> MonitorSnapshot {
    let banner = BannerInfo { kind, text: text.to_owned(), until: None, notice_id };
    MonitorSnapshot { banner: Some(banner), ..data::snapshot("docs") }
}

// ── 標題列 ──────────────────────────────────────────────────────────────

#[test]
fn 置頂_按了就生效並存檔_說明換成取消() {
    let stage = docs();
    assert!(!stage.ui().get_topmost());
    click(&stage, "視窗置頂");
    assert!(stage.ui().get_topmost() && stage.settings().always_on_top && saved(&stage).always_on_top);
    assert!(ui::HeaderData::get(&stage.ui()).get_pinned());
    assert!(!exists(&stage, "視窗置頂"));
    click(&stage, "取消視窗置頂");
    assert!(!stage.ui().get_topmost() && !saved(&stage).always_on_top);
}

#[test]
fn 標題列開啟管理頁與設定頁() {
    let stage = docs();
    click(&stage, "repo 管理");
    assert!(stage.app().ui.repo_manager.is_some());
    click(&stage, "設定");
    assert!(stage.app().ui.settings.is_some());
}

#[test]
fn 叉叉收到系統匣_沒有系統匣時說明是結束() {
    let stage = docs();
    stage.with(|app| app.ui.main.as_mut().unwrap().logic.set_tray_available(false));
    assert!(exists(&stage, "結束") && !exists(&stage, "收到系統匣"));
    stage.with(|app| app.ui.main.as_mut().unwrap().logic.set_tray_available(true));
    click(&stage, "收到系統匣");
    assert!(!stage.is_open());
    assert!(!stage.logic().is_visible());
}

// ── 橫幅 ────────────────────────────────────────────────────────────────

#[test]
fn 橫幅的語氣與按鈕照種類() {
    let stage = docs();
    let cases: [(BannerKind, ui::BannerTone, &[&str], bool); 5] = [
        (BannerKind::Unauthorized, ui::BannerTone::Warning, &["重新檢查", "開啟設定"], false),
        (BannerKind::Offline, ui::BannerTone::Warning, &["立即重試"], false),
        (BannerKind::VersionError, ui::BannerTone::Danger, &[], false),
        (BannerKind::DatabaseRecovered, ui::BannerTone::Warning, &["開啟 repo 管理"], true),
        (BannerKind::UnexpectedError, ui::BannerTone::Danger, &["開啟資料夾"], true),
    ];
    for (kind, tone, buttons, dismissible) in cases {
        stage.publish(banner(kind, "橫幅的文字", 0));
        assert!(exists(&stage, "橫幅的文字"), "{kind:?}");
        let ui = stage.ui();
        let data = ui::HeaderData::get(&ui);
        assert_eq!(data.get_banner_tone(), tone, "{kind:?}");
        let shown: Vec<String> = data.get_banner_buttons().iter().map(|button| button.text.into()).collect();
        assert_eq!(shown, buttons, "{kind:?}");
        assert!(buttons.iter().all(|button| exists(&stage, button)), "{kind:?}");
        assert_eq!(exists(&stage, "關閉"), dismissible, "{kind:?}");
        assert_eq!(dead_areas(&ui), [""; 0], "{kind:?}");
    }
    // 橫幅不見之後，下面的往上補。
    let with_banner = place(&stage, "Repo")[1];
    stage.publish(data::snapshot("docs"));
    assert_eq!((exists(&stage, "橫幅的文字"), with_banner - place(&stage, "Repo")[1]), (false, 68.0));
}

#[test]
fn 橫幅的按鈕_開設定頁_管理頁與資料夾() {
    let stage = docs();
    stage.publish(banner(BannerKind::Unauthorized, "尚未登入", 0));
    click(&stage, "開啟設定");
    assert!(stage.app().ui.settings.is_some());

    stage.publish(banner(BannerKind::DatabaseRecovered, "重建了", 0));
    click(&stage, "開啟 repo 管理");
    assert!(stage.app().ui.repo_manager.is_some());

    stage.publish(banner(BannerKind::UnexpectedError, "出錯了", 0));
    click(&stage, "開啟資料夾");
    let outside = stage.take_outside();
    assert!(matches!(&outside[..], [Outside::OpenDataFolder(Opener::Main)]), "{outside:?}");
    // 開不起來時用訊息條說。
    let failed = CoreError::InvalidOperation("測試".to_owned());
    stage.with(|app| drop(app.handle(Event::FolderOpened(Opener::Main, Err(failed)))));
    assert!(ui::HeaderData::get(&stage.ui()).get_message().contains("無法開啟資料夾"));
}

#[test]
fn 橫幅的叉叉_關掉這一則_同一則不再出現() {
    let stage = docs();
    stage.publish(banner(BannerKind::Deprecated, "即將停止支援", 7));
    click(&stage, "關閉");
    assert!(!exists(&stage, "即將停止支援"));
    stage.publish(banner(BannerKind::Deprecated, "即將停止支援", 7));
    assert!(!exists(&stage, "即將停止支援"));
    stage.publish(banner(BannerKind::Deprecated, "另一則", 8));
    assert!(exists(&stage, "另一則"));
}

/// 橫幅的文字每隔一陣子會變（離線多久了）：正要按的那顆按鈕不能重建，焦點會不見。
#[test]
fn 橫幅換了文字_按鈕上的焦點還在() {
    let stage = docs();
    stage.publish(banner(BannerKind::Offline, "離線 · 最後更新 01:07:33", 0));
    for _ in 0..5 {
        press(&stage, Key::Tab);
    }
    let ring = |stage: &AppStage| {
        let [left, top, _, bottom] = place(stage, "立即重試");
        Picture::of(&stage.ui()).at(left as u32 + 1, ((top + bottom) / 2.0) as u32) == [0x4F, 0xC3, 0xB6]
    };
    assert!(ring(&stage));
    stage.publish(banner(BannerKind::Offline, "離線 · 最後更新 01:07:34", 0));
    assert!(exists(&stage, "離線 · 最後更新 01:07:34") && ring(&stage));
}

// ── 摘要與自動更新 ──────────────────────────────────────────────────────

#[test]
fn 摘要整段換行_報讀與提示是全文() {
    let stage = docs();
    let text = "11 筆執行 · 2 進行中 · 1 失敗 · 最後更新 01:22:49 · API 剩餘 4870/5000 · 2 個 repo 無法更新";
    let summary = find(&stage, text);
    assert_eq!(summary.accessible_role(), Some(AccessibleRole::Text));
    assert_eq!(summary.size().height, 14.0);
    headless::hover_on(&stage.ui(), text);
    assert_eq!(ui::Tips::get(&stage.ui()).get_text(), text);

    // 最窄時換成兩行，「自動更新」還在右邊，篩選列跟著往下。
    let ui = stage.ui();
    ui.window().set_size(LogicalSize::new(SMALLEST.0, SMALLEST.1));
    stage.settle();
    assert_eq!(find(&stage, text).size().height, 28.0);
    let [left, top, right, bottom] = place(&stage, "自動更新：自動");
    assert_eq!((right, top, bottom), (587.0, 45.0, 73.0));
    let [_, _, summary_right, _] = place(&stage, text);
    assert!(summary_right <= left - 6.0, "{summary_right} {left}");
}

#[test]
fn 自動更新_選了就套用_關掉下拉_焦點回到按鈕() {
    let stage = docs();
    click(&stage, "自動更新：自動");
    let expected = [("自動", true), ("30 秒", false), ("1 分", false), ("5 分", false), ("暫停", false)];
    assert_eq!(options(&stage), expected.map(|(text, checked)| (text.to_owned(), checked)));
    let button = find(&stage, "自動更新：自動");
    assert_eq!((button.accessible_expandable(), button.accessible_expanded()), (Some(true), Some(true)));
    // 開在按鈕正下方，靠左對齊。
    let menu = place(&stage, "自動");
    let [left, _, _, bottom] = place(&stage, "自動更新：自動");
    assert_eq!((menu[0], menu[1]), (left + 5.0, bottom + 5.0));

    click(&stage, "暫停");
    assert!(options(&stage).is_empty() && exists(&stage, "自動更新：暫停"));
    assert_eq!(focused(&stage), ui::HeaderControl::RefreshMode);
    let settings = saved(&stage);
    assert_eq!((settings.refresh_mode, settings.previous_refresh_mode), (RefreshMode::Paused, RefreshMode::Auto));
}

// ── 篩選的下拉 ──────────────────────────────────────────────────────────

#[test]
fn 篩選_一次勾好幾個_不關閉_馬上套用並存檔() {
    let stage = docs();
    assert_eq!(rows(&stage), 11);
    click(&stage, "Status");
    choose(&stage, "失敗");
    assert_eq!(rows(&stage), 3);
    choose(&stage, "排隊");
    assert_eq!(rows(&stage), 4);
    assert!(exists(&stage, "Status（2）"));
    let checked: Vec<_> = options(&stage).into_iter().filter(|(_, checked)| *checked).map(|(text, _)| text).collect();
    assert_eq!(checked, ["排隊", "失敗"]);
    assert_eq!(saved(&stage).filters.statuses, ["Queued", "Failure"]);
    choose(&stage, "失敗");
    assert_eq!((rows(&stage), saved(&stage).filters.statuses), (1, vec!["Queued".to_owned()]));

    // 點外面只關掉下拉，不會按到底下的東西。
    let (x, y) = center(&find(&stage, "只看需要注意"));
    headless::click(&stage.ui(), x, y, PointerEventButton::Left);
    stage.settle();
    assert!(options(&stage).is_empty());
    assert!(!stage.settings().filters.attention_only);
    assert_eq!(focused(&stage), ui::HeaderControl::Status);
}

#[test]
fn 篩選_全部用鍵盤() {
    let stage = docs();
    // 標題列 4 顆、自動更新，第 6 個是 Repo。
    for _ in 0..6 {
        press(&stage, Key::Tab);
    }
    assert_eq!(focused(&stage), ui::HeaderControl::Repo);
    press(&stage, " ");
    assert_eq!(options(&stage).len(), 2);
    // 剛打開時沒有停在任何一項（同 C# 版）。
    press(&stage, Key::Return);
    assert_eq!(rows(&stage), 11);
    press(&stage, Key::DownArrow);
    press(&stage, Key::Return);
    assert!(exists(&stage, "Repo（1）"));
    assert_eq!(rows(&stage), 8);
    press(&stage, Key::Escape);
    assert!(options(&stage).is_empty());
    assert_eq!(focused(&stage), ui::HeaderControl::Repo);
    press(&stage, Key::Tab);
    assert_eq!(focused(&stage), ui::HeaderControl::Workflow);
}

#[test]
fn 沒有選項的篩選停用_按不開() {
    let stage = stage_with(|_| {}, || None);
    for label in ["Repo", "Workflow", "Event", "Status", "Branch", "Actor"] {
        assert_eq!(find(&stage, label).accessible_enabled(), Some(false), "{label}");
        click(&stage, label);
        assert!(options(&stage).is_empty());
    }
    // Tab 直接從「自動更新」到搜尋框。
    for _ in 0..6 {
        press(&stage, Key::Tab);
    }
    assert_eq!(focused(&stage), ui::HeaderControl::Search);
}

/// UI 自動化的「切換」和滑鼠走同一條路；開著時再切換一次是關掉。
#[test]
fn 報讀軟體打開與關掉下拉_識別碼固定() {
    let stage = docs();
    let ids =
        ["Repo", "Workflow", "Event", "Status", "Branch", "Actor"].map(|label| find(&stage, label).accessible_id());
    let expected =
        ["FilterRepo", "FilterWorkflow", "FilterEvent", "FilterStatus", "FilterBranch", "FilterActor"].map(Some);
    assert_eq!(ids.each_ref().map(|id| id.as_deref()), expected);

    find(&stage, "Event").invoke_accessible_default_action();
    stage.settle();
    assert_eq!(find(&stage, "Event").accessible_expanded(), Some(true));
    assert!(options(&stage).iter().any(|(text, _)| text == "pull_request"), "底線照原文");
    // 直接換成另一個。
    find(&stage, "Actor").invoke_accessible_default_action();
    stage.settle();
    assert_eq!(options(&stage)[0].0, "alice");
    find(&stage, "Actor").invoke_accessible_default_action();
    stage.settle();
    assert!(options(&stage).is_empty());
}

/// 按下去到處理之間，新的快照可能讓選項增減：要勾的是當時畫面上的那一個。
#[test]
fn 選項回報的是內容不是第幾個() {
    let stage = docs();
    click(&stage, "Actor");
    headless::click_on(&stage.ui(), "dependabot[bot]");
    let events = stage.take_events();
    let [Event::Header(HeaderEvent::OptionChosen(DropdownChoice::Filter { field: FilterField::Actor, value }))] =
        &events[..]
    else {
        panic!("{events:?}")
    };
    assert_eq!(value, "dependabot[bot]");
}

#[test]
fn 開著的下拉跟著快照更新() {
    let stage = stage_with(|_| {}, || Some(data::snapshot("few")));
    click(&stage, "Branch");
    let before = options(&stage);
    stage.publish(data::snapshot("many"));
    assert!(options(&stage).len() > before.len());
    assert_eq!(find(&stage, "Branch").accessible_expanded(), Some(true));
    // 太長時捲動，而且整個在視窗裡。
    let last = options(&stage).pop().unwrap().0;
    press(&stage, Key::End);
    let [_, top, _, bottom] = place(&stage, &last);
    assert!(top > 100.0 && bottom < 107.0 + 370.0, "{top} {bottom}");
}

/// 視窗變窄，按鈕換到下一行：下拉跟著走。勾了選項之後按鈕變寬也一樣。
#[test]
fn 下拉跟著它的按鈕() {
    let stage = docs();
    click(&stage, "Actor");
    let corner = |stage: &AppStage| {
        let [left, _, _, bottom] = place(stage, "Actor");
        let [option_left, option_top, ..] = place(stage, "alice");
        (option_left - left, option_top - bottom)
    };
    assert_eq!(corner(&stage), (5.0, 5.0));
    let before = place(&stage, "Actor")[1];
    stage.with(|app| {
        let main = app.ui.main.as_mut().unwrap();
        // 另外幾個變寬，把 Actor 擠到第二行。
        for (field, value) in [
            (FilterField::Repo, "octo-org/sample-app"),
            (FilterField::Workflow, "CI"),
            (FilterField::Status, "Failure"),
            (FilterField::Branch, "feature/login"),
        ] {
            main.logic.choose(&mut app.host, &DropdownChoice::Filter { field, value: value.to_owned() });
        }
    });
    stage.ui().window().set_size(LogicalSize::new(SMALLEST.0, SMALLEST.1));
    stage.settle();
    assert!(place(&stage, "Actor")[1] > before);
    assert_eq!(corner(&stage), (5.0, 5.0));
}

/// 下拉畫在視窗裡：放不下時往左移、變矮並捲動，每一項都還碰得到。
#[test]
fn 視窗最小時下拉整個看得到() {
    let snapshot =
        || Some(MonitorSnapshot { banner: banner(BannerKind::Offline, "離線", 0).banner, ..data::snapshot("many") });
    let stage = AppStage::showing(AppLanguage::TraditionalChinese, |_| {}, snapshot, SMALLEST.0, SMALLEST.1);
    let menu = |label: &str| {
        let ui = stage.ui();
        let surface = ElementHandle::find_by_accessible_label(&ui, label)
            .find(|element| element.accessible_role() == Some(AccessibleRole::Groupbox))
            .expect("an open menu");
        let (position, size) = (surface.absolute_position(), surface.size());
        [position.x, position.y, position.x + size.width, position.y + size.height]
    };
    click(&stage, "Branch");
    let [left, top, right, bottom] = menu("Branch");
    let button = place(&stage, "Branch");
    assert!(left < button[0] && right <= SMALLEST.0, "往左移：{left}～{right}");
    assert!(top == button[3] && bottom <= SMALLEST.1, "開在下面，不超出：{top}～{bottom}");
    // 用鍵盤走到最後一項，選得到。
    let last = options(&stage).pop().unwrap().0;
    press(&stage, Key::End);
    let [_, last_top, _, last_bottom] = place(&stage, &last);
    assert!(last_top >= top && last_bottom <= bottom, "{last_top}～{last_bottom}");
    choose(&stage, &last);
    assert!(exists(&stage, "Branch（1）"));
}

#[test]
fn 切到別的視窗時下拉收起來() {
    let stage = docs();
    click(&stage, "Event");
    let serial = stage.window_serial();
    let notice = WindowNotice::ActiveChanged(false);
    stage.send(Event::Window { window: WindowId::Main, serial, notice });
    assert!(options(&stage).is_empty());
}

// ── 搜尋 ────────────────────────────────────────────────────────────────

#[test]
fn 搜尋_打字就篩選_esc清掉_不存檔() {
    let stage = docs();
    // Ctrl+F 從哪裡按都可以。
    press_with(&stage, Key::Control, 'f');
    assert_eq!(focused(&stage), ui::HeaderControl::Search);
    type_text(&stage, "nightly");
    assert_eq!(rows(&stage), 1);
    assert!(exists(&stage, "清除篩選"));
    // 再按一次選取全部，直接打新的。
    press_with(&stage, Key::Control, 'f');
    type_text(&stage, "fix");
    assert_eq!(stage.logic().view_model().filter().search_text(), "fix");
    assert_eq!(find(&stage, "搜尋").accessible_value().as_deref(), Some("fix"));
    // 快照更新時不碰打好的字與焦點。
    stage.publish(data::snapshot("docs"));
    type_text(&stage, " login");
    assert_eq!(stage.logic().view_model().filter().search_text(), "fix login");
    assert_eq!(rows(&stage), 1);

    press(&stage, Key::Escape);
    assert_eq!((rows(&stage), find(&stage, "搜尋").accessible_value().as_deref()), (11, Some("")));
    assert_eq!(focused(&stage), ui::HeaderControl::Search);
    // 復原不回來（同 C# 版）。
    press_with(&stage, Key::Control, 'z');
    assert_eq!(rows(&stage), 11);
    assert!(stage.is_open(), "Esc 不會關掉視窗");
}

/// 打字比事件快：處理前面的字時，不可以把後面打的字蓋掉。
#[test]
fn 打得很快時一個字都不會少() {
    let stage = docs();
    press_with(&stage, Key::Control, 'f');
    let ui = stage.ui();
    // 全部送進輸入框之後，App 才一個一個處理。
    for character in "eslint".chars() {
        headless::press(&ui, character);
    }
    let events = stage.take_events();
    assert_eq!(events.iter().filter(|event| matches!(event, Event::Header(HeaderEvent::SearchEdited(_)))).count(), 6);
    for event in events {
        stage.send(event);
        assert_eq!(ui::HeaderData::get(&ui).get_search_text(), "eslint");
    }
    assert_eq!(stage.logic().view_model().filter().search_text(), "eslint");
    assert_eq!(rows(&stage), 1);
    // 插入點也還在最後面。
    type_text(&stage, "s");
    assert_eq!(ui::HeaderData::get(&ui).get_search_text(), "eslints");
}

#[test]
fn 提示字只在空的時候出現_打進去的字再往右十() {
    let stage = docs();
    press_with(&stage, Key::Control, 'f');
    let field = find(&stage, "搜尋").absolute_position();
    // TextInput 的範圍；框線 2、內距 20、WPF 自己的 2。
    assert_eq!(find(&stage, "搜尋").accessible_placeholder_text().as_deref(), Some("搜尋（Ctrl+F）"));
    type_text(&stage, "x");
    let ui = stage.ui();
    let picture = Picture::of(&ui);
    let boxed = place(&stage, "Actor")[2] + 6.0;
    assert_eq!(field.x - boxed, 24.0);
    // 提示字原本的位置現在沒有東西。
    let quiet = picture.area(boxed as u32 + 13, 85, 10, 17).all(|pixel| luminance(pixel) < 40.0);
    assert!(quiet);
}

// ── 只看需要注意、清除篩選 ──────────────────────────────────────────────

#[test]
fn 只看需要注意_滑鼠與空白鍵都可以_會存檔() {
    let stage = docs();
    click(&stage, "只看需要注意");
    let checked = |stage: &AppStage| find(stage, "只看需要注意").accessible_checked();
    assert_eq!((checked(&stage), saved(&stage).filters.attention_only), (Some(true), true));
    let some = rows(&stage);
    assert!(some < 11);
    press(&stage, " ");
    assert_eq!((checked(&stage), rows(&stage), saved(&stage).filters.attention_only), (Some(false), 11, false));
}

#[test]
fn 清除篩選_全部還原_按鈕消失() {
    let filters = |settings: &mut AppSettings| {
        settings.filters.repos = vec!["octo-org/sample-app".to_owned()];
        settings.filters.attention_only = true;
    };
    let stage = stage_with(filters, || Some(data::snapshot("docs")));
    press_with(&stage, Key::Control, 'f');
    type_text(&stage, "ci");
    assert!(exists(&stage, "Repo（1）") && rows(&stage) < 11);
    click(&stage, "清除篩選");
    assert_eq!(rows(&stage), 11);
    assert_eq!(ui::HeaderData::get(&stage.ui()).get_search_text(), "");
    assert!(exists(&stage, "Repo") && !exists(&stage, "清除篩選"));
    assert_eq!(saved(&stage).filters, AppSettings::default().filters);
    // 有焦點的按鈕不見了：接著按 Tab 從頭開始（同 C# 版），快速鍵也還能用。
    press(&stage, Key::Tab);
    assert_eq!(focused(&stage), ui::HeaderControl::Pin);
}

// ── 空狀態與訊息條 ──────────────────────────────────────────────────────

#[test]
fn 空狀態的說明與按鈕() {
    let stage = stage_with(|_| {}, || None);
    let shown = |stage: &AppStage| {
        let ui = stage.ui();
        let data = ui::HeaderData::get(&ui);
        let buttons: Vec<String> = data.get_empty_buttons().iter().map(|button| button.text.into()).collect();
        (String::from(data.get_empty_title()), String::from(data.get_empty_detail()), buttons)
    };
    let view = |title: &str, detail: &str, buttons: &[&str]| {
        (title.to_owned(), detail.to_owned(), buttons.iter().map(|text| (*text).to_owned()).collect::<Vec<_>>())
    };
    assert_eq!(shown(&stage), view("正在載入", "", &[]));

    let loading = LoadingProgress { completed: 3, total: 12 };
    stage.publish(MonitorSnapshot { loading, ..data::empty() });
    assert_eq!(shown(&stage), view("正在載入（已完成 3／12 個 repo）", "", &[]));

    let token_source = TokenSource::GhStored;
    stage.publish(MonitorSnapshot { auth: AuthStatus::Unauthorized, token_source, ..data::empty() });
    let detail = "請在終端機執行 gh auth login，或到設定貼上 PAT。";
    assert_eq!(shown(&stage), view("尚未登入 GitHub", detail, &["重新檢查", "開啟設定"]));
    assert_eq!(dead_areas(&stage.ui()), [""; 0]);
    // 在清單的範圍中間。
    let [left, _, right, _] = place(&stage, "尚未登入 GitHub");
    assert_eq!((left + right) / 2.0, WIDTH / 2.0);
    click(&stage, "開啟設定");
    assert!(stage.app().ui.settings.is_some());

    stage.publish(data::snapshot("docs"));
    assert_eq!(shown(&stage), view("", "", &[]));
    press_with(&stage, Key::Control, 'f');
    type_text(&stage, "zzz");
    assert_eq!(shown(&stage), view("目前的篩選條件沒有符合的執行。", "", &["清除篩選"]));
    // 篩選列也有一顆同名的；按空狀態的這一顆。
    let ui = stage.ui();
    let button = ElementHandle::find_by_accessible_label(&ui, "清除篩選")
        .find(|button| button.absolute_position().y > 200.0)
        .expect("空狀態的按鈕");
    let (x, y) = center(&button);
    headless::click(&ui, x, y, PointerEventButton::Left);
    stage.settle();
    assert_eq!(rows(&stage), 11);
}

#[test]
fn 訊息條_四秒後收起_擋住底下的清單() {
    let stage = docs();
    let show = |text: &'static str| {
        stage.with(|app| app.ui.main.as_mut().unwrap().logic.show_message(text));
    };
    let message = |stage: &AppStage| String::from(ui::HeaderData::get(&stage.ui()).get_message());
    show("第一則");
    let [left, top, right, bottom] = place(&stage, "第一則");
    // 文字的範圍：訊息條貼著視窗底部，左右各留 12、內距 14、框線 1。
    assert_eq!([left, top, right, bottom], [28.0, 602.0, WIDTH - 28.0, 616.0]);
    headless::click(&stage.ui(), 500.0, 600.0, PointerEventButton::Left);
    stage.settle();
    assert_eq!(stage.logic().view(&stage.settings()).run_list.selected_run_id, None, "沒有點到底下的那一列");

    // 新的一則重新計時。
    stage.clock.advance(SNACKBAR_DURATION - TimeSpan::from_secs(1));
    show("第二則");
    stage.clock.advance(TimeSpan::from_secs(2));
    stage.send(Event::Tick(WindowId::Main));
    assert_eq!(message(&stage), "第二則");
    stage.clock.advance(TimeSpan::from_secs(2));
    stage.send(Event::Tick(WindowId::Main));
    assert_eq!(message(&stage), "");
}

// ── 鍵盤 ────────────────────────────────────────────────────────────────

/// C# 版的順序是用 Tab 一個一個按出來的。
#[test]
fn tab的順序和csharp版相同() {
    let stage = stage_with(|settings| settings.filters.attention_only = true, || None);
    stage.publish(MonitorSnapshot {
        auth: AuthStatus::Unauthorized,
        ..banner(BannerKind::DatabaseRecovered, "重建了", 1)
    });
    let mut order = Vec::new();
    for _ in 0..16 {
        press(&stage, Key::Tab);
        order.push(match focused(&stage) {
            // 橫幅的兩顆、✕ 與「清除篩選」不在名單裡：看焦點框畫在哪裡。
            ui::HeaderControl::None => {
                let picture = Picture::of(&stage.ui());
                let ringed = ["收到系統匣", "開啟 repo 管理", "關閉", "清除篩選"].into_iter().find(|label| {
                    let [left, top, _, bottom] = place(&stage, label);
                    let edge = picture.at(left as u32 + 1, ((top + bottom) / 2.0) as u32);
                    edge == [0x4F, 0xC3, 0xB6] || (*label == "清除篩選" && has_dashes(&picture, place(&stage, label)))
                });
                ringed.unwrap_or("?").to_owned()
            }
            control => format!("{control:?}"),
        });
    }
    let expected = [
        "Pin",
        "RepoManager",
        "Settings",
        "收到系統匣",
        "開啟 repo 管理",
        "關閉",
        "RefreshMode",
        "Repo",
        "Workflow",
        "Event",
        "Status",
        "Branch",
        "Actor",
        "Search",
        "Attention",
        "清除篩選",
    ];
    assert_eq!(order, expected);
}

/// 膠囊按鈕的虛線焦點框：框線裡面 2 px 的那一圈有亮的點。
fn has_dashes(picture: &Picture, [left, top, right, _]: [f32; 4]) -> bool {
    let inside = picture.area(left as u32 + 14, top as u32 + 3, (right - left) as u32 - 28, 1);
    inside.filter(|pixel| luminance(*pixel) > 120.0).count() > 5
}

#[test]
fn 方向鍵移到那個方向的控制項_輸入框裡不動() {
    let stage = docs();
    press(&stage, Key::Tab);
    let mut path = vec![focused(&stage)];
    use ui::HeaderControl::{Attention, Pin, RefreshMode, Repo, RepoManager, Settings, Workflow};
    for key in [Key::RightArrow, Key::RightArrow, Key::DownArrow, Key::UpArrow, Key::LeftArrow, Key::RightArrow] {
        press(&stage, key);
        path.push(focused(&stage));
    }
    // 從右上角往下再往上：回到「自動更新」左緣對齊的那一顆。
    assert_eq!(path, [Pin, RepoManager, Settings, RefreshMode, Settings, RepoManager, Settings]);
    press(&stage, Key::DownArrow);
    press(&stage, Key::RightArrow);
    assert_eq!(focused(&stage), Repo);
    press(&stage, Key::RightArrow);
    assert_eq!(focused(&stage), Workflow);
    for _ in 0..5 {
        press(&stage, Key::RightArrow);
    }
    assert_eq!(focused(&stage), ui::HeaderControl::Search);
    for key in [Key::RightArrow, Key::UpArrow, Key::LeftArrow, Key::DownArrow] {
        press(&stage, key);
        assert_eq!(focused(&stage), ui::HeaderControl::Search, "{key:?}");
    }
    press(&stage, Key::Tab);
    press(&stage, Key::UpArrow);
    assert_eq!(focused(&stage), Pin);
    press(&stage, Key::LeftArrow);
    assert_eq!(focused(&stage), Attention);
}

// ── 和清單之間 ──────────────────────────────────────────────────────────

/// 清單裡有焦點的那一列；焦點不在清單上時是 `None`。
fn focused_run(stage: &AppStage) -> Option<i64> {
    let app = stage.app();
    let window = app.ui.main.as_ref()?.window.as_ref()?;
    match window.list.focus_target()? {
        FocusTarget::RunRow(run_id) => Some(run_id),
        other => panic!("{other:?}"),
    }
}

/// 清單由上到下的 run id。
fn run_ids(stage: &AppStage) -> Vec<i64> {
    let app = stage.app();
    app.ui.main.as_ref().unwrap().logic.view(app.host.settings()).run_list.rows.iter().map(|row| row.run_id).collect()
}

fn run_menu(stage: &AppStage) -> bool {
    ui::RunListData::get(&stage.ui()).get_menu_open()
}

#[test]
fn 方向鍵從篩選列走進清單_tab再走出來() {
    let stage = docs();
    let runs = run_ids(&stage);
    for control in [ui::HeaderControl::Repo, ui::HeaderControl::Actor, ui::HeaderControl::Attention] {
        stage.ui().invoke_focus_control(control);
        stage.settle();
        press(&stage, Key::DownArrow);
        assert_eq!((focused_run(&stage), focused(&stage)), (Some(runs[0]), ui::HeaderControl::None), "{control:?}");
        // 看得出焦點在哪裡：那一列也選取了。
        assert_eq!(ui::RunListData::get(&stage.ui()).get_selected(), 0);
        press_with(&stage, Key::Shift, Key::Backtab);
        assert_eq!((focused_run(&stage), focused(&stage)), (None, ui::HeaderControl::Attention));
    }
    // 清單裡的方向鍵只在清單裡走，到頂也不會跑到篩選列。
    press(&stage, Key::Tab);
    press(&stage, Key::DownArrow);
    assert_eq!(focused_run(&stage), Some(runs[1]));
    for _ in 0..3 {
        press(&stage, Key::UpArrow);
    }
    assert_eq!(focused_run(&stage), Some(runs[0]));
    // 從篩選列回來時，是上次那一列。
    press(&stage, Key::DownArrow);
    press_with(&stage, Key::Shift, Key::Backtab);
    press(&stage, Key::DownArrow);
    assert_eq!(focused_run(&stage), Some(runs[1]));
    // 視窗上緣再往上：繞到最下面，也就是清單（同 C# 版）。
    stage.ui().invoke_focus_control(ui::HeaderControl::Pin);
    press(&stage, Key::UpArrow);
    assert_eq!(focused_run(&stage), Some(runs[1]));
}

#[test]
fn 清單裡的快速鍵_ctrl_f到搜尋框_enter開啟run() {
    let stage = docs();
    stage.ui().invoke_focus_control(ui::HeaderControl::Status);
    press(&stage, Key::DownArrow);
    press(&stage, Key::Return);
    assert!(matches!(&stage.take_outside()[..], [Outside::OpenLink(Opener::Main, _)]));
    press_with(&stage, Key::Control, 'f');
    assert_eq!((focused_run(&stage), focused(&stage)), (None, ui::HeaderControl::Search));
    // 搜尋框裡 Enter 不開 run，打的字也不會到清單。
    type_text(&stage, "eslint");
    press(&stage, Key::Return);
    assert_eq!((rows(&stage), stage.take_outside().len()), (1, 0));
    // 篩選之後選取的那一列不見了：走進清單是看得到的第一列。
    press(&stage, Key::Tab);
    press(&stage, Key::DownArrow);
    assert_eq!(focused_run(&stage), run_ids(&stage).first().copied());
}

/// 三種疊在上面的東西：run 選單、篩選的下拉、輸入框的右鍵選單。一次只有一個，關掉之後焦點回到原本的地方。
#[test]
fn 右鍵選單與下拉_各自的鍵盤與焦點() {
    let stage = docs();
    stage.ui().invoke_focus_control(ui::HeaderControl::Repo);
    press(&stage, Key::DownArrow);
    let runs = run_ids(&stage);
    press_with(&stage, Key::Shift, Key::F10);
    assert!(run_menu(&stage));
    // 選單開著時快速鍵不作用，按鍵都是選單的。
    press_with(&stage, Key::Control, 'f');
    press(&stage, Key::DownArrow);
    assert!(run_menu(&stage) && focused(&stage) == ui::HeaderControl::None);
    // 點篩選列：只關掉選單，不會同時打開下拉（同 WPF）。
    let (x, y) = center(&find(&stage, "Status"));
    headless::click(&stage.ui(), x, y, PointerEventButton::Left);
    stage.settle();
    assert!(!run_menu(&stage) && options(&stage).is_empty());
    assert_eq!(focused_run(&stage), Some(runs[0]));

    // 下拉開著時在清單上按右鍵：一樣只關掉下拉。
    click(&stage, "Status");
    assert!(!options(&stage).is_empty());
    headless::click(&stage.ui(), 480.0, 500.0, PointerEventButton::Right);
    stage.settle();
    assert!(options(&stage).is_empty() && !run_menu(&stage));
    assert_eq!(focused(&stage), ui::HeaderControl::Status);

    // 搜尋框的選單鍵開的是輸入框的選單；Esc 只關掉它，不會清掉搜尋。
    press_with(&stage, Key::Control, 'f');
    type_text(&stage, "build");
    press(&stage, Key::Menu);
    assert!(exists(&stage, "剪下(T)") && !run_menu(&stage));
    press(&stage, Key::Escape);
    assert!(!exists(&stage, "剪下(T)"));
    assert_eq!(ui::HeaderData::get(&stage.ui()).get_search_text(), "build");
    assert_eq!(focused(&stage), ui::HeaderControl::Search);
    type_text(&stage, "x");
    assert_eq!(ui::HeaderData::get(&stage.ui()).get_search_text(), "buildx");
}

// ── 版面 ────────────────────────────────────────────────────────────────

#[test]
fn 篩選列換行_搜尋框從新的一行開始() {
    let stage = docs();
    let line = |stage: &AppStage, label: &str| place(stage, label)[1];
    assert_eq!((line(&stage, "Repo"), line(&stage, "Actor")), (79.0, 79.0));
    assert_eq!(line(&stage, "只看需要注意"), 83.0);

    stage.ui().window().set_size(LogicalSize::new(SMALLEST.0, SMALLEST.1));
    stage.settle();
    assert_eq!((line(&stage, "Repo"), line(&stage, "Actor")), (79.0, 79.0));
    assert_eq!(line(&stage, "只看需要注意"), 117.0);

    // 勾了選項的按鈕變寬，Actor 自己換到第二行，搜尋框再往下一行。
    stage.with(|app| {
        let main = app.ui.main.as_mut().unwrap();
        for (field, value) in [
            (FilterField::Repo, "octo-org/sample-app"),
            (FilterField::Status, "Failure"),
            (FilterField::Actor, "alice"),
        ] {
            main.logic.choose(&mut app.host, &DropdownChoice::Filter { field, value: value.to_owned() });
        }
    });
    assert_eq!((line(&stage, "Repo（1）"), line(&stage, "Actor（1）")), (79.0, 113.0));
    assert_eq!(place(&stage, "Actor（1）")[0], 13.0);
    assert_eq!(line(&stage, "只看需要注意"), 151.0);
    assert_eq!(dead_areas(&stage.ui()), [""; 0]);
}

/// WPF 的每一項右邊都帶著 6 的間距，放得下間距才不換行。
#[test]
fn 篩選列剛好放得下時不換行() {
    let stage = docs();
    let [_, line, right, _] = place(&stage, "只看需要注意");
    /// 間距 6，再加上版面右邊的 12 與框線 1。
    const AFTER: f32 = 6.0 + 12.0 + 1.0;
    for (width, wraps) in [(right + AFTER, false), (right + AFTER - 1.0, true)] {
        stage.ui().window().set_size(LogicalSize::new(width, HEIGHT));
        stage.settle();
        assert_eq!(place(&stage, "只看需要注意")[1] > line, wraps, "{width}");
    }
}

/// Slint 會把圖示縮進「扣掉筆畫」的範圍，不補回來的話箭頭只剩七成。
#[test]
fn 圖示照原本的大小() {
    let stage = docs();
    let [_, top, right, _] = place(&stage, "Repo");
    let picture = Picture::of(&stage.ui());
    // 箭頭的框離右緣 12，寬 10、高 6，上下置中。
    let (left, top) = (right as u32 - 12 - 10, top as u32 + 11);
    let columns: Vec<u32> =
        (0..10).filter(|column| picture.area(left + column, top, 1, 6).any(|pixel| luminance(pixel) > 90.0)).collect();
    assert_eq!(columns, (0..10).collect::<Vec<_>>());
}

// ── 收到系統匣再打開 ────────────────────────────────────────────────────

/// 視窗整個丟掉重建：篩選、搜尋的字、焦點與選取都還在。
#[test]
fn 再打開時和收起來之前一樣() {
    let stage = docs();
    click(&stage, "Status");
    choose(&stage, "失敗");
    press(&stage, Key::Escape);
    press_with(&stage, Key::Control, 'f');
    type_text(&stage, "build");
    for _ in 0..2 {
        press_with(&stage, Key::Shift, Key::LeftArrow);
    }
    let close = |stage: &AppStage| {
        // Alt+F4：焦點留在原地。
        let serial = stage.window_serial();
        stage.send(Event::Window { window: WindowId::Main, serial, notice: WindowNotice::CloseRequested });
        assert!(!stage.is_open());
    };
    close(&stage);
    stage.open();
    assert!(exists(&stage, "Status（1）"));
    assert_eq!(ui::HeaderData::get(&stage.ui()).get_search_text(), "build");
    assert_eq!(focused(&stage), ui::HeaderControl::Search);
    type_text(&stage, "k");
    assert_eq!(ui::HeaderData::get(&stage.ui()).get_search_text(), "buik", "選取的兩個字被換掉");

    // 收起來之前開著的下拉不會自己又打開。
    click(&stage, "Status（1）");
    close(&stage);
    stage.open();
    assert!(options(&stage).is_empty());
    assert_eq!(focused(&stage), ui::HeaderControl::None);

    // 點 ✕ 收起來的，再打開時焦點不在 ✕ 上：按 Enter 才不會又關掉。
    click(&stage, "收到系統匣");
    stage.open();
    press(&stage, Key::Return);
    assert!(stage.is_open());
    // 收起來期間的快照在打開的第一格就看得到。
    stage.with(|app| {
        app.ui
            .main
            .as_mut()
            .unwrap()
            .logic
            .perform(&mut app.host, iigy_presenter::main_view_model::MainAction::ClearFilters)
            .map(drop)
    });
    click(&stage, "收到系統匣");
    stage.publish(data::snapshot("few"));
    stage.open();
    assert_eq!(rows(&stage), 3);
}

/// 切到別的視窗之後才收起來（例如從工作列關掉）：再打開時焦點一樣在原地。
#[test]
fn 不是用中的視窗收起來_焦點也還在() {
    let stage = docs();
    let hide_while_inactive = |stage: &AppStage| {
        let serial = stage.window_serial();
        stage.ui().window().dispatch_event(WindowEvent::WindowActiveChanged(false));
        stage.send(Event::Window { window: WindowId::Main, serial, notice: WindowNotice::ActiveChanged(false) });
        stage.send(Event::Window { window: WindowId::Main, serial, notice: WindowNotice::CloseRequested });
        assert!(!stage.is_open());
        stage.open();
    };
    press_with(&stage, Key::Control, 'f');
    type_text(&stage, "build");
    hide_while_inactive(&stage);
    assert_eq!(focused(&stage), ui::HeaderControl::Search);
    press(&stage, Key::Escape);

    stage.ui().invoke_focus_control(ui::HeaderControl::Status);
    stage.settle();
    hide_while_inactive(&stage);
    assert_eq!(focused(&stage), ui::HeaderControl::Status);

    // 清單的第二列，以及它裡面的按鈕。
    press(&stage, Key::DownArrow);
    press(&stage, Key::DownArrow);
    let second = run_ids(&stage)[1];
    hide_while_inactive(&stage);
    assert_eq!(focused_run(&stage), Some(second));
    press(&stage, Key::Tab);
    hide_while_inactive(&stage);
    let app = stage.app();
    let window = app.ui.main.as_ref().unwrap().window.as_ref().unwrap();
    assert_eq!(window.list.focus_target(), Some(FocusTarget::RowButton(second)));
}

#[test]
fn 每個滑鼠區域都有大小() {
    let stage = docs();
    stage.publish(banner(BannerKind::DatabaseRecovered, "重建了", 1));
    stage.with(|app| app.ui.main.as_mut().unwrap().logic.show_message("訊息"));
    click(&stage, "只看需要注意");
    click(&stage, "Status");
    assert_eq!(dead_areas(&stage.ui()), [""; 0]);
}

#[test]
fn 沒有作用中時只有外框變淡() {
    let stage = docs();
    let edge = |stage: &AppStage| Picture::of(&stage.ui()).at(500, 0);
    assert_eq!(edge(&stage), [0x5A, 0x6F, 0x7C]);
    let serial = stage.window_serial();
    stage.send(Event::Window { window: WindowId::Main, serial, notice: WindowNotice::ActiveChanged(false) });
    assert_eq!(edge(&stage), [0x22, 0x2D, 0x36]);
    stage.ui().window().dispatch_event(WindowEvent::WindowActiveChanged(true));
}

// ── 出錯的時候 ──────────────────────────────────────────────────────────

/// 留著它的話，系統匣的「開啟」只會叫它到前景，主視窗就再也出不來。
#[test]
fn 主視窗顯示不出來就收掉_下次重新建立() {
    let stage = docs();
    // 這裡沒有 Windows 的視窗，顯示一定失敗。
    let notice = WindowNotice::Ready;
    stage.send(Event::Window { window: WindowId::Main, serial: stage.window_serial(), notice });
    assert!(!stage.is_open() && !stage.logic().is_visible());
    assert!(stage.app().ui.error.is_some(), "說明原因");

    stage.send(Event::ErrorClosed);
    stage.open();
    assert!(stage.is_open() && stage.logic().is_visible());
    assert_eq!(rows(&stage), 11);
}

/// 每個事件之後都會重畫，一直失敗時（例如系統的計時器用完）跳對話框的話，關掉又跳。
#[test]
fn 重畫一直失敗時不跳對話框_只用橫幅說明() {
    let stage = docs();
    // 計時器設在隱藏視窗上。
    iigy_win::test_desktop::destroy(stage.app().ui.hidden_window().handle());
    for _ in 0..3 {
        stage.send(Event::HostEvents);
    }
    assert!(stage.app().ui.error.is_none());
    assert_eq!(ui::HeaderData::get(&stage.ui()).get_banner_text(), "發生未預期的錯誤，已記錄到 error.log。");
}

/// 每個視窗各自更新：主視窗的計時器設不了時，開著的設定頁還是要跟著使用者點的變。
#[test]
fn 主視窗更新不了時_設定頁照樣更新() {
    let stage = docs();
    click(&stage, "設定");
    iigy_win::test_desktop::destroy(stage.app().ui.hidden_window().handle());
    let includes_forks = || {
        let app = stage.app();
        let settings = app.ui.settings.as_ref().expect("the settings page");
        ui::SettingsData::get(settings.window.ui()).get_choices().include_forks
    };
    assert!(!includes_forks());
    stage.send(Event::Settings(SettingsEvent::Toggled(SettingsControl::IncludeForks)));
    assert!(includes_forks());
}

/// 選單有自己的訊息迴圈：打開的話，要等使用者關掉它，程式才真的結束。
#[test]
fn 按了結束之後不再開系統匣選單() {
    let stage = docs();
    let request = || Event::Tray(TrayEvent::MenuRequested { anchor: Point::default() });
    stage.send(request());
    assert!(matches!(stage.take_outside()[..], [Outside::TrayMenu { .. }]));
    stage.send(Event::TrayMenuClosed(Some(TrayAction::Exit)));
    stage.send(request());
    assert!(stage.take_outside().is_empty());
}
