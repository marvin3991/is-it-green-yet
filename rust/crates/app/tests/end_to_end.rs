//! 使用者會遇到的事，從啟動到結束整個走一遍：真的視窗、真的 `AppHost` 與引擎、真的資料夾，只有 GitHub 與工作列是假的。
//!
//! winit 一個行程只能開一次訊息迴圈，「重新啟動」與「第二個實例」本來也是另一個行程，所以每一段都在自己的行程、
//! 自己的（看不到的）桌面上跑：測試把自己這個執行檔再執行一次，用環境變數說是哪一段、資料夾在哪裡。

#[path = "support/mod.rs"]
mod support;

use std::cell::{Cell, RefCell};
use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use iigy_app::app::App;
use iigy_app::events::Event;
use iigy_app::runtime::Runtime;
use iigy_app::setup::Setup;
use iigy_app::startup;
use iigy_app::ui::{self, SettingsItem};
use iigy_app::windows::HeaderEvent;
use iigy_core::app_paths::AppPaths;
use iigy_core::localization::AppLanguage;
use iigy_core::models::{AppSettings, DisplayState};
use iigy_core::notifications::{ToastContent, ToastTone};
use iigy_core::settings::SettingsService;
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_presenter::app_startup::TRAY_ARGUMENT;
use iigy_presenter::tray::TrayAction;
use iigy_presenter::window_navigator::DialogWindow;
use iigy_test_support::{FakeGitHub, TempWorkspace, fake_data};
use iigy_win::display::Point;
use iigy_win::memory_guard::WaitingAllocator;
use iigy_win::test_desktop::{
    self, FakeTaskbar, MemoryLimit, NoMoreWindows, on_private_desktop, post_click, post_right_click, press_escape,
    press_key,
};
use iigy_win::window_control::ShowState;
use iigy_win::{InstanceNames, SystemClock, TrayEvent, WindowHandle, display, window_control};
use slint::{Global, Model};
use support::real::{
    self, center, click_label, confirm, gone, handle, main_ui, main_window, open, open_dialog, pixels, repo_manager,
    rows, settings, shown, toast, tray,
};
use support::script::Script;
use support::{headless, stage, world};

// 和正式的執行檔一樣：記憶體不夠的那幾段靠它。
#[global_allocator]
static ALLOCATOR: WaitingAllocator = WaitingAllocator;

/// 60 筆分在 3 個 repo。
const RUNS: usize = 60;

/// 進行中的只有一筆，提示才是單獨一則。
const FEW: usize = 11;

/// 進行中的那一筆。
const RUNNING: i64 = 9_000_002;

/// 這個程式的視窗類別。
const CLASS: &str = "IsItGreenYet.Window";

/// 虛擬鍵碼：空白鍵、「下」、選單鍵。
const SPACE: u16 = 0x20;
const DOWN: u16 = 0x28;
const MENU_KEY: u16 = 0x5D;

// ── 每一段一個行程 ──────────────────────────────────────────────────────

const PART: &str = "IIGY_END_TO_END_PART";
const FOLDER: &str = "IIGY_END_TO_END_FOLDER";

