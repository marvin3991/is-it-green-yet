//! 報讀軟體看得到、聽得到什麼：真的 UI 自動化用戶端，在另一條執行緒上問真的視窗（看不到的桌面）。
//!
//! 其他測試看的是 `.slint` 檔裡的報讀屬性；這裡看的是它們經過 Slint 與 accesskit 到了 Windows 之後的樣子。

#[path = "support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use iigy_app::runtime::Runtime;
use iigy_app::ui;
use iigy_presenter::window_navigator::DialogWindow;
use iigy_test_support::TempWorkspace;
use iigy_win::display::Rect;
use iigy_win::test_desktop::ui_automation::{
    self as outside_view, BUTTON, CHECK_BOX, CUSTOM, Client, EDIT, Element, GROUP, LIST_ITEM, RADIO_BUTTON, WINDOW,
};
use iigy_win::test_desktop::{
    FakeTaskbar, is_enabled, on_private_desktop, post_activation, press_escape, press_key, stop_flashing,
};
use iigy_win::{SystemClock, window_control};
use slint::{Global, Model};
use support::real::{self, Which, gone, main_ui, main_window, open, open_dialog, repo_manager, settings, shown};
use support::script::Script;
use support::{stage, world};

const RUNS: usize = 30;

/// 虛擬鍵碼。
const DOWN: u16 = 0x28;
const MENU_KEY: u16 = 0x5D;

/// 打進 PAT 輸入框的字，不是真的 PAT。
const SECRET: &str = "ghpsecret";

/// 正在等的答案。
type Answer<T> = Rc<RefCell<Option<Receiver<T>>>>;

/// 焦點移動的通知，以及到目前為止聽到的。
struct Ears {
    heard: Receiver<String>,
    names: RefCell<Vec<String>>,
    // 丟掉時用戶端就不聽了。
    _until: Sender<()>,
}

impl Ears {
    fn open() -> Self {
        let ((focused, heard), (until, end)) = (mpsc::channel(), mpsc::channel());
        drop(outside_view::outside(move |client| client.listen(focused, &end)));
        Self { heard, names: RefCell::default(), _until: until }
    }

    /// 上一次問了之後，有沒有唸到這樣的名稱。
    fn heard(&self, is_wanted: impl Fn(&str) -> bool) -> bool {
        self.names.borrow_mut().extend(self.heard.try_iter());
        let found = self.names.borrow().iter().any(|heard| is_wanted(heard));
        if found {
            self.names.borrow_mut().clear();
        }
        found
    }
}

/// 變成用中的視窗，而且不會變來變去：變成不是用中時，選單會收起來。剛打開的視窗，以及報讀軟體剛把焦點放過去的，都會開始閃。
fn settle(runtime: &Runtime, which: Which) {
    let window = open(runtime, which);
    stop_flashing(window);
    post_activation(window, true);
}

fn press(which: Which, key: u16) -> impl FnOnce(&Runtime) {
    move |runtime| press_key(open(runtime, which), key)
}

/// 從外面做一件事，不等結果。
fn from_outside(
    which: Which,
    work: impl FnOnce(&Client, iigy_win::WindowHandle) -> outside_view::Result<()> + Send + 'static,
) -> impl FnOnce(&Runtime) {
    move |runtime| {
        let window = open(runtime, which);
        drop(outside_view::outside(move |client| work(client, window)));
    }
}

/// 從外面讀整個視窗，交給 `check`。
fn read(
    script: Script,
    name: &'static str,
    which: Which,
    check: impl FnOnce(&Runtime, Vec<Element>) + 'static,
) -> Script {
    let answer: Answer<Vec<Element>> = Rc::default();
    let (asked, elements) = (answer.clone(), Rc::new(RefCell::new(None)));
    let found = elements.clone();
    script
        .step(
            name,
            |_| true,
            move |runtime| {
                let window = open(runtime, which);
                *asked.borrow_mut() = Some(outside_view::outside(move |client| client.read(window)));
            },
        )
        .step(
            "讀到了",
            move |_| {
                *elements.borrow_mut() = answer.borrow().as_ref().expect("asked").try_recv().ok();
                elements.borrow().is_some()
            },
            move |runtime| check(runtime, found.take().expect("an answer")),
        )
}

