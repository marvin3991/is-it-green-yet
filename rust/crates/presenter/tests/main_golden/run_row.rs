use std::rc::Rc;

use iigy_core::display::DisplayFormatter;
use iigy_core::engine::CancellingInfo;
use iigy_core::localization;
use iigy_core::time::TimeSpan;
use iigy_presenter::main_window::run_menu::{RunCommand, RunMenuEntry, RunMenuView};
use iigy_presenter::run_row_view_model::{
    RowLayout, RowLink, RunRowExtras, RunRowView, RunRowViewModel, WriteActionView,
};
use iigy_test_support::ManualClock;
use serde_json::{Value, json};

use super::samples::{self, bits, flag, int, list, maybe, now, small, span, text};
use iigy_core::time::TimeProvider;

#[test]
fn 一列的所有內容相同() {
    let _guard = super::language_guard();
    let mut differences = Vec::new();
    for (index, line) in super::lines("main_run_row").iter().enumerate() {
        super::start_in_chinese();
        let clock = ManualClock::new(now());
        let formatter = Rc::new(DisplayFormatter::new(clock.clone()));
        let repos = samples::repos(&line["repos"]);
        let mut created: Option<RunRowViewModel> = None;
        let mut expected = super::Expected::default();
        for (number, step) in list(&line["steps"]).iter().enumerate() {
            let op = &step["op"];
            let before = created.as_ref().map(|model| model.view().clone());
            match (text(&op[0]), &mut created) {
                ("update", None) => {
                    let layout = layout(&line["layout"]);
                    let row = samples::row(&op[1], &repos);
                    created = Some(RunRowViewModel::new(row, extras(&op[2]), layout, formatter.clone(), now()));
                }
                ("update", Some(model)) => {
                    model.update(samples::row(&op[1], &repos), extras(&op[2]), clock.utc_now());
                }
                ("layout", Some(model)) => model.set_layout(layout(&op[1]), clock.utc_now()),
                ("elapsed", Some(model)) => {
                    clock.advance(span(&op[1]));
                    model.refresh_elapsed(clock.utc_now());
                }
                ("start", Some(model)) => {
                    clock.set_local_offset(TimeSpan::from_mins(int(&op[1])));
                    clock.advance(TimeSpan::from_mins(1));
                    model.refresh_start_time();
                }
                ("language", Some(model)) => {
                    localization::set_current(samples::language(&op[1]));
                    model.refresh_language(clock.utc_now());
                }
                (other, _) => panic!("{other}"),
            }

            let view = created.as_ref().expect("created").view();
            if let Some(before) = before {
                assert_eq!(*before == **view, Rc::ptr_eq(&before, view), "內容相同就要沿用同一個 Rc");
            }
            let place = format!("第 {index} 行第 {number} 步 {op}");
            expected.compare(&step["changed"], &show(view), &place, &mut differences);
        }
    }
    super::start_in_chinese();
    super::assert_same("main_run_row", &differences);
}

fn layout(value: &Value) -> RowLayout {
    RowLayout { show_actor: flag(&value[0]), show_branch: flag(&value[1]), show_time_detail: flag(&value[2]) }
}

fn extras(value: &Value) -> RunRowExtras {
    RunRowExtras {
        is_watched: flag(&value[0]),
        eta: maybe(&value[1], samples::eta),
        completed_duration: maybe(&value[2], span),
        pull_request_numbers: list(&value[3]).iter().map(small).collect(),
        actions: maybe(&value[4], samples::actions),
        cancelling: flag(&value[5]).then(|| CancellingInfo { accepted_at_utc: now(), force_sent: false }),
        writes_enabled: flag(&value[6]),
        sending: flag(&value[7]),
    }
}

/// `PresenterSamples.Show(RunRowViewModel)`。
fn show(row: &RunRowView) -> Value {
    let watch_name = RunMenuView::of(row).entries.into_iter().find_map(|entry| match entry {
        RunMenuEntry::Item(item) if item.command == RunCommand::ToggleWatch => Some(item.accessible_name),
        _ => None,
    });
    let link = |link: &RowLink| link.uri.as_ref().map(ToString::to_string).unwrap_or_default();
    let maybe_link = |value: &Option<RowLink>| value.as_ref().map(link);
    let write = |action: &WriteActionView| json!([action.enabled, action.reason]);
    let confirm = row.confirm_target();
    json!({
        "ids": [row.run_id, row.repo_id, row.run_attempt],
        "state": [row.state.display.name(), format!("{:?}", row.state.category), row.state.label, row.state.raw_value],
        "title": row.title,
        "titleTooltip": row.title_tooltip,
        "repo": [row.repo_name, row.repo_full_name],
        "workflow": row.workflow_segment,
        "trigger": [row.trigger_separator, row.trigger_text, row.trigger_link.is_some(), row.trigger_tooltip],
        "actor": [row.actor_segment, row.actor_tooltip],
        "meta": row.meta_tooltip,
        "attempt": [row.attempt_text, !row.attempt_text.is_empty()],
        "branch": [row.branch_text, row.show_branch_chip, row.branch_link.is_some()],
        "watched": row.is_watched,
        "start": [row.start_text, row.start_tooltip, row.show_start_time],
        "duration": [row.duration_text, row.duration_tooltip],
        "progress": [row.show_progress, bits(row.progress_percent), row.progress_overrun.then_some("Overrun")],
        "name": row.automation_name,
        "menu": [row.pull_request_link.is_some(), row.can_copy_failed_log, watch_name],
        "write": row.write_actions.as_ref().map(|actions| json!([
            write(&actions.rerun_failed_jobs),
            write(&actions.rerun_all),
            write(&actions.cancel),
            actions.force_cancel.as_ref().map(write),
        ])),
        "cancelling": row.is_cancelling,
        "ticking": row.is_ticking,
        "links": [
            Some(row.run_url_text.clone()),
            Some(link(&row.run_link)),
            Some(link(&row.repo_actions_link)),
            Some(link(&row.commit_link)),
            maybe_link(&row.pull_request_link),
            maybe_link(&row.trigger_link),
            maybe_link(&row.branch_link),
        ],
        "confirm": [confirm.repo_full_name, confirm.workflow, confirm.run_number, confirm.attempt, confirm.branch],
    })
}