type Part = (&'static str, fn(AppPaths));

/// 這個行程是某一段：在看不到的桌面上做完，回 `true`。
fn run_part(parts: &[Part]) -> bool {
    let Ok(name) = std::env::var(PART) else { return false };
    let paths = AppPaths::new(std::env::var_os(FOLDER).expect("a folder"));
    let (_, part) = parts.iter().find(|(known, _)| *known == name).expect("a known part");
    let part = *part;
    // 同正式的 main：整個流程都不能靠 exe 旁邊或 PATH 裡的 DLL。
    iigy_win::process_info::load_system_libraries_only().expect("the DLL search order");
    on_private_desktop(move || part(paths));
    true
}

fn start_part(folder: &Path, part: &str) -> Child {
    let test = std::thread::current().name().expect("the test's name").to_owned();
    let mut command = Command::new(std::env::current_exe().expect("this executable"));
    command.args([&test, "--exact", "--nocapture"]).env(PART, part).env(FOLDER, folder);
    command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("a new process")
}

fn finish(part: &str, child: Child) {
    let output = child.wait_with_output().expect("the process ended");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    println!("── {part}（{}）──\n{}{}", output.status, text(&output.stdout), text(&output.stderr));
    assert!(output.status.success(), "「{part}」失敗，內容在上面");
}

/// 一段一段依序執行，用同一個資料夾，像使用者關掉再打開。
fn one_after_another(parts: &[Part]) {
    if run_part(parts) {
        return;
    }
    let workspace = TempWorkspace::new();
    for (name, _) in parts {
        finish(name, start_part(workspace.root(), name));
    }
}

// ── 環境 ────────────────────────────────────────────────────────────────

struct World {
    github: Arc<FakeGitHub>,
    /// 開過的網址。
    urls: Rc<RefCell<Vec<String>>>,
}

/// 名稱依資料夾而定：同一個資料夾的行程互相認得，不同測試的不會。
fn arrange(paths: &AppPaths, runs: usize) -> (Setup, World) {
    let time = Arc::new(SystemClock);
    let github = world::github(time.clone(), runs);
    let mut setup = stage::fake_setup("end-to-end", paths, github.clone(), time);
    let folder = paths.root_directory().file_name().expect("a folder").to_string_lossy().into_owned();
    setup.names = InstanceNames::with_suffix(&format!("-{folder}"));
    setup.processes = Arc::new(world::SignedInGh);
    let urls: Rc<RefCell<Vec<String>>> = Rc::default();
    let opened = urls.clone();
    setup.outside.open_url = Box::new(move |url| {
        opened.borrow_mut().push(url.to_string());
        Ok(())
    });
    (setup, World { github, urls })
}

fn taskbar() -> Rc<FakeTaskbar> {
    Rc::new(FakeTaskbar::new(|_| true))
}

fn settings_service(paths: &AppPaths) -> SettingsService {
    SettingsService::new(paths.settings_path(), Arc::new(SystemClock), AppLanguage::TraditionalChinese)
}

/// 啟動之前先存好的設定。
fn save_settings(paths: &AppPaths, change: impl FnOnce(&mut AppSettings)) {
    let mut settings = AppSettings { language: AppLanguage::TraditionalChinese, ..AppSettings::default() };
    change(&mut settings);
    settings_service(paths).save(&settings).expect("a settings file");
}

fn saved_settings(paths: &AppPaths) -> AppSettings {
    settings_service(paths).load().expect("a settings file")
}

/// 正常結束之後資料庫的附屬檔不會留著。
fn is_database_closed(paths: &AppPaths) -> bool {
    paths.cache_db_path().exists() && !paths.root_directory().join("cache.db-wal").exists()
}

// ── 操作 ────────────────────────────────────────────────────────────────

fn loaded(runs: usize) -> impl Fn(&Runtime) -> bool {
    move |runtime| shown(main_window)(runtime) && rows(runtime) == runs
}

/// 從輪到這一步起過了 `time`。
fn waited(time: Duration) -> impl FnMut(&Runtime) -> bool {
    let mut started = None;
    move |_| started.get_or_insert_with(Instant::now).elapsed() >= time
}

/// 在第 `row` 列標題右邊的空白處按右鍵。
fn right_click_row(runtime: &Runtime, row: usize) {
    /// 第一行字的中間離這一列上緣多遠。
    const TITLE_LINE: f64 = 17.0;
    const X: f64 = 480.0;
    let items = ElementQuery::from_root(&main_ui(runtime).expect("an open window"))
        .match_descendants()
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all();
    let item = items.iter().find(|item| item.accessible_item_index() == Some(row)).expect("a visible row");
    let (window, y) = (open(runtime, main_window), f64::from(item.absolute_position().y) + TITLE_LINE);
    post_right_click(window, pixels(window, X), pixels(window, y));
}

fn is_menu_open(runtime: &Runtime) -> bool {
    main_ui(runtime).is_some_and(|ui| ui::RunListData::get(&ui).get_menu_open())
}

/// 點主視窗裡報讀名稱是 `label` 的元件。
fn click(runtime: &Runtime, label: &str) {
    click_label(open(runtime, main_window), &main_ui(runtime).expect("an open window"), label);
}

fn exists(runtime: &Runtime, label: &str) -> bool {
    main_ui(runtime).is_some_and(|ui| headless::exists(&ui, label))
}

fn answer(runtime: &Runtime, label: &str) {
    let window = open(runtime, confirm);
    let click = |app: &mut App| {
        click_label(window, app.ui.confirm.as_ref().expect("a dialog").window.ui(), label);
    };
    runtime.with_app(click).expect("still running");
}

fn banner(runtime: &Runtime) -> String {
    main_ui(runtime).map(|ui| ui::HeaderData::get(&ui).get_banner_text().into()).unwrap_or_default()
}

fn message(runtime: &Runtime) -> String {
    main_ui(runtime).map(|ui| ui::HeaderData::get(&ui).get_message().into()).unwrap_or_default()
}

/// 設定頁：焦點移到這個元件，按空白鍵。
fn press_setting(runtime: &Runtime, item: SettingsItem) {
    let focus = |app: &mut App| {
        app.ui.settings.as_ref().expect("the settings page").window.ui().invoke_focus_item(item, false);
    };
    runtime.with_app(focus).expect("still running");
    press_key(open(runtime, settings), SPACE);
}

fn draft<T>(
    runtime: &Runtime,
    read: impl FnOnce(&iigy_presenter::settings_view_model::SettingsDraft) -> T,
) -> Option<T> {
    runtime.with_app(|app| Some(read(&app.ui.settings.as_ref()?.logic.view().draft))).flatten()
}

fn repo_rows(runtime: &Runtime) -> Vec<ui::RepoRow> {
    let rows = |app: &mut App| {
        let ui = app.ui.repo_manager.as_ref()?.window.ui();
        Some(ui::RepoManagerData::get(ui).get_rows().iter().collect())
    };
    runtime.with_app(rows).flatten().unwrap_or_default()
}

/// 標題列的 ✕。
fn click_close(runtime: &Runtime) {
    let label = main_ui(runtime).map(|ui| ui::HeaderData::get(&ui).get_close_label()).expect("an open window");
    click(runtime, &label);
}

/// 進行中的那一筆失敗了，馬上重抓。
fn fail_the_running_one(runtime: &Runtime, world: &World) {
    let repo = world.github.world(fake_data::REPO_NAME);
    let run = repo.runs.lock().iter().find(|run| run.id() == RUNNING).cloned().expect("a running run");
    // GitHub 的時間只到秒：和程式啟動在同一秒的話，會被當成啟動之前就結束的，不通知（兩個版本都一樣）。
    fake_data::complete(&run, "failure", SystemClock.utc_now() + TimeSpan::from_secs(1));
    tray(runtime, TrayAction::Refresh);
}

/// 畫面上那一筆已經是失敗了。
fn is_failure_known(runtime: &Runtime) -> bool {
    let known = |app: &mut App| {
        let list = app.ui.main.as_ref()?.logic.view(app.host.settings()).run_list;
        Some(list.rows.iter().any(|row| row.run_id == RUNNING && row.state.display == DisplayState::Failure))
    };
    runtime.with_app(known).flatten() == Some(true)
}

// ── 選單、寫入、篩選 ────────────────────────────────────────────────────

#[test]
fn 一般啟動_重跑與取消都先確認_篩選與搜尋() {
    one_after_another(&[("一般啟動", |paths| {
        save_settings(&paths, |settings| settings.allow_write_actions = true);
        let (setup, world) = arrange(&paths, RUNS);
        let _taskbar = taskbar();
        let script = filtering(cancelling(rerunning(Script::default(), &world), &world));
        assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
        assert!(is_database_closed(&paths));
    })]);
}

/// 這個標題的 run 裡最上面的一列。
fn row_of(runtime: &Runtime, title: &str) -> Option<usize> {
    let rows = ui::RunListData::get(&main_ui(runtime)?).get_rows();
    let row = rows.iter().find(|row| row.title == title)?;
    row.index.try_into().ok()
}

fn rerunning(script: Script, world: &World) -> Script {
    let failed = |runtime: &Runtime| row_of(runtime, "Fix login flow for SSO users").expect("a failed run");
    let (sent, changed) = (world.github.clone(), world.github.clone());
    script
        .step("第一份快照出現，在失敗的那一列按右鍵", loaded(RUNS), move |runtime| {
            right_click_row(runtime, failed(runtime));
        })
        .step("選單打開，選「重跑失敗的 job」", is_menu_open, |runtime| click(runtime, "重跑失敗的 job"))
        .step("先確認：主視窗停用，還沒有送出", shown(confirm), move |runtime| {
            assert!(!test_desktop::is_enabled(open(runtime, main_window)));
            assert_eq!(sent.posts(), [""; 0]);
            answer(runtime, "重跑失敗的 job");
        })
        .step(
            "確認之後才送出，訊息條說已送出",
            |runtime| gone(confirm)(runtime) && message(runtime) == "已送出重跑。",
            move |runtime| {
                assert_eq!(changed.posts(), ["/repos/octo-org/sample-app/actions/runs/9000001/rerun-failed-jobs"]);
                // GitHub 那邊開始第 2 次嘗試。
                let world = changed.world(fake_data::REPO_NAME);
                let run = world.runs.lock().iter().find(|run| run.id() == 9_000_001).cloned().expect("the first run");
                run.set("status", "queued");
                run.set("conclusion", serde_json::Value::Null);
                run.set("run_attempt", 2);
                run.set("updated_at", fake_data::time(SystemClock.utc_now()));
                tray(runtime, TrayAction::Refresh);
            },
        )
        .step(
            "清單跟著變成第 2 次嘗試",
            |runtime| {
                let ui = main_ui(runtime).expect("an open window");
                ui::RunListData::get(&ui).get_rows().iter().any(|row| row.attempt == "第 2 次嘗試")
            },
            |_| {},
        )
}

/// 取消進行中的那一筆：第一次按「不要」，第二次才真的取消。
fn cancelling(script: Script, world: &World) -> Script {
    let list = |runtime: &Runtime| {
        let list = |app: &mut App| app.ui.main.as_ref().map(|main| main.logic.view(app.host.settings()).run_list);
        runtime.with_app(list).flatten().expect("the run list")
    };
    let open_menu = |runtime: &Runtime| {
        right_click_row(runtime, row_of(runtime, "Update dependencies").expect("a running run"));
    };
    let (before, after) = (world.github.clone(), world.github.clone());
    script
        .step(
            "用方向鍵從選取的那一列往下走",
            |_| true,
            move |runtime| {
                let list = list(runtime);
                let position = |run_id| list.rows.iter().position(|row| row.run_id == run_id).expect("in the list");
                for _ in position(list.selected_run_id.expect("selected"))..position(RUNNING) {
                    press_key(open(runtime, main_window), DOWN);
                }
            },
        )
        .step(
            "走到進行中的那一筆，按選單鍵",
            move |runtime| list(runtime).selected_run_id == Some(RUNNING),
            |runtime| press_key(open(runtime, main_window), MENU_KEY),
        )
        .step("選「取消這次執行」", is_menu_open, |runtime| click(runtime, "取消這次執行"))
        .step("按「不要」", shown(confirm), |runtime| press_escape(open(runtime, confirm)))
        .step("沒有送出任何東西，焦點回到主視窗", gone(confirm), move |runtime| {
            assert_eq!(before.posts().len(), 1);
            assert!(test_desktop::is_enabled(open(runtime, main_window)));
            open_menu(runtime);
        })
        .step("再選一次", is_menu_open, |runtime| click(runtime, "取消這次執行"))
        .step("這次按「取消這次執行」", shown(confirm), |runtime| answer(runtime, "取消這次執行"))
        .step("送出取消", move |runtime| gone(confirm)(runtime) && after.posts().len() == 2, {
            let github = world.github.clone();
            move |_| {
                let expected = "/repos/octo-org/sample-app/actions/runs/9000002/cancel";
                assert_eq!(github.posts()[1], expected);
            }
        })
}

fn filtering(script: Script) -> Script {
    let options =
        |runtime: &Runtime| main_ui(runtime).map_or(0, |ui| ui::HeaderData::get(&ui).get_options().row_count());
    let search = |runtime: &Runtime| main_ui(runtime).is_some_and(|ui| ui.get_search_focused());
    script
        .step("打開 Status 的下拉", |_| true, |runtime| click(runtime, "Status"))
        .step(
            "選第一個選項",
            move |runtime| options(runtime) > 0,
            |runtime| {
                let ui = main_ui(runtime).expect("an open window");
                let label = ui::HeaderData::get(&ui).get_options().row_data(0).expect("an option").text;
                let option = ElementHandle::find_by_accessible_label(&ui, &label)
                    .find(|element| element.accessible_role() == Some(AccessibleRole::Checkbox));
                real::click_element(open(runtime, main_window), &option.expect("an option"));
            },
        )
        .step(
            "清單變少，下拉還開著",
            move |runtime| (1..RUNS).contains(&rows(runtime)) && options(runtime) > 0,
            |runtime| press_escape(open(runtime, main_window)),
        )
        .step(
            "Esc 收起下拉，按「清除篩選」",
            move |runtime| options(runtime) == 0,
            |runtime| {
                click(runtime, "清除篩選");
            },
        )
        .step("全部又出現，點搜尋框", |runtime| rows(runtime) == RUNS, |runtime| click(runtime, "搜尋"))
        .step("打字", search, |runtime| {
            for key in b"NIGHTLY" {
                press_key(open(runtime, main_window), u16::from(*key));
            }
        })
        .step(
            "只剩符合的",
            |runtime| (1..RUNS).contains(&rows(runtime)) && exists(runtime, "清除篩選"),
            |runtime| press_escape(open(runtime, main_window)),
        )
        .step("Esc 清掉搜尋", |runtime| rows(runtime) == RUNS, |_| {})
}

// ── 系統匣、提示、結束 ──────────────────────────────────────────────────

#[test]
fn 從系統匣啟動_提示不搶焦點_點了開連結_收起來再結束() {
    one_after_another(&[("系統匣", |paths| {
        save_settings(&paths, |_| {});
        let (mut setup, world) = arrange(&paths, FEW);
        setup.arguments = vec![TRAY_ARGUMENT.to_owned()];
        let taskbar = taskbar();
        let (urls, icon) = (world.urls.clone(), taskbar.clone());
        let snapshot = |runtime: &Runtime| {
            let count = |app: &mut App| app.host.latest_snapshot().map_or(0, |snapshot| snapshot.rows.len());
            runtime.with_app(count) == Some(FEW)
        };
        let script = Script::default()
            .step("引擎抓到資料，沒有任何視窗", snapshot, move |runtime| {
                assert!(gone(main_window)(runtime));
                fail_the_running_one(runtime, &world);
            })
            .step(
                "進行中的那一筆失敗了：跳提示，不搶焦點，主視窗沒有出來",
                shown(toast),
                |runtime| {
                    let window = open(runtime, toast);
                    assert!(!window_control::is_active(window) && test_desktop::is_topmost(window));
                    assert!(gone(main_window)(runtime));
                    let (x, y) = center(real::bounds(window));
                    let area = real::bounds(window);
                    post_click(window, x - area.left, y - area.top);
                },
            )
            .step("點了就開那一筆，提示關掉，主視窗還是收著", gone(toast), move |runtime| {
                assert_eq!(urls.take(), ["https://github.com/octo-org/sample-app/actions/runs/9000002"]);
                assert!(gone(main_window)(runtime));
                icon.click_icon();
            })
            .step("點系統匣圖示才叫出主視窗，內容是最新的", loaded(FEW), click_close)
            .step("按 ✕ 收到系統匣，程式還在", gone(main_window), |_| {});
        assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
        let calls = taskbar.take();
        assert_eq!(calls.last().map(|call| call.message), Some(test_desktop::ICON_REMOVED), "圖示拿掉了");
        assert!(is_database_closed(&paths));
    })]);
}

#[test]
fn 收起來再打開三十次_資源沒有增加() {
    one_after_another(&[("收起來再打開", |paths| {
        save_settings(&paths, |_| {});
        let (setup, _) = arrange(&paths, RUNS);
        let taskbar = taskbar();
        /// 前幾次會載入以後一直用的東西（字型、系統的 DLL）。
        const WARM_UP: usize = 10;
        const ROUNDS: usize = 30;
        let before = Rc::new(Cell::new(None));
        let mut script = Script::default().step("主視窗出現", loaded(RUNS), |_| {});
        for round in 0..WARM_UP + ROUNDS {
            let (icon, before) = (taskbar.clone(), before.clone());
            script = script
                .step("收到系統匣", loaded(RUNS), |runtime| test_desktop::post_close(open(runtime, main_window)))
                .step("再打開", gone(main_window), move |_| {
                    if round + 1 == WARM_UP {
                        before.set(Some(test_desktop::resources()));
                    }
                    icon.click_icon();
                });
        }
        script = script
            .step("最後一次收起來", loaded(RUNS), |runtime| test_desktop::post_close(open(runtime, main_window)))
            .step("數量和暖機之後一樣", gone(main_window), move |_| {
                let (before, after) = (before.get().expect("measured"), test_desktop::resources());
                println!("{before:?}\n{after:?}");
                /// 剛收掉的視窗有時還沒放完（看過差 4 個）；每次漏掉一個的話會多出 `ROUNDS` 個。
                const OBJECTS: u32 = 10;
                /// 系統的執行緒池偶爾多幾個。
                const HANDLES: u32 = 15;
                /// 配置器留著的空間會起伏；一個主視窗的點陣圖就有 2.4 MB，漏掉一次以上看得出來。
                const MEMORY: usize = 2 * 1024 * 1024;
                assert!(after.gdi <= before.gdi + OBJECTS && after.user <= before.user + OBJECTS, "GDI、USER 物件");
                assert!(after.handles <= before.handles + HANDLES, "控制代碼");
                assert!(after.memory <= before.memory + MEMORY, "記憶體");
            });
        assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
    })]);
}

#[test]
fn 登出時當場收尾_然後自己結束() {
    one_after_another(&[("登出", |paths| {
        save_settings(&paths, |_| {});
        let (setup, _) = arrange(&paths, RUNS);
        let taskbar = taskbar();
        let checked = paths.clone();
        let script = Script::default()
            .step("主視窗出現", loaded(RUNS), move |runtime| {
                let hidden = runtime.with_app(|app| app.ui.hidden_window().handle()).expect("still running");
                window_control::set_bounds(
                    open(runtime, main_window),
                    iigy_win::display::Rect { left: 40, top: 50, right: 940, bottom: 650 },
                );
                test_desktop::end_session(hidden);
                // 返回之後 Windows 隨時會結束這個行程，所以這時就要全部收好。
                assert!(runtime.with_app(|_| ()).is_none(), "收尾了");
                assert!(is_database_closed(&checked));
                assert_eq!(saved_settings(&checked).window.width, 900.0, "視窗的位置存好了");
                // 安裝程式請程式關掉時（Restart Manager）送的訊息一樣，但 Windows 不會替它結束行程。
            })
            .ends_by_itself();
        assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
        assert_eq!(taskbar.take().last().map(|call| call.message), Some(test_desktop::ICON_REMOVED));
    })]);
}

/// 選單有自己的訊息迴圈，不關掉的話程式要等使用者來關才結束。
#[test]
fn 登出時系統匣選單開著_一樣自己結束() {
    one_after_another(&[("選單開著時登出", |paths| {
        /// 沒有人會來關選單：程式自己關不掉的話，隔這麼久替它關，測試才會結束。
        const ENOUGH: Duration = Duration::from_secs(20);
        save_settings(&paths, |_| {});
        let (setup, _) = arrange(&paths, RUNS);
        let _taskbar = taskbar();
        let (closed_for_it, closes) = std::sync::mpsc::channel();
        let script = Script::default()
            .step("打開系統匣選單", loaded(RUNS), |runtime| {
                runtime.send(Event::Tray(TrayEvent::MenuRequested { anchor: Point::default() }));
            })
            .step(
                "選單開著時登出",
                |_| window_control::in_system_loop(),
                move |runtime| {
                    let window = runtime.with_app(|app| app.ui.hidden_window().handle()).expect("still running");
                    std::thread::spawn(move || {
                        std::thread::sleep(ENOUGH);
                        // 收的那一邊不在了，就是已經結束了。
                        let _ = closed_for_it.send(());
                        press_escape(window);
                    });
                    test_desktop::end_session(window);
                },
            )
            .ends_by_itself();
        assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
        assert!(closes.try_recv().is_err(), "選單一直開著");
    })]);
}

#[test]
fn 存下來的大小大得離譜_主視窗照樣打得開() {
    one_after_another(&[("離譜的大小", |paths| {
        const ABSURD: f64 = 1e9;
        save_settings(&paths, |settings| {
            settings.window.left = Some(0.0);
            settings.window.top = Some(0.0);
            settings.window.width = ABSURD;
            settings.window.height = ABSURD;
        });
        let (setup, _) = arrange(&paths, RUNS);
        let _taskbar = taskbar();
        let script = Script::default().step("主視窗出現", loaded(RUNS), |_| {});
        assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
    })]);
}

// ── 設定、語言、靜音 ────────────────────────────────────────────────────

#[test]
fn 改過的設定與靜音_重新啟動之後還在() {
    one_after_another(&[("改設定", change_settings), ("重新啟動", settings_survived)]);
}

fn change_settings(paths: AppPaths) {
    save_settings(&paths, |_| {});
    let (setup, _) = arrange(&paths, RUNS);
    let _taskbar = taskbar();
    let mute = |runtime: &Runtime| {
        let label = repo_rows(runtime)[0].mute_name.clone();
        let window = open(runtime, repo_manager);
        let click = |app: &mut App| {
            click_label(window, app.ui.repo_manager.as_ref().expect("open").window.ui(), &label);
        };
        runtime.with_app(click).expect("still running");
    };
    let script = Script::default()
        .step("主視窗出現，點標題列的 repo 管理", loaded(RUNS), |runtime| click(runtime, "repo 管理"))
        .step("靜音第一個 repo", |runtime| shown(repo_manager)(runtime) && repo_rows(runtime).len() == 3, mute)
        .step(
            "引擎存好了",
            |runtime| repo_rows(runtime).first().is_some_and(|row| !row.monitored),
            |runtime| press_escape(open(runtime, repo_manager)),
        )
        .step("點標題列的設定", gone(repo_manager), |runtime| click(runtime, "設定"))
        .step("關掉「關閉時收到系統匣」", shown(settings), |runtime| {
            press_setting(runtime, SettingsItem::MinimizeToTray);
        })
        .step(
            "選英文",
            |runtime| draft(runtime, |draft| draft.minimize_to_tray) == Some(false),
            |runtime| {
                press_setting(runtime, SettingsItem::English);
            },
        )
        .step(
            "儲存",
            |runtime| draft(runtime, |draft| draft.language) == Some(AppLanguage::English),
            |runtime| press_setting(runtime, SettingsItem::Save),
        )
        .step(
            "馬上變成英文",
            |runtime| gone(settings)(runtime) && exists(runtime, "Settings"),
            |runtime| {
                assert!(exists(runtime, "Repo manager") && !exists(runtime, "設定"));
                // 不收到系統匣了：✕ 就是結束。
                click_close(runtime);
            },
        )
        .ends_by_itself();
    assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
}

fn settings_survived(paths: AppPaths) {
    let (setup, _) = arrange(&paths, RUNS);
    let _taskbar = taskbar();
    let script = Script::default()
        .step(
            "一開始就是英文",
            |runtime| shown(main_window)(runtime) && exists(runtime, "Settings"),
            |runtime| open_dialog(runtime, DialogWindow::RepoManager),
        )
        .step(
            "靜音的 repo 還是靜音",
            |runtime| shown(repo_manager)(runtime) && repo_rows(runtime).len() == 3,
            |runtime| {
                let rows = repo_rows(runtime);
                assert_eq!(rows.iter().filter(|row| !row.monitored).count(), 1);
                assert!(rows.iter().any(|row| row.mute_text == "Unmute"));
                press_escape(open(runtime, repo_manager));
            },
        )
        .step("設定頁也是改過的樣子", gone(repo_manager), |runtime| {
            open_dialog(runtime, DialogWindow::Settings)
        })
        .step("✕ 還是結束程式", shown(settings), |runtime| {
            assert_eq!(draft(runtime, |draft| draft.minimize_to_tray), Some(false));
            assert_eq!(draft(runtime, |draft| draft.language), Some(AppLanguage::English));
            press_escape(open(runtime, settings));
        })
        .step("關掉設定頁", gone(settings), click_close)
        .ends_by_itself();
    assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
}

#[test]
fn 每個視窗都開著時換語言_全部跟著換() {
    one_after_another(&[("換語言", |paths| {
        save_settings(&paths, |_| {});
        let (setup, _) = arrange(&paths, RUNS);
        let taskbar = taskbar();
        let (before, after) = (taskbar.clone(), taskbar.clone());
        let lasting = || ToastContent {
            title: "octo-org/sample-app · CI 失敗".to_owned(),
            lines: Vec::new(),
            more_text: None,
            tone: ToastTone::Failure,
            duration: TimeSpan::from_mins(5),
            open_url: None,
        };
        let title = |runtime: &Runtime| {
            let title =
                |app: &mut App| Some(ui::RepoManagerData::get(app.ui.repo_manager.as_ref()?.window.ui()).get_title());
            runtime.with_app(title).flatten().unwrap_or_default()
        };
        let toast_button = |runtime: &Runtime| {
            let label = |app: &mut App| {
                let window = app.ui.toast.as_ref()?.window.as_ref()?;
                Some(ui::ToastData::get(window.window.ui()).get_close_label())
            };
            runtime.with_app(label).flatten().unwrap_or_default()
        };
        let script = Script::default()
            .step("主視窗出現，從系統匣開 repo 管理", loaded(RUNS), |runtime| {
                open_dialog(runtime, DialogWindow::RepoManager);
            })
            .step("再開設定頁", shown(repo_manager), |runtime| open_dialog(runtime, DialogWindow::Settings))
            .step("再跳一則提示", shown(settings), move |runtime| {
                let present = |app: &mut App| {
                    app.ui.toast.as_mut().expect("the toast").logic.present(lasting());
                };
                runtime.with_app(present).expect("still running");
                runtime.send(Event::HostEvents);
            })
            .step("四個視窗都在，選英文", shown(toast), move |runtime| {
                assert_eq!((title(runtime).as_str(), toast_button(runtime).as_str()), ("repo 管理", "關閉"));
                before.take();
                press_setting(runtime, SettingsItem::English);
            })
            .step(
                "儲存",
                |runtime| draft(runtime, |draft| draft.language) == Some(AppLanguage::English),
                |runtime| press_setting(runtime, SettingsItem::Save),
            )
            .step(
                "開著的全部變成英文，系統匣也是",
                move |runtime| gone(settings)(runtime) && title(runtime) == "Repo manager",
                move |runtime| {
                    assert!(exists(runtime, "Settings") && exists(runtime, "Close to tray"));
                    assert_eq!(toast_button(runtime), "Close");
                    let tooltips: Vec<String> = after.take().into_iter().map(|call| call.tooltip).collect();
                    let last = tooltips.last().expect("a new tooltip");
                    assert!(last.contains("in progress"), "{last}");
                    assert!(repo_rows(runtime).iter().all(|row| row.mute_text == "Mute"));
                    press_escape(open(runtime, repo_manager));
                },
            )
            .step("關掉 repo 管理", gone(repo_manager), |_| {});
        assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
    })]);
}

/// 縮到最小的視窗在螢幕外面，不能照著它置中（WPF 的 `CenterOwner` 這時也改在螢幕中間）。
#[test]
fn 主視窗縮到最小時從系統匣開設定頁_出現在螢幕中間() {
    one_after_another(&[("縮到最小", |paths| {
        save_settings(&paths, |_| {});
        let (setup, _) = arrange(&paths, RUNS);
        let _taskbar = taskbar();
        let script = Script::default()
            .step("縮到最小", loaded(RUNS), |runtime| {
                window_control::set_show_state(open(runtime, main_window), ShowState::Minimized);
            })
            .step(
                "開設定頁",
                |runtime| window_control::show_state(open(runtime, main_window)) == ShowState::Minimized,
                |runtime| open_dialog(runtime, DialogWindow::Settings),
            )
            .step("在螢幕中間，仍然屬於主視窗", shown(settings), |runtime| {
                let window = open(runtime, settings);
                let work = display::monitor_of_window(window).expect("a monitor").work_area;
                assert_eq!(center(real::bounds(window)), center(work));
                assert_eq!(test_desktop::owner_of(window), handle(runtime, main_window));
            });
        assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
    })]);
}

// ── 事情擠在一起 ────────────────────────────────────────────────────────

/// 電腦很忙時，點了「設定」又馬上關掉主視窗：兩件事在同一輪處理完，輪到真的建立設定頁的視窗時，它的擁有者已經不在了。
#[test]
fn 對話框還沒建好主視窗就收起來_對話框照樣出現() {
    one_after_another(&[("擠在一起", |paths| {
        save_settings(&paths, |_| {});
        let (setup, _) = arrange(&paths, RUNS);
        let taskbar = taskbar();
        let script = Script::default()
            .step("開設定頁，同時收起主視窗", loaded(RUNS), |runtime| {
                open_dialog(runtime, DialogWindow::Settings);
                runtime.send(Event::Header(HeaderEvent::CloseClicked));
            })
            .step(
                "設定頁在螢幕中間，主視窗收起來了",
                |runtime| shown(settings)(runtime) && gone(main_window)(runtime),
                move |runtime| {
                    let window = open(runtime, settings);
                    let work = display::monitor_of_window(window).expect("a monitor").work_area;
                    assert_eq!(center(real::bounds(window)), center(work));
                    assert!(window_control::is_active(window));
                    taskbar.click_icon();
                },
            )
            .step("主視窗又叫得出來", loaded(RUNS), |runtime| press_escape(open(runtime, settings)))
            .step("設定頁關得掉", gone(settings), |runtime| {
                assert!(test_desktop::is_enabled(open(runtime, main_window)));
            });
        assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
    })]);
}

/// 移動視窗時 Windows 跑自己的訊息迴圈，提示的視窗要等它結束才建得起來：那之前不可以開始倒數。
#[test]
fn 抓著視窗時來的提示_放開之後才開始倒數() {
    one_after_another(&[("抓著視窗", |paths| {
        save_settings(&paths, |settings| settings.failure_toast_seconds = tuning::FAILURE_TOAST_MIN_SECONDS);
        let (setup, world) = arrange(&paths, FEW);
        let _taskbar = taskbar();
        // 引擎先等一下有沒有別的可以合併，之後的那一步才送出提示。
        let until_sent = (tuning::NOTIFICATION_MERGE_WINDOW + tuning::ENGINE_TICK).to_duration();
        let mut known_since = None;
        let script = Script::default()
            .step("抓住標題列", loaded(FEW), |runtime| test_desktop::start_moving(open(runtime, main_window)))
            .step(
                "抓著的時候一筆失敗了",
                |_| window_control::in_system_loop(),
                move |runtime| fail_the_running_one(runtime, &world),
            )
            .step(
                "提示已經來了：還沒開始倒數，放開",
                move |runtime| {
                    let is_sent = is_failure_known(runtime)
                        && known_since.get_or_insert_with(Instant::now).elapsed() > until_sent;
                    is_sent || !window_control::in_system_loop()
                },
                |runtime| {
                    // 使用者剛好點了滑鼠的話，移動已經結束了（見 `start_moving`）：同樣是放開。
                    if window_control::in_system_loop() {
                        let counting = |app: &mut App| app.ui.toast.as_ref().map(|toast| toast.logic.view().is_some());
                        assert_eq!(runtime.with_app(counting).flatten(), Some(false), "還看不到就開始倒數");
                        press_escape(open(runtime, main_window));
                    }
                },
            )
            .step("提示這時才出現", shown(toast), |_| assert!(!window_control::in_system_loop()))
            .step("時間到自己關掉", gone(toast), |_| {});
        assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
    })]);
}

/// 收在系統匣時記憶體不夠，使用者點了好幾次：還回來之後只打開一次，關掉就是關掉。
#[test]
fn 記憶體不夠時點了好幾次_之後只打開一次() {
    one_after_another(&[("記憶體不夠", |paths| {
        /// 收著時夠用，但不夠畫一格（1000 × 640，加上預留的大約 4 MB）。
        const LEFT: usize = 2 * 1024 * 1024;
        /// 每次隔這麼久點：和重試的間隔錯開，才會落在不同的時刻。
        const APART: Duration = Duration::from_millis(230);
        save_settings(&paths, |_| {});
        let (setup, _) = arrange(&paths, RUNS);
        let taskbar = taskbar();
        let shortage = Rc::new(RefCell::new(None));
        let (begins, ends) = (shortage.clone(), shortage);
        let mut script = Script::default().step("收到系統匣", loaded(RUNS), click_close).step(
            "記憶體不夠了",
            |_| test_desktop::find_window(CLASS).is_none(),
            move |_| drop(begins.replace(Some(MemoryLimit::begin(LEFT)))),
        );
        for _ in 0..4 {
            let icon = taskbar.clone();
            script = script.step("隔一下點一次", waited(APART), move |_| icon.click_icon());
        }
        let script = script
            .step("還是打不開", waited(Duration::from_secs(1)), move |runtime| {
                assert!(gone(main_window)(runtime));
                drop(ends.take());
            })
            .step("放開之後自己打開，馬上關掉", loaded(RUNS), click_close)
            .step("不會又跳出來", waited(Duration::from_secs(2)), |runtime| assert!(gone(main_window)(runtime)));
        assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
    })]);
}

/// 對話框在顯示的途中就要畫第一格；畫不出來時不可以留下一個看不到的對話框，主視窗還被它停用著。
#[test]
fn 記憶體不夠時打不開設定頁_主視窗照樣能用() {
    one_after_another(&[("記憶體不夠", |paths| {
        /// 不夠畫設定頁的第一格（720 × 560，每個像素 4 個位元組，1.5 MB），其他的都夠。
        const LEFT: usize = 1024 * 1024;
        const SHORTAGE: Duration = Duration::from_secs(2);
        save_settings(&paths, |_| {});
        let (mut setup, _) = arrange(&paths, RUNS);
        let _taskbar = taskbar();
        let explained = Rc::new(Cell::new(false));
        let told = explained.clone();
        setup.outside.show_message = Box::new(move |_, _| told.set(true));
        let script = Script::default()
            .step("主視窗出現", loaded(RUNS), |_| {})
            // 剛啟動時系統還在替這個行程開執行緒，那時不夠的話 Windows 會直接結束它。
            .step(
                "安靜下來之後，記憶體不夠時開設定頁",
                waited(Duration::from_secs(2)),
                move |runtime| {
                    // 由別的執行緒放開：配置失敗時整個 UI 執行緒都在等，做不了下一步。先開好執行緒，它的堆疊也要記憶體。
                    let (limited, ready) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let limit = MemoryLimit::begin(LEFT);
                        limited.send(()).expect("still waiting");
                        std::thread::sleep(SHORTAGE);
                        drop(limit);
                    });
                    ready.recv().expect("a limit");
                    open_dialog(runtime, DialogWindow::Settings);
                },
            )
            // 其他的配置會等記憶體還回來再繼續，等到了就是打得開。
            .step(
                "說明原因（自己的對話框，也開不了時是系統訊息框），或者打開了",
                move |runtime| explained.get() || shown(real::error)(runtime) || shown(settings)(runtime),
                |runtime| {
                    let opened = [real::error, settings].map(|dialog| real::visible(runtime, dialog));
                    println!("　　　　　錯誤對話框 {}、設定頁 {}", opened[0].is_some(), opened[1].is_some());
                    opened.into_iter().flatten().for_each(press_escape);
                },
            )
            .step(
                "設定頁收掉了，主視窗能用",
                |runtime| gone(settings)(runtime) && gone(real::error)(runtime),
                |runtime| assert!(test_desktop::is_enabled(open(runtime, main_window))),
            )
            .step("記憶體夠了再開一次", waited(SHORTAGE), |runtime| {
                open_dialog(runtime, DialogWindow::Settings)
            })
            .step("打得開", shown(settings), |runtime| press_escape(open(runtime, settings)))
            .step("關掉", gone(settings), |_| {});
        real::run(setup, |_| script);
    })]);
}