/// 不該出現在報讀軟體裡的：沒有角色的元件，以及沒有名稱的元件（只有分組可以沒有）。
fn assert_all_meaningful(elements: &[Element]) {
    let strange = |element: &&Element| element.kind == CUSTOM || (element.name.is_empty() && element.kind != GROUP);
    let strange: Vec<&Element> = elements.iter().filter(strange).collect();
    assert!(strange.is_empty(), "{strange:#?}");
}

fn rows(elements: &[Element]) -> Vec<&Element> {
    elements.iter().filter(|element| element.kind == LIST_ITEM).collect()
}

/// 列的報讀名稱裡不會變的部分：狀態、標題、repo 與 workflow。後面有每秒變的時間。
fn lasting(name: &str) -> String {
    const PARTS: usize = 4;
    name.split('，').take(PARTS).collect::<Vec<_>>().join("，")
}

fn element<'a>(elements: &'a [Element], kind: outside_view::Kind, name: &str) -> &'a Element {
    let mut found = elements.iter().filter(|element| element.kind == kind && element.name == name);
    found.next().unwrap_or_else(|| panic!("沒有「{name}」：{elements:#?}"))
}

fn script() -> Script {
    let names: Rc<RefCell<Vec<String>>> = Rc::default();
    let first = names.clone();
    let script = Script::default().step(
        "清單出來了",
        |runtime| real::rows(runtime) == RUNS,
        |runtime| {
            settle(runtime, main_window);
        },
    );
    let script = read(script, "主視窗", main_window, move |_, elements| {
        assert_eq!((elements[0].kind, elements[0].name.as_str()), (WINDOW, "IsItGreenYet"));
        assert_all_meaningful(&elements);
        // 「第 3 個，共 30 個」：清單只建立看得見的列，總數要另外說。
        let rows = rows(&elements);
        let positions: Vec<_> = rows.iter().map(|row| row.position).collect();
        let expected: Vec<_> = (1..=rows.len()).map(|position| Some((position as i32, RUNS as i32))).collect();
        assert_eq!(positions, expected);
        first.borrow_mut().extend(rows.iter().map(|row| lasting(&row.name)));
    });
    let script = in_the_list(script, &names);
    in_the_settings(script)
}

/// 看得見的最後一列露出來多少：1 是整列。
fn shown_part_of_last_row(runtime: &Runtime) -> f32 {
    let ui = main_ui(runtime).expect("the main window");
    let list = ui::RunListData::get(&ui);
    let bottom = list.get_offset() + list.get_view_height();
    let rows = list.get_rows();
    let visible = rows.iter().filter(|row| row.top < bottom);
    let last = visible.max_by(|a, b| a.top.total_cmp(&b.top)).expect("a visible row");
    ((bottom - last.top) / last.height).min(1.0)
}

