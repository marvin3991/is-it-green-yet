use std::sync::Arc;

use iigy_core::filtering::RunRow;
use iigy_core::localization;
use iigy_core::models::{DisplayState, FilterPreferences, RepoInfo, RunInfo, RunState};
use iigy_presenter::filter_view_model::{FilterChange, FilterField, FilterViewModel};
use serde_json::{Value, json};

use super::samples::{self, flag, list, maybe, owned, text};

#[test]
fn 篩選列相同() {
    let _guard = super::language_guard();
    let mut differences = Vec::new();
    for (index, line) in super::lines("main_filter").iter().enumerate() {
        super::start_in_chinese();
        let mut filter = FilterViewModel::new(&preferences(&line["preferences"]));
        let mut expected = super::Expected::default();
        expected.compare(&line["start"], &show(&filter), &format!("第 {index} 行"), &mut differences);
        for (number, step) in list(&line["steps"]).iter().enumerate() {
            let op = &step["op"];
            let change = match text(&op[0]) {
                "options" => {
                    filter.update_options(&list(&op[1]).iter().map(row).collect::<Vec<_>>());
                    FilterChange::None
                }
                "check" => filter.set_option_checked(field(&op[1]), text(&op[2]), flag(&op[3])),
                "search" => filter.set_search_text(text(&op[1])),
                "attention" => filter.set_attention_only(flag(&op[1])),
                "clear" => filter.clear_all(),
                "language" => {
                    localization::set_current(samples::language(&op[1]));
                    filter.refresh_language();
                    FilterChange::None
                }
                other => panic!("{other}"),
            };
            let raised = match change {
                FilterChange::None => json!([]),
                FilterChange::Search => json!([false]),
                FilterChange::Preferences => json!([true]),
            };
            let place = format!("第 {index} 行第 {number} 步 {op}");
            if step["raised"] != raised {
                differences.push(format!("{place}\n  C#   {}\n  Rust {raised}", step["raised"]));
            }
            expected.compare(&step["changed"], &show(&filter), &place, &mut differences);
        }
    }
    super::start_in_chinese();
    super::assert_same("main_filter", &differences);
}

fn field(value: &Value) -> FilterField {
    FilterField::ALL.into_iter().find(|field| format!("{field:?}") == text(value)).expect("field")
}

fn preferences(value: &Value) -> FilterPreferences {
    let values = |value: &Value| list(value).iter().map(owned).collect();
    FilterPreferences {
        repos: values(&value[0]),
        workflows: values(&value[1]),
        events: values(&value[2]),
        statuses: values(&value[3]),
        branches: values(&value[4]),
        actors: values(&value[5]),
        attention_only: flag(&value[6]),
    }
}

/// 只有篩選用到的欄位不同。
fn row(value: &Value) -> RunRow {
    let repos = samples::repos(&json!([[100, "octo-org/sample-app", "sample-app", "Own", ""]]));
    let template = samples::row(
        &json!([
            1, 0, 1, 1, "", "", "queued", null, null, "", 1, null, null, null, null, null, 0, "", "", false, "Queued"
        ]),
        &repos,
    );
    let display = DisplayState::ALL.into_iter().find(|state| state.name() == text(&value[3])).expect("state");
    RunRow {
        repo: Arc::new(RepoInfo { full_name: owned(&value[0]), ..(*template.repo).clone() }),
        workflow_name: owned(&value[1]),
        run: Arc::new(RunInfo {
            event: owned(&value[2]),
            head_branch: maybe(&value[4], owned),
            actor_login: maybe(&value[5], owned),
            ..(*template.run).clone()
        }),
        state: RunState { display, ..template.state },
        ..template
    }
}

fn show(filter: &FilterViewModel) -> Value {
    let criteria = filter.to_criteria();
    let mut statuses: Vec<DisplayState> = criteria.statuses.iter().copied().collect();
    statuses.sort();
    let saved = filter.to_preferences();
    let mut shown = json!({
        "search": [filter.search_text(), filter.is_search_empty()],
        "attention": filter.attention_only(),
        "active": filter.has_active_filter(),
        "preferences": [
            saved.repos, saved.workflows, saved.events, saved.statuses, saved.branches, saved.actors, saved.attention_only
        ],
        "criteria": [
            criteria.repos.len(),
            criteria.workflows.len(),
            criteria.events.len(),
            statuses.iter().map(|state| state.name()).collect::<Vec<_>>(),
            criteria.branches.len(),
            criteria.actors.len(),
            criteria.search_text,
            criteria.attention_only,
        ],
    });
    for field in filter.fields() {
        let options: Vec<Value> =
            field.options().iter().map(|option| json!([option.value, option.text, option.is_checked])).collect();
        shown[field.field().automation_id()] =
            json!([field.label(), field.has_options(), field.has_selection(), options]);
    }
    shown
}
