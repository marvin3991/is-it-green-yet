use std::collections::HashMap;
use std::sync::Arc;

use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::discovery::SkipReason;
use iigy_core::engine::{BannerInfo, BannerKind, CancellingInfo, LoadingProgress, MonitorSnapshot, RepoStatusRow};
use iigy_core::filtering::RunRow;
use iigy_core::github::RateLimitSnapshot;
use iigy_core::localization;
use iigy_core::models::{ConnectionIssue, FilterPreferences, OverallState, RefreshMode, RepoInfo, RepoOverride};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_core::tracking::StatusSummary;
use iigy_presenter::filter_view_model::{FilterField, FilterViewModel};
use iigy_presenter::main_view_model::{
    ActionButton, BannerTone, MainAction, MainViewModel, REFRESH_MODES, StartupBanner, refresh_mode_text,
};
use iigy_presenter::window_navigator::DialogWindow;
use iigy_test_support::ManualClock;
use serde_json::{Value, json};

use super::samples::{self, bits, flag, int, list, maybe, now, small, span, text};

#[test]
fn 主畫面的每一步相同() {
    let _guard = super::language_guard();
    let mut differences = Vec::new();
    for (index, line) in super::lines("main_view_model").iter().enumerate() {
        super::start_in_chinese();
        let clock = ManualClock::new(now());
        let repos = samples::repos(&line["repos"]);
        let pool: Vec<RunRow> = list(&line["pool"]).iter().map(|row| samples::row(row, &repos)).collect();
        let warning = maybe(&line["warning"], banner_kind).map(|kind| -> StartupBanner {
            Box::new(move |language| BannerInfo {
                notice_id: 900,
                ..BannerInfo::new(kind, format!("startup {language:?}"), None)
            })
        });
        let filter = FilterViewModel::new(&FilterPreferences::default());
        let mut main = MainViewModel::new(clock.clone(), filter, warning, samples::refresh_mode(&line["mode"]));

        let mut expected = super::Expected::default();
        expected.compare(&line["start"], &show(&main, &repos), &format!("第 {index} 行"), &mut differences);
        for (number, step) in list(&line["steps"]).iter().enumerate() {
            let op = &step["op"];
            run(&mut main, &clock, op, &pool, &repos);
            let place = format!("第 {index} 行第 {number} 步 {}", op[0]);
            expected.compare(&step["changed"], &show(&main, &repos), &place, &mut differences);
        }
    }
    super::start_in_chinese();
    super::assert_same("main_view_model", &differences);
}

fn run(main: &mut MainViewModel, clock: &ManualClock, op: &Value, pool: &[RunRow], repos: &[Arc<RepoInfo>]) {
    match text(&op[0]) {
        "snapshot" => main.apply(Arc::new(snapshot(op, clock, pool, repos))),
        "elapsed" => {
            clock.advance(span(&op[1]));
            main.on_elapsed_tick();
        }
        "relative" => {
            clock.set_local_offset(TimeSpan::from_mins(int(&op[1])));
            main.on_relative_tick();
        }
        "menu" => main.set_menu_open(flag(&op[1])),
        "pointer" => main.set_pointer_over_button(flag(&op[1])),
        "width" => {
            main.set_list_width(if op[1] == "nan" {
                f64::NAN
            } else {
                f64::from_bits(u64::from_str_radix(text(&op[1]), 16).expect("hex"))
            });
        }
        "begin" => main.begin_sending(int(&op[1])),
        "end" => main.end_sending(int(&op[1]), int(&op[2])),
        "cancel" => main.cancel_sending(int(&op[1])),
        "search" => drop(main.change_filter(|filter| filter.set_search_text(text(&op[1])))),
        "attention" => drop(main.change_filter(|filter| filter.set_attention_only(flag(&op[1])))),
        "check" => drop(
            main.change_filter(|filter| filter.set_option_checked(FilterField::Status, text(&op[1]), flag(&op[2]))),
        ),
        "clear" => drop(main.change_filter(FilterViewModel::clear_all)),
        "language" => {
            localization::set_current(samples::language(&op[1]));
            main.refresh_language();
        }
        "background" => {
            let notice_id = int(&op[1]);
            let banner = BannerInfo::new(BannerKind::UnexpectedError, format!("background {notice_id}"), None);
            main.set_background_error(BannerInfo { notice_id, ..banner });
        }
        "dismiss" => main.dismiss_banner(),
        "mode" => main.show_refresh_mode(samples::refresh_mode(&op[1])),
        other => panic!("{other}"),
    }
}

fn banner_kind(value: &Value) -> BannerKind {
    const ALL: [BannerKind; 10] = [
        BannerKind::Unauthorized,
        BannerKind::PrimaryLimit,
        BannerKind::SecondaryLimit,
        BannerKind::Offline,
        BannerKind::ServerErrors,
        BannerKind::VersionError,
        BannerKind::Deprecated,
        BannerKind::DatabaseRecovered,
        BannerKind::SettingsRecovered,
        BannerKind::UnexpectedError,
    ];
    ALL.into_iter().find(|kind| format!("{kind:?}") == text(value)).expect("banner kind")
}

