//! Polling/IntervalPolicyTests.cs。

use iigy_core::models::RefreshMode::{Auto, Minute1, Minutes5, Paused, Seconds30};
use iigy_core::models::RunInfo;
use iigy_core::polling::{
    error_backoff, fixed_mode_interval, last_activity, periodic, repo_runs_interval, stretch_factor,
};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::TAIPEI;

use crate::tracking::samples::{days, hours, mins, now, secs, template_run};

fn run(created_at: DateTimeOffset, updated_at: DateTimeOffset) -> RunInfo {
    RunInfo { created_at, updated_at, ..template_run() }
}

fn close(expected: f64, actual: f64) {
    assert!((expected - actual).abs() < 1e-10, "{expected} != {actual}");
}

#[test]
fn 安靜repo的間隔照spec例子表() {
    // spec §6.2 可重算的例子（k = 1，未鎖定）。
    for (since, expected) in [(mins(5), 30), (mins(15), 30), (mins(60), 120), (mins(150), 300), (hours(24), 300)] {
        let interval = repo_runs_interval(false, Some(now() - since), now(), Auto, 1.0, false);

        assert_eq!(Some(secs(expected)), interval, "{since:?}");
    }
}

#[test]
fn repoRunning為15秒() {
    // 不論 last_activity 多久以前、甚至沒有，只要有未完成的 run 就是 15 秒。
    for last in [Some(now() - days(30)), None] {
        assert_eq!(Some(secs(15)), repo_runs_interval(true, last, now(), Auto, 1.0, false));
    }
}

#[test]
fn pushed_at算進lastActivity() {
    let old_run = run(now() - days(3), now() - days(3) + mins(5));
    let pushed_at = now() - mins(10);

    let last = last_activity([&old_run], Some(pushed_at));

    assert_eq!(Some(pushed_at), last);
    // push 後 10 分鐘：600 ÷ 30 = 20 → 下限 30 秒；沒算進 pushed_at 的話會是 300 秒。
    assert_eq!(Some(secs(30)), repo_runs_interval(false, last, now(), Auto, 1.0, false));
}

#[test]
fn run的created_at與updated_at取較晚者() {
    let runs = [run(now() - hours(5), now() - hours(4)), run(now() - hours(2), now() - hours(1))];

    assert_eq!(Some(now() - hours(1)), last_activity(&runs, Some(now() - hours(3))));
    assert_eq!(Some(now() - hours(1)), last_activity(&runs, None));
}

#[test]
fn 時區不同的時間戳依實際時刻比較() {
    // 10:30+08:00 = 02:30Z，比 02:00Z 的 pushed_at 晚。
    let local = DateTimeOffset::new((2026, 10, 24), (10, 30, 0), TAIPEI);

    assert_eq!(Some(now() + mins(30)), last_activity([&run(local, local)], Some(now())));
}

#[test]
fn 沒有任何活動用上限() {
    let last = last_activity([], None);

    assert_eq!(None, last);
    assert_eq!(Some(secs(300)), repo_runs_interval(false, last, now(), Auto, 1.0, false));
}

#[test]
fn 未來的lastActivity用下限() {
    // GitHub 時間戳比本機快（時鐘誤差）時，經過時間視為 0，不出現負值。
    let last = Some(now() + mins(10));

    assert_eq!(Some(secs(30)), repo_runs_interval(false, last, now(), Auto, 1.0, false));
}

#[test]
fn 鎖定下限300秒() {
    let locked = |running, since, k| repo_runs_interval(running, Some(now() - since), now(), Auto, k, true);
    assert_eq!(Some(secs(300)), locked(true, TimeSpan::ZERO, 1.0));
    assert_eq!(Some(secs(300)), locked(false, hours(1), 1.0));
    // 已經超過下限時不再拉長：300 × 2 = 600。
    assert_eq!(Some(secs(600)), locked(false, days(1), 2.0));
    assert_eq!(Some(secs(300)), periodic(tuning::PROBE_INTERVAL, Auto, 1.0, true, true));
    assert_eq!(Some(tuning::PULL_LIST_TTL), periodic(tuning::PULL_LIST_TTL, Auto, 1.0, true, false));
}

#[test]
fn 低額度倍率表() {
    // spec §6.4 的倍率表。
    for (ratio, expected) in [(0.30, 1.0), (0.20, 2.0), (0.10, 2.5), (0.05, 5.0), (0.02, 8.0)] {
        close(expected, stretch_factor(Some(ratio)));
    }
}

#[test]
fn 額度比例的邊界() {
    // None（還不知道額度）與 NaN（無法計算）都當成不拉長；ratio = 0 時是上限。
    for (ratio, expected) in
        [(None, 1.0), (Some(0.25), 1.0), (Some(1.0), 1.0), (Some(0.0), 8.0), (Some(-0.1), 8.0), (Some(f64::NAN), 1.0)]
    {
        close(expected, stretch_factor(ratio));
    }
}