/// 開資料夾之類的動作自己也可能出錯：之後的提示不可以一直等它結束。
#[test]
fn 開資料夾途中panic_之後的提示照樣出現() {
    one_after_another(&[("開資料夾", |paths| {
        save_settings(&paths, |_| {});
        let (mut setup, world) = arrange(&paths, FEW);
        setup.outside.open_folder = Box::new(|_| panic!("測試用的開資料夾錯誤"));
        let _taskbar = taskbar();
        let script = Script::default()
            .step("從系統匣開資料夾", loaded(FEW), |runtime| tray(runtime, TrayAction::OpenDataFolder))
            .step("說明原因", shown(real::error), |runtime| press_escape(open(runtime, real::error)))
            .step("一筆失敗了", gone(real::error), move |runtime| fail_the_running_one(runtime, &world))
            .step("提示出現", shown(toast), |_| {});
        let log = real::run(setup, |_| script);
        assert!(log.contains("測試用的開資料夾錯誤"), "{log}");
    })]);
}

/// 系統的視窗資源用完了：開不了的就是開不了，程式留著，之後照常。
#[test]
fn 建不了視窗時不結束程式_之後打得開() {
    one_after_another(&[("建不了視窗", |paths| {
        save_settings(&paths, |_| {});
        let (setup, _) = arrange(&paths, RUNS);
        let taskbar = taskbar();
        let shortage = Rc::new(RefCell::new(None));
        let (begins, ends) = (shortage.clone(), shortage);
        let script = Script::default()
            .step("收到系統匣", loaded(RUNS), click_close)
            // 等 Windows 的視窗真的收掉：它還回來的也要用完。
            .step(
                "用完之後點系統匣圖示，又要開設定頁",
                |_| test_desktop::find_window(CLASS).is_none(),
                move |runtime| {
                    begins.replace(Some(NoMoreWindows::begin()));
                    taskbar.click_icon();
                    open_dialog(runtime, DialogWindow::Settings);
                },
            )
            // 每秒一份快照，中間會處理好幾個事件。
            .step("過幾秒程式還在", waited(Duration::from_secs(3)), move |runtime| {
                assert!(gone(main_window)(runtime) && gone(settings)(runtime));
                drop(ends.take());
                tray(runtime, TrayAction::Open);
            })
            .step("還回來之後打得開", loaded(RUNS), |runtime| open_dialog(runtime, DialogWindow::Settings))
            .step("設定頁也是", shown(settings), |runtime| press_escape(open(runtime, settings)))
            .step("關掉", gone(settings), |_| {});
        let log = real::run(setup, |_| script);
        assert!(log.contains("建不了視窗"), "{log}");
        // 一直失敗的時候不可以一直寫。
        const A_FEW: usize = 20;
        assert!(log.matches("未處理的例外").count() < A_FEW, "{log}");
    })]);
}

