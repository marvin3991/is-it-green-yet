//! 列上的連結、分支與 ⋯：點擊、Tab、報讀，以及滑鼠在上面時延後重排。

use super::support::data;
use super::*;

const ACTIONS: &str = "https://github.com/octo-org/sample-app/actions";
const PULL_REQUEST: &str = "https://github.com/octo-org/sample-app/pull/17";
const BRANCH: &str = "https://github.com/octo-org/sample-app/tree/feature/login";

#[test]
fn 連結與分支各開自己的網址_不改變選取() {
    let mut main = showing(data::snapshot("docs"));
    assert_eq!(opened(&click_part(&mut main, "repo", 0)), ACTIONS);
    assert_eq!(opened(&click_part(&mut main, "trigger", 0)), PULL_REQUEST);
    assert_eq!(opened(&click_part(&mut main, "branch", 0)), BRANCH);
    assert_eq!(selected(&main), None);

    // 觸發說明不是連結時（手動觸發），點它是點那一列。
    assert!(click_part(&mut main, "plain-trigger", 2).is_empty());
    assert_eq!(selected(&main), Some(5008));
}

#[test]
fn 停用的分支沒有提示_點它是點那一列() {
    // 不知道來源 repo 的網址（fork 被刪掉）。
    let unknown = with_rows(data::snapshot("docs"), |rows| {
        change_run(&mut rows[0], |run| {
            run.head_repo_id = 99;
            run.head_repo_html_url = None;
        });
    });
    let mut main = showing(unknown);
    let branch = part(&main, "branch", 0);
    assert_eq!(branch.accessible_enabled(), Some(false));
    hover_element(&mut main, &branch);
    assert_eq!(ui::Tips::get(main.ui()).get_text(), "");
    assert!(click_element(&mut main, &branch, PointerEventButton::Left).is_empty());
    assert_eq!(selected(&main), Some(5010));
}

#[test]
fn 用_tab_走過一列裡的按鈕_再走出清單_也走得回來() {
    let mut main = showing(data::snapshot("docs"));
    click(&mut main, 480.0, 5.0, PointerEventButton::Left);
    let button = Some(FocusTarget::RowButton(5010));
    for url in [ACTIONS, PULL_REQUEST, BRANCH] {
        key(&mut main, Key::Tab);
        assert_eq!(focus(&main), button);
        // Enter 按的是有焦點的那一個，不是開啟 run。
        assert_eq!(opened(&key(&mut main, Key::Return)), url);
    }
    key(&mut main, Key::Tab);
    assert_eq!(focus(&main), button, "⋯");
    key(&mut main, Key::Tab);
    assert_eq!(focus(&main), None, "走出清單，不會走到別列的按鈕");

    // 倒著走回來：先到同一列的 ⋯，最後是那一列。
    main.press(&[Key::Shift], Key::Tab);
    assert_eq!(focus(&main), button);
    for _ in 0..4 {
        main.press(&[Key::Shift], Key::Tab);
    }
    assert_eq!((focus(&main), selected(&main)), (Some(FocusTarget::RunRow(5010)), Some(5010)));

    // 沒有觸發連結的列少一站。
    key(&mut main, Key::DownArrow);
    key(&mut main, Key::DownArrow);
    key(&mut main, Key::Tab);
    key(&mut main, Key::Tab);
    assert_eq!(opened(&key(&mut main, Key::Return)), "https://github.com/octo-org/sample-app/tree/release/2.0");
}

/// 同 WPF 的 Hyperlink：Enter 開啟，空白鍵沒有作用。
#[test]
fn 連結不收空白鍵() {
    let mut main = showing(data::snapshot("docs"));
    click(&mut main, 480.0, 20.0, PointerEventButton::Left);
    key(&mut main, Key::Tab);
    assert!(main.press(&[], Key::Space).is_empty());
    assert_eq!(opened(&key(&mut main, Key::Return)), "https://github.com/octo-org/sample-app");
}

/// 從前面的元件用 Tab 走進清單：上次的那一列；沒有的話是選取的，再沒有是看得到的第一列。
#[test]
fn 用_tab_走進清單停在哪一列() {
    let into_list = |main: &mut MainStage| {
        for _ in 0..60 {
            if matches!(focus(main), Some(FocusTarget::RunRow(_))) {
                return;
            }
            key(main, Key::Tab);
        }
        panic!("走不到清單");
    };
    let mut main = showing(many(100));
    into_list(&mut main);
    assert_eq!(selected(&main), Some(1));

    let mut main = showing(many(100));
    scroll_to(&mut main, 10.0 * ROW);
    into_list(&mut main);
    assert_eq!((selected(&main), offset(&main)), (Some(11), 10.0 * ROW));

    // 選取過、焦點沒進過清單。
    let mut main = showing(many(100));
    main.logic.select_run(4);
    main.refresh();
    into_list(&mut main);
    assert_eq!(selected(&main), Some(4));

    // 沒有列的清單不是 Tab 停駐點。
    let mut main = showing(data::empty());
    for _ in 0..30 {
        key(&mut main, Key::Tab);
        assert!(!list(&main).get_focus_wanted());
        assert_eq!(focus(&main), None);
    }
}