fn snapshot(op: &Value, clock: &ManualClock, pool: &[RunRow], repos: &[Arc<RepoInfo>]) -> MonitorSnapshot {
    fn pairs<T>(value: &Value, read: impl Fn(&Value) -> T) -> Arc<HashMap<i64, T>> {
        Arc::new(list(value).iter().map(|pair| (int(&pair[0]), read(&pair[1]))).collect())
    }
    let count = |value: &Value| int(value) as usize;
    let rows: Vec<RunRow> = list(&op[1]).iter().map(|index| pool[count(index)].clone()).collect();
    MonitorSnapshot {
        rows: Arc::new(rows),
        summary: StatusSummary {
            state: OverallState::NoData,
            pending_count: count(&op[2][0]),
            failing_count: count(&op[2][1]),
            stale_repo_count: count(&op[2][2]),
            issues: ConnectionIssue::NONE,
        },
        last_updated_utc: flag(&op[3]).then(|| clock.utc_now()),
        rate_limit: maybe(&op[4], |limit| RateLimitSnapshot {
            limit: maybe(&limit[1], small),
            remaining: maybe(&limit[0], small),
            used: None,
            reset_epoch: None,
            resource: None,
            server_date: None,
        }),
        repos: Arc::new(
            list(&op[5])
                .iter()
                .map(|repo| RepoStatusRow {
                    repo: repos[count(&repo[0])].clone(),
                    monitored: true,
                    reason: SkipReason::None,
                    can_force_include: false,
                    override_: RepoOverride { muted: flag(&repo[1]), force_included: flag(&repo[2]) },
                    problem_note: None,
                })
                .collect(),
        ),
        banner: maybe(&op[6], |banner| BannerInfo {
            notice_id: int(&banner[1]),
            ..BannerInfo::new(banner_kind(&banner[0]), format!("engine {}", text(&banner[0])), None)
        }),
        loading: LoadingProgress { completed: small(&op[7][0]), total: small(&op[7][1]) },
        auth: match text(&op[8]) {
            "Unknown" => AuthStatus::Unknown,
            "Ok" => AuthStatus::Ok,
            "Unauthorized" => AuthStatus::Unauthorized,
            other => panic!("{other}"),
        },
        token_source: if op[9] == "GhEnvironment" { TokenSource::GhEnvironment } else { TokenSource::None },
        tray_issue_line: None,
        offline: flag(&op[10]),
        refresh_mode: samples::refresh_mode(&op[11]),
        watched_run_ids: Arc::new(list(&op[12]).iter().map(int).collect()),
        eta: pairs(&op[13], samples::eta),
        completed_durations: pairs(&op[14], span),
        pull_request_numbers: pairs(&op[15], samples::pull_requests),
        repo_list_fetched: flag(&op[16]),
        actions: pairs(&op[17], samples::actions),
        cancelling: Arc::new(
            list(&op[18])
                .iter()
                .map(|id| (int(id), CancellingInfo { accepted_at_utc: now(), force_sent: false }))
                .collect(),
        ),
        writes_enabled: flag(&op[19]),
        sequence: int(&op[20]),
    }
}

fn show(main: &MainViewModel, repos: &[Arc<RepoInfo>]) -> Value {
    let has = |buttons: &[ActionButton], action| buttons.iter().any(|button| button.action == action);
    let summary = main.summary();
    assert_eq!(summary.text, summary.parts.concat());
    let mode = |mode: RefreshMode| format!("{mode:?}");
    let mut shown = json!({
        "rows": main.rows().map(|row| row.run_id).collect::<Vec<_>>(),
        "summary": summary.parts,
        "mode": [
            json!(mode(main.refresh_mode())),
            json!(main.refresh_mode_button_text()),
            json!(REFRESH_MODES.map(refresh_mode_text)),
            json!(mode(main.refresh_mode())),
        ],
        "banner": main.banner().map(|banner| json!([
            banner.text,
            match banner.tone { BannerTone::Warning => "Warning", BannerTone::Danger => "Danger" },
            banner.dismiss_label.is_some(),
            has(&banner.buttons, MainAction::RecheckAuth),
            has(&banner.buttons, MainAction::OpenDialog(DialogWindow::Settings)),
            has(&banner.buttons, MainAction::RetryNow),
            has(&banner.buttons, MainAction::OpenDialog(DialogWindow::RepoManager)),
            has(&banner.buttons, MainAction::OpenDataFolder),
        ])),
        "empty": main.empty_state().map(|empty| json!([
            format!("{:?}", empty.kind),
            empty.title,
            empty.detail,
            !empty.detail.is_empty(),
            has(&empty.buttons, MainAction::RecheckAuth),
            has(&empty.buttons, MainAction::OpenDialog(DialogWindow::Settings)),
            has(&empty.buttons, MainAction::RetryNow),
            has(&empty.buttons, MainAction::OpenDialog(DialogWindow::RepoManager)),
            has(&empty.buttons, MainAction::ClearFilters),
        ])),
        "tick": main.needs_elapsed_tick(),
        "filters": [
            json!(main.filter().fields().iter().map(|field| field.label()).collect::<Vec<_>>()),
            json!(main.filter().has_active_filter()),
        ],
        "overrides": repos
            .iter()
            .map(|repo| main.override_of(repo.id))
            .map(|value| [value.muted, value.force_included])
            .collect::<Vec<_>>(),
    });
    for row in main.rows() {
        let rerun_all = row.write_actions.as_ref().map(|actions| &actions.rerun_all);
        shown[format!("row{}", row.run_id)] = json!([
            row.title.encode_utf16().count(),
            row.state.label,
            row.actor_segment,
            row.show_branch_chip,
            row.start_text,
            row.show_start_time,
            row.duration_text,
            bits(row.progress_percent),
            row.is_watched,
            row.pull_request_link.is_some(),
            row.run_attempt,
            rerun_all.map(|action| action.reason.as_deref().unwrap_or("ok")),
        ]);
    }
    shown
}