// ── 第二個實例 ──────────────────────────────────────────────────────────

#[test]
fn 再執行一次_把收在系統匣的視窗叫出來() {
    const READY: &str = "ready";
    let first: Part = ("第一個", |paths| {
        let (mut setup, _) = arrange(&paths, RUNS);
        setup.arguments = vec![TRAY_ARGUMENT.to_owned()];
        let _taskbar = taskbar();
        let script = Script::default()
            .step(
                "在系統匣裡",
                |_| true,
                move |runtime| {
                    assert!(gone(main_window)(runtime));
                    fs::write(paths.root_directory().join(READY), "").expect("a file");
                },
            )
            .step("第二個啟動之後視窗自己出來", shown(main_window), |runtime| {
                assert!(window_control::is_active(open(runtime, main_window)));
            });
        assert_eq!(real::run(setup, |_| script), "", "沒有任何錯誤");
    });
    let second: Part = ("第二個", |paths| {
        let (setup, _) = arrange(&paths, RUNS);
        let time = setup.time.clone();
        startup::run_with(setup, time.utc_now(), |_| panic!("不可以再開一份"));
        assert_eq!(test_desktop::find_window(CLASS).map(WindowHandle::raw), None, "沒有任何視窗");
    });
    if run_part(&[first, second]) {
        return;
    }
    let workspace = TempWorkspace::new();
    let running = start_part(workspace.root(), first.0);
    let started = Instant::now();
    while !workspace.file(READY).exists() && started.elapsed() < Duration::from_secs(120) {
        std::thread::sleep(Duration::from_millis(20));
    }
    finish(second.0, start_part(workspace.root(), second.0));
    finish(first.0, running);
}

