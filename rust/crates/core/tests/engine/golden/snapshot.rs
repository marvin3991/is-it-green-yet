//! 引擎讀回一份 cache.db 之後發布的快照：讀回、分類、組快照、橫幅與原因行整條路和 C# 版比對。

use std::collections::HashMap;

use iigy_core::engine::MonitorSnapshot;
use iigy_core::localization::AppLanguage;
use iigy_core::models::RefreshMode;
use iigy_core::time::TimeSpan;
use iigy_test_support::{EngineHarness, FAKE_TOKEN};
use serde_json::{Value, json};

use super::{assert_no_differences, lines};

/// 測試分成幾個同時跑：每一個資料庫都要等磁碟。
const PARTS: usize = 4;

#[tokio::test]
async fn 讀回資料庫之後的快照和csharp版相同_1() {
    compare(0).await;
}

#[tokio::test]
async fn 讀回資料庫之後的快照和csharp版相同_2() {
    compare(1).await;
}

#[tokio::test]
async fn 讀回資料庫之後的快照和csharp版相同_3() {
    compare(2).await;
}

#[tokio::test]
async fn 讀回資料庫之後的快照和csharp版相同_4() {
    compare(3).await;
}

async fn compare(part: usize) {
    let mut differences = Vec::new();
    for (number, line) in lines("engine_snapshot").iter().enumerate().filter(|(number, _)| number % PARTS == part) {
        let h = arrange(line);
        let mut after_step = None;
        for seconds in line["steps"].as_array().expect("steps") {
            h.clock.advance(TimeSpan::from_secs(seconds.as_i64().expect("seconds")));
            h.step().await;
            after_step.get_or_insert_with(|| h.last());
        }

        let snapshots = h.snapshots();
        if line["count"] != json!(snapshots.len()) {
            differences.push(format!("{number}: expected {} snapshots, got {}", line["count"], snapshots.len()));
        }
        let shown = [("first", snapshots[0].clone()), ("afterStep", after_step.expect("a step")), ("last", h.last())];
        for (moment, snapshot) in shown {
            let actual = show(&snapshot);
            for (field, expected) in line[moment].as_object().expect("a snapshot") {
                if actual[field] != *expected {
                    let got = &actual[field];
                    differences.push(format!("{number} {moment}.{field}:\n  expected {expected}\n  got      {got}"));
                }
            }
        }
    }
    assert_no_differences(&differences);
}

/// `network`：`signed-out` 沒有 token；`down` 每個請求都連線失敗；`user-only` 只有 E1 有回應。
fn arrange(line: &Value) -> EngineHarness {
    let network = line["network"].as_str().expect("network");
    let h = EngineHarness::create_without_token(|h| {
        for _ in line["steps"].as_array().expect("steps") {
            if network == "signed-out" {
                h.tokens.returns_none()
            } else {
                h.tokens.returns(FAKE_TOKEN)
            };
        }

        let flag = |name: &str| line[name].as_bool().expect(name);
        h.change_settings(|settings| {
            settings.language = match line["language"].as_str() {
                Some("English") => AppLanguage::English,
                _ => AppLanguage::TraditionalChinese,
            };
            settings.include_forks = flag("forks");
            settings.include_collaborator_repos = flag("collaborators");
            settings.allow_write_actions = flag("writes");
            settings.refresh_mode = if flag("paused") { RefreshMode::Paused } else { RefreshMode::Auto };
        });
        h.execute(line["sql"].as_str().expect("sql"));
    });

    let github = std::sync::Arc::downgrade(&h.github);
    let user_only = network == "user-only";
    h.github.on_request(move |request| {
        let github = github.upgrade().expect("the fake is alive while it is used");
        github.set_network_down(!user_only || request.url.path() != "/user");
    });
    h
}

/// 和 `EngineSnapshotGolden.Show` 相同的寫法。
fn show(snapshot: &MonitorSnapshot) -> Value {
    let ticks = |span: Option<TimeSpan>| span.map(TimeSpan::ticks);
    let rows: Vec<Value> = snapshot
        .rows
        .iter()
        .map(|row| json!([row.run.id, row.repo.id, row.state.label, row.workflow_name, row.is_tracked_failure]))
        .collect();
    let repos: Vec<Value> = snapshot
        .repos
        .iter()
        .map(|row| {
            let (muted, forced) = (row.override_.muted, row.override_.force_included);
            json!([
                row.repo.id,
                row.monitored,
                row.reason.name(),
                row.can_force_include,
                muted,
                forced,
                row.problem_note
            ])
        })
        .collect();
    let summary = &snapshot.summary;
    let mut watched: Vec<i64> = snapshot.watched_run_ids.iter().copied().collect();
    watched.sort();
    json!({
        "rows": rows,
        "summary": [
            format!("{:?}", summary.state),
            summary.pending_count,
            summary.failing_count,
            summary.stale_repo_count,
            summary.issues.0,
        ],
        "updated": snapshot.last_updated_utc.map(|at| at.utc_ticks()),
        "repos": repos,
        "banner": snapshot.banner.as_ref().map(|banner| [format!("{:?}", banner.kind), banner.text.clone()]),
        "loading": [snapshot.loading.completed, snapshot.loading.total],
        "auth": format!("{:?}", snapshot.auth),
        "source": format!("{:?}", snapshot.token_source),
        "tray": snapshot.tray_issue_line,
        "offline": snapshot.offline,
        "watched": watched,
        "eta": by_run(&snapshot.eta, |id, eta| {
            // C# 把 1.0 寫成 1。
            let progress = eta.progress.map(|value| if value.fract() == 0.0 { json!(value as i64) } else { json!(value) });
            json!([id, eta.elapsed.ticks(), ticks(eta.median), ticks(eta.remaining), ticks(eta.overrun), progress])
        }),
        "durations": by_run(&snapshot.completed_durations, |id, duration| json!([id, duration.ticks()])),
        "pulls": by_run(&snapshot.pull_request_numbers, |id, numbers| json!([id, numbers])),
        "fetched": snapshot.repo_list_fetched,
        "actions": by_run(&snapshot.actions, |id, actions| {
            json!([
                id,
                actions.repo_id,
                actions.run_attempt,
                format!("{:?}", actions.rerun_failed_jobs),
                format!("{:?}", actions.rerun_all),
                format!("{:?}", actions.cancel),
                format!("{:?}", actions.force_cancel),
                actions.show_force_cancel,
            ])
        }),
        "writes": snapshot.writes_enabled,
    })
}

/// 依 run id 排序。
fn by_run<T>(map: &HashMap<i64, T>, show: impl Fn(i64, &T) -> Value) -> Vec<Value> {
    let mut ids: Vec<i64> = map.keys().copied().collect();
    ids.sort();
    ids.into_iter().map(|id| show(id, &map[&id])).collect()
}
