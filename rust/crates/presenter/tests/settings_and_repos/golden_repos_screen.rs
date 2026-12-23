use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use iigy_core::discovery::SkipReason;
use iigy_core::engine::RepoStatusRow;
use iigy_core::models::{RepoCategory, RepoInfo, RepoOverride};
use iigy_presenter::repo_manager_view_model::{RepoManagerView, RepoManagerViewModel, RepoRowView};
use serde_json::{Value, json};

use super::settings_world::repo_snapshot;
use super::{Language, Properties, differences, flag, lines, list, merge, text};

/// 固定種子的操作序列，每一步比對整頁的屬性、列的順序與每一列的屬性。
#[test]
fn repo管理頁的每一步和csharp版相同() {
    let language = Language::exclusive();
    for (number, line) in lines("repos_screen").iter().enumerate() {
        run(number, line, &language);
    }
}

fn run(number: usize, line: &Value, language: &Language) {
    language.switch(&line["language"]);
    let mut model = RepoManagerViewModel::new();
    let mut page = Properties::new();
    let mut rows: HashMap<i64, Properties> = HashMap::new();
    let mut shown: HashMap<i64, Rc<RepoRowView>> = HashMap::new();
    for (index, step) in list(&line["steps"]).iter().enumerate() {
        let op = &step["op"];
        let result = apply(&mut model, op, language);

        let place = format!("第 {number} 組第 {index} 步 {op}");
        let written = result.map(|value| {
            [if value.muted { "muted" } else { "-" }, if value.force_included { "forced" } else { "-" }].join(",")
        });
        assert_eq!(json!(written), step["result"], "{place}");

        let view = model.view();
        let ids: Vec<i64> = view.rows.iter().map(|row| row.repo_id).collect();
        assert_eq!(json!(ids), step["ids"], "{place}");

        merge(&mut page, &step["set"]);
        let mut found = differences(&page, &page_properties(&view, &page["EmptyText"]));

        // 比對檔只寫上一步看得到的列有變的屬性；剛出現的列寫全部。
        rows.retain(|id, _| ids.contains(id));
        for (id, changes) in step["rows"].as_object().expect("rows") {
            merge(rows.entry(id.parse().expect("id")).or_default(), changes);
        }
        for row in &view.rows {
            let row_differences = differences(&rows[&row.repo_id], &row_properties(row));
            found.extend(row_differences.into_iter().map(|difference| format!("{}：{difference}", row.repo_id)));

            // 內容沒變的列沿用同一個 `Rc`。
            if let Some(before) = shown.get(&row.repo_id) {
                assert_eq!(Rc::ptr_eq(before, row), before == row, "{place} 第 {} 列", row.repo_id);
            }
        }
        assert!(found.is_empty(), "{place}\n{}", found.join("\n"));
        shown = view.rows.into_iter().map(|row| (row.repo_id, row)).collect();
    }
}

fn apply(model: &mut RepoManagerViewModel, op: &Value, language: &Language) -> Option<RepoOverride> {
    let id = || op["id"].as_i64().expect("id");
    match text(&op["op"]) {
        "open" => {}
        "snapshot" => {
            let repos = list(&op["repos"]).iter().map(read_row).collect();
            model.apply(repo_snapshot(repos, flag(&op["fetched"])));
        }
        "search" => model.set_search_text(text(&op["text"])),
        "skipped" => model.set_skipped_only(flag(&op["on"])),
        "language" => {
            language.switch(&op["language"]);
            model.refresh_language();
        }
        "mute" => return model.toggle_mute(id()),
        "force" => return model.toggle_force(id()),
        other => panic!("{other}"),
    }
    None
}

fn read_row(fields: &Value) -> RepoStatusRow {
    let category = match text(&fields[3]) {
        "Own" => RepoCategory::Own,
        "Organization" => RepoCategory::Organization,
        "Collaborator" => RepoCategory::Collaborator,
        other => panic!("{other}"),
    };
    let reason = text(&fields[5]);
    RepoStatusRow {
        repo: Arc::new(RepoInfo {
            id: fields[0].as_i64().expect("id"),
            full_name: text(&fields[1]).to_owned(),
            name: String::new(),
            owner_id: 0,
            owner_login: String::new(),
            owner_type: String::new(),
            is_private: false,
            is_fork: flag(&fields[2]),
            is_archived: false,
            is_disabled: false,
            default_branch: String::new(),
            html_url: String::new(),
            pushed_at: None,
            category,
        }),
        monitored: flag(&fields[4]),
        reason: SkipReason::ALL.into_iter().find(|known| known.name() == reason).expect(reason),
        can_force_include: flag(&fields[6]),
        override_: RepoOverride { muted: flag(&fields[7]), force_included: flag(&fields[8]) },
        problem_note: fields[9].as_str().map(str::to_owned),
    }
}

/// C# 的 RepoManagerViewModel 的每一個公開屬性。空狀態的文字在有列的時候畫面上看不到，那時不比。
fn page_properties(view: &RepoManagerView, hidden_empty_text: &Value) -> Properties {
    let values = json!({
        "SearchText": view.search_text,
        "IsSearchEmpty": view.search_placeholder.is_some(),
        "SkippedOnly": view.skipped_only,
        "CountText": view.count_text,
        "HasEmptyState": view.empty_text.is_some(),
        "EmptyText": view.empty_text.map_or_else(|| hidden_empty_text.clone(), Value::from),
    });
    let Value::Object(values) = values else { unreachable!() };
    values.into_iter().collect()
}

/// C# 的 RepoRowViewModel 的每一個公開屬性。
fn row_properties(row: &RepoRowView) -> Properties {
    let values = json!({
        "RepoId": row.repo_id,
        "FullName": row.full_name,
        "CategoryText": row.category_text,
        "IsMonitored": row.is_monitored,
        "StatusText": row.status_text,
        "ReasonText": row.reason_text,
        "HasReason": !row.reason_text.is_empty(),
        "MuteButtonText": row.mute_button_text,
        "ForceButtonText": row.force_button_text,
        "CanToggleForce": row.can_toggle_force,
        "ForceTooltip": row.force_tooltip,
        "AutomationName": row.automation_name,
        "MuteAutomationName": row.mute_automation_name,
        "ForceAutomationName": row.force_automation_name,
    });
    let Value::Object(values) = values else { unreachable!() };
    values.into_iter().collect()
}