// ── 出錯的時候 ──────────────────────────────────────────────────────────

#[test]
fn 引擎出錯_橫幅說明_之後照常更新() {
    one_after_another(&[("引擎出錯", |paths| {
        save_settings(&paths, |_| {});
        let (setup, world) = arrange(&paths, RUNS);
        let _taskbar = taskbar();
        let broken = Arc::new(AtomicBool::new(false));
        let (fails, breaks, repairs) = (broken.clone(), broken.clone(), broken);
        world.github.on_request(move |_| assert!(!fails.load(Ordering::Relaxed), "測試用的引擎錯誤"));
        let (changed, seen) = (world.github.clone(), Rc::new(Cell::new(0)));
        let (count, compare) = (seen.clone(), seen);
        let github = world.github.clone();
        let script = Script::default()
            .step("主視窗出現", loaded(RUNS), move |runtime| {
                breaks.store(true, Ordering::Relaxed);
                tray(runtime, TrayAction::Refresh);
            })
            .step(
                "橫幅說明，清單還在",
                |runtime| banner(runtime) == "發生未預期的錯誤，已記錄到 error.log。",
                move |runtime| {
                    assert_eq!(rows(runtime), RUNS);
                    repairs.store(false, Ordering::Relaxed);
                    count.set(changed.responses().len());
                    tray(runtime, TrayAction::Refresh);
                },
            )
            .step(
                "引擎還在跑：又抓得到資料",
                move |_| github.responses().len() > compare.get(),
                |runtime| click(runtime, "關閉"),
            )
            .step("橫幅關得掉", |runtime| banner(runtime).is_empty(), |_| {});
        let log = real::run(setup, |_| script);
        assert!(log.contains("測試用的引擎錯誤"), "{log}");
        assert!(is_database_closed(&paths));
    })]);
}