#[test]
fn 焦點在按鈕上時方向鍵回到清單的列() {
    let mut main = showing(data::snapshot("docs"));
    click_part(&mut main, "repo", 3);
    assert_eq!(focus(&main), Some(FocusTarget::RowButton(5007)));
    key(&mut main, Key::DownArrow);
    assert_eq!((focus(&main), selected(&main)), (Some(FocusTarget::RunRow(5006)), Some(5006)));
    key(&mut main, Key::DownArrow);
    assert_eq!(selected(&main), Some(5005), "之後的按鍵都到清單");
}

#[test]
fn 滑鼠在列的按鈕上時延後重排_離開就套用() {
    let order = |main: &MainStage| view(main).rows.iter().take(2).map(|row| row.run_id).collect::<Vec<_>>();
    let mut main = showing(data::snapshot("docs"));
    let more = part(&main, "more", 0);
    hover_element(&mut main, &more);
    apply(&mut main, with_rows(data::snapshot("docs"), |rows| rows.swap(0, 1)));
    assert_eq!(order(&main), [5010, 5009], "按鈕不會從滑鼠底下跑掉");

    // 直接滑到另一列的連結上：還是延後。
    for (id, row) in [("repo", 2), ("more", 0)] {
        let target = part(&main, id, row);
        hover_element(&mut main, &target);
        assert_eq!(order(&main), [5010, 5009], "{id}");
    }
    // Slint 不保證兩個通知的先後：第 3 列的「進入」比第 1 列的「離開」先到時也一樣。
    list(&main).invoke_pointer_over_target(2, true);
    list(&main).invoke_pointer_over_target(0, false);
    assert!(main.pump().is_empty());
    assert_eq!(order(&main), [5010, 5009]);
    list(&main).invoke_pointer_over_target(2, false);

    hover(&mut main, 480.0, 5.0);
    assert_eq!(order(&main), [5009, 5010]);
}

/// 滑鼠停在按鈕上，那一列被捲走：不能一直當成還在按鈕上，否則之後的重排都會白白延後。
#[test]
fn 按鈕被捲走就不再算在按鈕上() {
    let mut main = showing(many(100));
    let more = part(&main, "more", 0);
    hover_element(&mut main, &more);
    scroll_to(&mut main, 3000.0);
    apply(&mut main, with_rows(many(100), |rows| rows.swap(50, 51)));
    assert_eq!(main.window.list.run_at(50), Some(52), "馬上套用");
}

#[test]
fn 報讀的角色_名稱與說明() {
    let mut main = showing(data::snapshot("docs"));
    let lists = ElementQuery::from_root(main.ui()).match_descendants().match_accessible_role(AccessibleRole::List);
    let list = lists.find_all().swap_remove(0);
    assert_eq!(list.accessible_label().as_deref(), Some(view(&main).accessible_name));

    let row = view(&main).rows[1].clone();
    assert_eq!(rows(&main)[1].accessible_label().as_deref(), Some(row.automation_name.as_str()));
    let texts = |id, row| {
        let part = part(&main, id, row);
        (
            part.accessible_label().unwrap_or_default().to_string(),
            part.accessible_description().unwrap_or_default().to_string(),
        )
    };
    let pair = |name: &str, help: &str| (name.to_owned(), help.to_owned());
    assert_eq!(texts("repo", 0), pair("octo-org/sample-app", "octo-org/sample-app"));
    assert_eq!(texts("trigger", 0), pair("Pull request #17", "Pull request #17、#18"));
    assert_eq!(texts("branch", 0), pair("feature/login", "feature/login"));
    assert_eq!(texts("more", 0).0, "更多動作");
    let progress = ElementQuery::from_root(main.ui())
        .match_descendants()
        .match_accessible_role(AccessibleRole::ProgressIndicator)
        .find_all();
    assert_eq!(progress[0].accessible_value().as_deref(), Some("100"));

    // 報讀軟體按下連結與 ⋯，和滑鼠一樣。
    part(&main, "repo", 0).invoke_accessible_default_action();
    assert_eq!(opened(&main.pump()), ACTIONS);
    part(&main, "more", 2).invoke_accessible_default_action();
    assert!(main.pump().is_empty());
    assert_eq!((selected(&main), super::list(&main).get_menu_open()), (Some(5008), true));
}
