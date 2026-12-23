use iigy_core::models::{FilterPreferences, RunInfo};
use iigy_presenter::filter_view_model::FilterField;
use iigy_presenter::main_view_model::{EmptyStateKind, MainAction};
use iigy_presenter::main_window::run_menu::RunCommand;
use iigy_presenter::main_window::view::{Dropdown, DropdownChoice};

use super::support::{World, failed, in_progress, row, run, snapshot, succeeded};

const STATUS: Dropdown = Dropdown::Filter(FilterField::Status);

fn status(name: &str) -> DropdownChoice {
    DropdownChoice::Filter { field: FilterField::Status, value: name.into() }
}

fn texts(world: &World, dropdown: Dropdown) -> Vec<(String, bool)> {
    world.main.dropdown(dropdown).items.into_iter().map(|item| (item.text, item.checked)).collect()
}

/// spec §10.4：選項依目前清單動態產生，沒有選項的按鈕停用。
#[test]
fn 選項來自目前的清單() {
    let mut world = World::new();
    assert!(world.view().filter_bar.fields.iter().all(|field| !field.enabled));
    // UI Automation 的 Toggle 可能不管按鈕停用：沒有選項就不打開。
    world.main.toggle_dropdown(STATUS);
    assert_eq!(world.view().dropdown, None);
    world.apply(snapshot(vec![failed(1), in_progress(2), failed(3)]));
    let fields = world.view().filter_bar.fields;
    assert_eq!(
        fields.iter().map(|field| field.automation_id).collect::<Vec<_>>(),
        ["FilterRepo", "FilterWorkflow", "FilterEvent", "FilterStatus", "FilterBranch", "FilterActor",]
    );
    assert!(fields.iter().all(|field| field.enabled && !field.has_selection));
    assert_eq!(texts(&world, STATUS), [("進行中".into(), false), ("失敗".into(), false)]);
}

/// 點了不關閉，才能一次勾好幾個；同欄位是 OR。
#[test]
fn 篩選下拉可以一次勾好幾個() {
    let mut world = World::showing(snapshot(vec![failed(1), in_progress(2), succeeded(3)]));
    world.main.toggle_dropdown(STATUS);
    world.main.choose(&mut world.host, &status("Failure"));
    assert_eq!(world.row_ids(), [1]);
    world.main.choose(&mut world.host, &status("Success"));
    assert_eq!(world.row_ids(), [1, 3]);

    let view = world.view();
    let dropdown = view.dropdown.expect("open");
    assert!(dropdown.stays_open);
    assert_eq!(dropdown.items.iter().map(|item| item.checked).collect::<Vec<_>>(), [false, true, true]);
    let button = &view.filter_bar.fields[3];
    assert_eq!((button.label.as_str(), button.has_selection), ("Status（2）", true));

    world.main.choose(&mut world.host, &status("Failure"));
    assert_eq!(world.row_ids(), [3]);
    world.main.choose(&mut world.host, &status("not an option"));
    assert_eq!(world.row_ids(), [3]);
}

/// 篩選偏好存進 settings.json，搜尋文字不存。
#[test]
fn 勾選與只看需要注意會存檔搜尋不會() {
    let mut world = World::showing(snapshot(vec![failed(1)]));
    world.main.set_search_text(&mut world.host, "run");
    assert!(world.host.saved.borrow().is_empty());

    world.main.choose(&mut world.host, &status("Failure"));
    world.main.set_attention_only(&mut world.host, true);
    world.main.set_attention_only(&mut world.host, true);
    let saved = world.host.saved.borrow();
    assert_eq!(saved.len(), 2, "沒有改變時不存");
    let expected =
        FilterPreferences { statuses: vec!["Failure".into()], attention_only: true, ..FilterPreferences::default() };
    assert_eq!(saved[1].filters, expected);
}