#[test]
fn 設定檔讀不懂時用預設值並留著原本的_被佔用時不覆蓋() {
    one_after_another(&[("壞掉的設定檔", broken_settings), ("讀不到的設定檔", locked_settings)]);
}

fn broken_settings(paths: AppPaths) {
    const BROKEN: &str = "{ 這不是 JSON";
    fs::write(paths.settings_path(), BROKEN).expect("a file");
    let (setup, _) = arrange(&paths, RUNS);
    let _taskbar = taskbar();
    let script = Script::default().step(
        "橫幅說明，其他照常",
        |runtime| loaded(RUNS)(runtime) && banner(runtime) == "設定檔損毀，已改名保留並回復成預設值。",
        |_| {},
    );
    assert_eq!(real::run(setup, |_| script), "", "沒有其他錯誤");
    let kept = fs::read_dir(paths.root_directory()).expect("the folder").filter_map(|entry| Some(entry.ok()?.path()));
    let kept: Vec<_> = kept.filter(|path| fs::read_to_string(path).is_ok_and(|text| text == BROKEN)).collect();
    assert_eq!(kept.len(), 1, "原本的內容還在：{kept:?}");
}

fn locked_settings(paths: AppPaths) {
    save_settings(&paths, |settings| settings.log_tail_lines = 345);
    // 別的程式開著，不讓別人讀。
    let holder = fs::OpenOptions::new().read(true).share_mode(0).open(paths.settings_path()).expect("the file");
    let (setup, _) = arrange(&paths, RUNS);
    let _taskbar = taskbar();
    let holder = Cell::new(Some(holder));
    let script = Script::default()
        .step(
            "橫幅說明",
            |runtime| loaded(RUNS)(runtime) && !banner(runtime).is_empty(),
            move |runtime| {
                println!("{}", banner(runtime));
                drop(holder.take());
                // 改了設定也不會寫回去。
                click(runtime, "視窗置頂");
            },
        )
        .step("置頂了", |runtime| exists(runtime, "取消視窗置頂"), |_| {});
    let log = real::run(setup, |_| script);
    assert!(!log.is_empty(), "error.log 有原因");
    let settings = saved_settings(&paths);
    assert_eq!((settings.log_tail_lines, settings.always_on_top), (345, false), "原本的設定檔沒有被覆蓋");
}