/// 焦點每次移動，報讀軟體都聽得到移到哪裡，選單裡也是。
fn in_the_list(script: Script, names: &Rc<RefCell<Vec<String>>>) -> Script {
    /// 露出來的不到一半時，連那一列的正中間都看不見。
    const HALF: f32 = 0.5;
    let ears: Rc<RefCell<Option<Ears>>> = Rc::default();
    let start = ears.clone();
    let listen = |name: &'static str| {
        let ears = ears.clone();
        move |_: &Runtime| ears.borrow().as_ref().expect("listening").heard(|heard| heard == name)
    };
    let row = |index: usize| {
        let (ears, names) = (ears.clone(), names.clone());
        move |_: &Runtime| {
            ears.borrow().as_ref().expect("listening").heard(|heard| heard.starts_with(&names.borrow()[index]))
        }
    };
    let stop = ears.clone();
    let last = {
        let (ears, names) = (ears.clone(), names.clone());
        move |_: &Runtime| {
            let names = names.borrow();
            let last = names.last().expect("the rows on screen");
            ears.borrow().as_ref().expect("listening").heard(|heard| heard.starts_with(last))
        }
    };
    script
        .step("開始聽焦點", |_| true, move |_| *start.borrow_mut() = Some(Ears::open()))
        .step("聽得到了", listen(""), |runtime| {
            // 第 8 列原本露出 51 px（一列 65），縮矮 40 之後剩 11。
            const SHORTER: f64 = 40.0;
            let window = open(runtime, main_window);
            let area = real::bounds(window);
            let bottom = area.bottom - real::pixels(window, SHORTER);
            window_control::set_bounds(window, Rect { bottom, ..area });
        })
        .step(
            "最後一列只露出上面一點點",
            |runtime| shown_part_of_last_row(runtime) < HALF,
            from_outside(main_window, |client, window| client.focus_last(window, LIST_ITEM)),
        )
        .step("報讀軟體把焦點放到那一列", last, |runtime| {
            settle(runtime, main_window);
            from_outside(main_window, |client, window| client.focus_first(window, LIST_ITEM))(runtime);
        })
        .step("放到第一列", row(0), |runtime| {
            settle(runtime, main_window);
            press(main_window, DOWN)(runtime);
        })
        .step("往下一列", row(1), press(main_window, MENU_KEY))
        .step(
            "選單鍵打開 run 選單",
            |runtime| main_ui(runtime).is_some_and(|ui| ui::RunListData::get(&ui).get_menu_open()),
            press(main_window, DOWN),
        )
        .step("選單裡的第一項", listen("開啟 run"), press(main_window, DOWN))
        .step("第二項", listen("開啟 commit"), |runtime| press_escape(open(runtime, main_window)))
        .step(
            "關掉選單，回到那一列",
            row(1),
            from_outside(main_window, |client, window| client.act(window, BUTTON, "Status")),
        )
        .step("報讀軟體打開下拉", listen("Status"), press(main_window, DOWN))
        .step("下拉裡的第一項", listen("排隊"), |runtime| {
            from_outside(main_window, |client, window| client.act(window, CHECK_BOX, "失敗"))(runtime);
        })
        .step(
            "報讀軟體勾了一個選項，馬上套用",
            |runtime| main_ui(runtime).is_some_and(|ui| ui::HeaderData::get(&ui).get_clear_text() != ""),
            |runtime| press_escape(open(runtime, main_window)),
        )
        .step(
            "關掉下拉，回到按鈕",
            listen("Status（1）"),
            from_outside(main_window, |client, window| client.focus(window, BUTTON, "視窗置頂")),
        )
        .step(
            "報讀軟體把焦點放到按鈕上，不是後面的搜尋框",
            |runtime| main_ui(runtime).is_some_and(|ui| ui.invoke_focused_control() == ui::HeaderControl::Pin),
            |runtime| open_dialog(runtime, DialogWindow::RepoManager),
        )
        .step("管理頁", shown(repo_manager), |runtime| {
            // 不是用中的視窗不會通知焦點移動。
            settle(runtime, repo_manager);
            from_outside(repo_manager, |client, window| {
                let rows: Vec<_> =
                    client.read(window)?.into_iter().filter(|element| element.kind == LIST_ITEM).collect();
                assert_eq!(rows.iter().map(|row| row.position).collect::<Vec<_>>(), [Some((1, 2)), Some((2, 2))]);
                client.focus(window, LIST_ITEM, &rows[1].name)
            })(runtime);
        })
        .step(
            "報讀軟體把焦點放到第二個 repo",
            listen("octo-org/service-01，組織，監看中"),
            move |runtime| {
                stop.borrow_mut().take();
                press_escape(open(runtime, repo_manager));
            },
        )
        .step("關掉管理頁", gone(repo_manager), |runtime| open_dialog(runtime, DialogWindow::Settings))
}