/// 已勾選、但清單裡已經沒有的值仍保留顯示（spec §10.4）；取消勾選之後下一份快照才拿掉。
#[test]
fn 已勾選的值消失時仍保留() {
    let mut world = World::showing(snapshot(vec![failed(1), succeeded(2)]));
    world.main.choose(&mut world.host, &status("Failure"));
    world.apply(snapshot(vec![succeeded(2)]));
    assert_eq!(texts(&world, STATUS), [("成功".into(), false), ("失敗".into(), true)]);
    let empty = world.view().empty_state.expect("empty state");
    assert_eq!(empty.kind, EmptyStateKind::FilteredOut);
    assert_eq!(empty.buttons.iter().map(|button| button.action).collect::<Vec<_>>(), [MainAction::ClearFilters]);

    world.main.choose(&mut world.host, &status("Failure"));
    world.apply(snapshot(vec![succeeded(2)]));
    assert_eq!(texts(&world, STATUS), [("成功".into(), false)]);
}

#[test]
fn 啟動時載入偏好而認不得的狀態存檔時保留() {
    let mut world = World::with_settings(|settings| {
        settings.filters.statuses = ["Failure", "FutureState", " Queued", "+1"].map(Into::into).into();
        settings.filters.branches = vec!["gone".into()];
    });
    assert_eq!(world.view().filter_bar.fields[3].label, "Status（1）");
    assert_eq!(texts(&world, Dropdown::Filter(FilterField::Branch)), [("gone".into(), true)]);
    world.main.set_attention_only(&mut world.host, true);
    assert_eq!(world.host.settings.filters.statuses, ["Failure", "FutureState", " Queued", "+1"]);
}

#[test]
fn 清除篩選只在有篩選時出現而且全部清掉() {
    let mut world = World::showing(snapshot(vec![failed(1), succeeded(2)]));
    assert_eq!(world.view().filter_bar.clear_filters_text, None);
    // 只有空白的搜尋不算。
    world.main.set_search_text(&mut world.host, "  ");
    assert_eq!(world.view().filter_bar.clear_filters_text, None);

    world.main.set_search_text(&mut world.host, "run 1");
    world.main.choose(&mut world.host, &status("Failure"));
    world.main.set_attention_only(&mut world.host, true);
    assert_eq!(world.view().filter_bar.clear_filters_text, Some("清除篩選"));

    assert!(world.main.perform(&mut world.host, MainAction::ClearFilters).is_none());
    let bar = world.view().filter_bar;
    assert_eq!((bar.search_text.as_str(), bar.attention_only, bar.clear_filters_text), ("", false, None));
    assert_eq!(bar.search_placeholder, Some("搜尋（Ctrl+F）"));
    assert_eq!(world.row_ids(), [1, 2]);
    assert_eq!(world.host.settings.filters, FilterPreferences::default());
}

/// 不分大小寫；只差大小寫的兩個值順序固定；底線原樣保留。
#[test]
fn 文字選項依字母排() {
    let on =
        |id, branch: &str| row(RunInfo { head_branch: Some(branch.into()), ..run(id, "completed", Some("success")) });
    let rows = ["main", "Zeta", "_x", "alpha", "Main", "🚀", "～"];
    let rows = rows.iter().zip(1..).map(|(branch, id)| on(id, branch)).collect();
    let world = World::showing(snapshot(rows));
    let names: Vec<String> =
        texts(&world, Dropdown::Filter(FilterField::Branch)).into_iter().map(|(text, _)| text).collect();
    assert_eq!(names, ["alpha", "Main", "main", "Zeta", "_x", "～", "🚀"]);
}

/// 按鈕再按一次就關；開一個會關掉另一個，也不會和 run 選單同時開著。
#[test]
fn 同時只有一個下拉或選單開著() {
    let mut world = World::showing(snapshot(vec![succeeded(1)]));
    world.main.toggle_dropdown(STATUS);
    world.main.toggle_dropdown(Dropdown::RefreshMode);
    assert_eq!(world.view().dropdown.map(|open| open.dropdown), Some(Dropdown::RefreshMode));
    world.main.toggle_dropdown(Dropdown::RefreshMode);
    assert_eq!(world.view().dropdown, None);

    world.main.toggle_dropdown(STATUS);
    assert!(world.main.open_run_menu(1));
    assert_eq!(world.view().dropdown, None);
    world.main.toggle_dropdown(STATUS);
    assert_eq!(world.view().run_menu, None);
    // 選單關掉了，重排不再延後。
    world.apply(snapshot(vec![succeeded(2)]));
    assert_eq!(world.row_ids(), [2]);
    world.main.close_dropdown();
    assert_eq!(world.view().dropdown, None);
    assert!(world.main.run_command(&world.host, RunCommand::OpenRun).is_some());
}