#[test]
fn 資料夾不能寫_說明原因後結束() {
    one_after_another(&[
        ("建不了資料夾", |paths| {
            // 要建立的資料夾在一個檔案底下。
            let file = paths.root_directory().join("file");
            fs::write(&file, "").expect("a file");
            fails_to_start(&AppPaths::new(file.join("IsItGreenYet")));
        }),
        ("寫不進去", |paths| {
            // 所有人（S-1-1-0）都不能在裡面寫入或建立檔案。
            let folder = paths.root_directory().as_os_str().to_owned();
            let icacls = |arguments: &[&str]| {
                let done = Command::new("icacls").arg(&folder).args(arguments).output().expect("icacls");
                assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stdout));
            };
            icacls(&["/deny", "*S-1-1-0:(OI)(CI)(WD,AD)"]);
            fails_to_start(&paths);
            icacls(&["/remove:d", "*S-1-1-0"]);
            assert!(!paths.cache_db_path().exists());
        }),
    ]);
}

/// 自己的錯誤對話框說明原因；關掉就結束。
fn fails_to_start(paths: &AppPaths) {
    let (mut setup, _) = arrange(paths, RUNS);
    let shown = Rc::new(Cell::new(0));
    let count = shown.clone();
    // 音效在畫好之後才播：這時對話框一定在畫面上。
    setup.outside.play_error_sound = Box::new(move || {
        count.set(count.get() + 1);
        press_escape(test_desktop::find_window(CLASS).expect("自己的對話框"));
    });
    setup.outside.show_message = Box::new(|_, message| panic!("用了系統訊息框：{message}"));
    let time = setup.time.clone();
    startup::run_with(setup, time.utc_now(), |_| panic!("不可以啟動"));
    assert_eq!(shown.get(), 1);
}

/// Explorer 沒有在跑，或一直拒絕：重試 30 秒之後改成一般視窗，不會在背景跑卻沒有地方叫得出來。
#[test]
fn 系統匣圖示一直加不進去_改成一般視窗() {
    one_after_another(&[("加不進系統匣", |paths| {
        save_settings(&paths, |_| {});
        let (mut setup, _) = arrange(&paths, RUNS);
        setup.arguments = vec![TRAY_ARGUMENT.to_owned()];
        let _taskbar = FakeTaskbar::new(|_| false);
        let script = Script::default()
            .step("先等工作列", |_| true, |runtime| assert!(handle(runtime, main_window).is_none()))
            .step("放棄之後主視窗自己出來，✕ 是結束", loaded(RUNS), |runtime| {
                assert!(exists(runtime, "結束"));
                click_close(runtime);
            })
            .ends_by_itself();
        let log = real::run(setup, |_| script);
        assert!(log.contains("建立系統匣圖示失敗"), "{log}");
        assert!(is_database_closed(&paths));
    })]);
}