fn pat(runtime: &Runtime) -> String {
    let read = |app: &mut iigy_app::app::App| {
        let ui = app.ui.settings.as_ref()?.window.ui();
        Some(ui::SettingsData::get(ui).get_pat().into())
    };
    runtime.with_app(read).flatten().unwrap_or_default()
}

/// PAT 輸入框說自己是密碼：朗讀打進去的字的報讀軟體才不會唸出來；內容也不在任何地方。
fn in_the_settings(script: Script) -> Script {
    let assert_password = |elements: &[Element]| {
        let field = element(elements, EDIT, "PAT");
        assert!(field.password, "{field:?}");
        assert_all_meaningful(elements);
    };
    let script = script.step("設定頁", shown(settings), |runtime| settle(runtime, settings));
    let script = read(script, "還不能打字的 PAT", settings, move |runtime, elements| {
        assert_password(&elements);
        assert!(!is_enabled(open(runtime, main_window)) && !element(&elements, EDIT, "PAT").enabled);
        from_outside(settings, |client, window| client.act(window, RADIO_BUTTON, "PAT"))(runtime);
    });
    let can_enter = |app: &mut iigy_app::app::App| {
        let ui = app.ui.settings.as_ref()?.window.ui();
        Some(ui::SettingsData::get(ui).get_state().can_enter_pat)
    };
    let focused = |app: &mut iigy_app::app::App| {
        Some(app.ui.settings.as_ref()?.window.ui().get_focused() == ui::SettingsItem::PatBox)
    };
    let script = script
        .step(
            "報讀軟體選了 PAT",
            move |runtime| runtime.with_app(can_enter).flatten() == Some(true),
            from_outside(settings, |client, window| client.focus(window, EDIT, "PAT")),
        )
        .step(
            "焦點在輸入框裡",
            move |runtime| runtime.with_app(focused).flatten() == Some(true),
            |runtime| {
                settle(runtime, settings);
                for key in SECRET.to_ascii_uppercase().bytes() {
                    press_key(open(runtime, settings), key.into());
                }
            },
        )
        .step("打完了", |runtime| pat(runtime) == SECRET, |_| {});
    let script = read(script, "打了字的 PAT", settings, move |_, elements| {
        assert_password(&elements);
        let field = element(&elements, EDIT, "PAT");
        assert!(field.enabled && field.focused, "{field:?}");
        let masked = "●".repeat(SECRET.len());
        assert_eq!(field.value.as_deref(), Some(masked.as_str()));
        let everything = format!("{elements:?}");
        assert!(!everything.contains(SECRET), "{everything}");
    });
    let text: Answer<String> = Rc::default();
    let asked = text.clone();
    script
        .step(
            "逐字讀的那一份",
            |_| true,
            move |runtime| {
                let window = open(runtime, settings);
                *asked.borrow_mut() = Some(outside_view::outside(move |client| client.text(window, "PAT")));
            },
        )
        .step(
            "也只有圓點",
            move |_| {
                let Ok(text) = text.borrow().as_ref().expect("asked").try_recv() else { return false };
                assert_eq!(text, "●".repeat(SECRET.len()));
                true
            },
            |runtime| press_escape(open(runtime, settings)),
        )
        .step("關掉設定頁", gone(settings), |_| {})
}

#[test]
fn 報讀軟體看得到與聽得到的() {
    on_private_desktop(|| {
        let workspace = TempWorkspace::new();
        let time = Arc::new(SystemClock);
        let github = world::github(time.clone(), RUNS);
        let mut setup = stage::fake_setup("real-accessibility", workspace.paths(), github, time.clone());
        setup.processes = Arc::new(world::SignedInGh);
        let _taskbar = FakeTaskbar::new(|_| true);
        let log = real::run(setup, |_| script());
        assert_eq!(log, "", "沒有任何錯誤");
    });
}