#[test]
fn k套用到探測與週期目標() {
    // 1 小時前：3600 ÷ 30 = 120，再乘 k。
    for (k, probe, pull_list, running, quiet_hour) in [(2.0, 60, 3600, 30, 240), (8.0, 240, 14400, 120, 960)] {
        assert_eq!(Some(secs(probe)), periodic(tuning::PROBE_INTERVAL, Auto, k, false, true));
        assert_eq!(Some(secs(pull_list)), periodic(tuning::PULL_LIST_TTL, Auto, k, false, false));
        assert_eq!(Some(secs(running)), repo_runs_interval(true, Some(now()), now(), Auto, k, false));
        assert_eq!(Some(secs(quiet_hour)), repo_runs_interval(false, Some(now() - hours(1)), now(), Auto, k, false));

        // 其他週期目標（E6、PR 清單、workflow 清單、補抓、完整清單）也一樣乘 k。
        for base in [
            tuning::QUIET_MAX,
            tuning::PULL_LIST_TTL_ACTIVE,
            tuning::WORKFLOWS_REFRESH,
            tuning::SEED_RECHECK,
            tuning::REPO_LIST_REFRESH,
        ] {
            assert_eq!(Some(base * k), periodic(base, Auto, k, false, false));
        }
    }
}

#[test]
fn k小於1時當成1() {
    // k 只會是 1 或 STRETCH_MIN～STRETCH_MAX（§6.4）；不合理的值不能讓間隔變短。
    for k in [0.0, 0.5, -3.0, f64::NAN] {
        assert_eq!(Some(secs(15)), repo_runs_interval(true, Some(now()), now(), Auto, k, false));
        assert_eq!(Some(tuning::PROBE_INTERVAL), periodic(tuning::PROBE_INTERVAL, Auto, k, false, true));
    }
}

#[test]
fn k超過上限時當成上限() {
    for k in [100.0, f64::INFINITY] {
        assert_eq!(
            Some(tuning::ACTIVE_REPO_INTERVAL * tuning::STRETCH_MAX),
            repo_runs_interval(true, Some(now()), now(), Auto, k, false)
        );
        assert_eq!(tuning::REPO_ERROR_BACKOFF_MAX * tuning::STRETCH_MAX, error_backoff(tuning::QUIET_MIN, days(1), k));
    }
}

#[test]
fn 固定模式() {
    assert_eq!(Some(secs(30)), fixed_mode_interval(Seconds30));
    assert_eq!(Some(secs(60)), fixed_mode_interval(Minute1));
    assert_eq!(Some(secs(300)), fixed_mode_interval(Minutes5));
    assert_eq!(None, fixed_mode_interval(Auto));
    assert_eq!(None, fixed_mode_interval(Paused));

    // base 換成該秒數：有 run 在跑也一樣，安靜很久也一樣。
    assert_eq!(Some(secs(60)), repo_runs_interval(true, Some(now()), now(), Minute1, 1.0, false));
    assert_eq!(Some(secs(30)), repo_runs_interval(false, Some(now() - days(1)), now(), Seconds30, 1.0, false));

    // 探測跟著固定秒數，其他週期目標不跟。
    assert_eq!(Some(secs(300)), periodic(tuning::PROBE_INTERVAL, Minutes5, 1.0, false, true));
    assert_eq!(Some(tuning::PULL_LIST_TTL), periodic(tuning::PULL_LIST_TTL, Minutes5, 1.0, false, false));

    // k 與鎖定下限照舊。
    assert_eq!(Some(secs(60)), repo_runs_interval(false, Some(now()), now(), Seconds30, 2.0, false));
    assert_eq!(Some(secs(300)), periodic(tuning::PROBE_INTERVAL, Seconds30, 1.0, true, true));
}

#[test]
fn 暫停回null() {
    assert_eq!(None, repo_runs_interval(true, Some(now()), now(), Paused, 1.0, false));
    assert_eq!(None, repo_runs_interval(false, Some(now() - days(1)), now(), Paused, 2.0, true));
    assert_eq!(None, periodic(tuning::PROBE_INTERVAL, Paused, 1.0, false, true));
    assert_eq!(None, periodic(tuning::REPO_LIST_REFRESH, Paused, 1.0, false, false));
}

#[test]
fn 錯誤退避不短於正常間隔() {
    // spec 的 k = 4 案例：max(1200, min(1200 × 2, 600 × 4)) = 2400。
    assert_eq!(secs(2400), error_backoff(secs(1200), secs(1200), 4.0));
    // 上限 600 秒比正常間隔短時，仍用正常間隔。
    let ttl = tuning::PULL_LIST_TTL;
    assert_eq!(ttl, error_backoff(ttl, ttl, 1.0));
    // 倍增到上限為止。
    for (previous, expected) in [(30, 60), (60, 120), (480, 600), (600, 600)] {
        assert_eq!(secs(expected), error_backoff(secs(30), secs(previous), 1.0));
    }
}

#[test]
fn 錯誤退避的上一次間隔不合理時不溢位也不變短() {
    assert_eq!(secs(600), error_backoff(secs(30), TimeSpan::MAX, 1.0));
    assert_eq!(secs(30), error_backoff(secs(30), TimeSpan::ZERO, 1.0));
    assert_eq!(secs(30), error_backoff(secs(30), secs(-90), 1.0));
}

/// `ArgumentOutOfRangeException` 在 Rust 是 panic。
#[test]
fn 不合理的基本間隔丟例外() {
    let panics = |f: fn()| std::panic::catch_unwind(f).is_err();

    assert!(panics(|| _ = periodic(TimeSpan::ZERO, Auto, 1.0, false, false)));
    assert!(panics(|| _ = periodic(secs(-1), Auto, 1.0, false, false)));
    assert!(panics(|| _ = error_backoff(TimeSpan::ZERO, secs(30), 1.0)));
}
