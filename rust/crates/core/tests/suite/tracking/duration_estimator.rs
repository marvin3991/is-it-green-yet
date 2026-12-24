//! Tracking/DurationEstimatorTests.cs。

use super::samples::{hours, mins, now, secs, some, template_run};
use iigy_core::models::RunInfo;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tracking::{EtaInfo, completed_duration, estimate, median, queued_duration};
use iigy_test_support::TAIPEI;

fn in_progress(run_started_at: Option<DateTimeOffset>) -> RunInfo {
    RunInfo { run_started_at, ..template_run() }
}

fn with_state(status: Option<&str>, conclusion: Option<&str>) -> RunInfo {
    RunInfo { status: status.map(str::to_owned), conclusion: conclusion.map(str::to_owned), ..template_run() }
}

fn completed(run_started_at: Option<DateTimeOffset>, updated_at: DateTimeOffset) -> RunInfo {
    RunInfo { run_started_at, updated_at, ..with_state(Some("completed"), Some("success")) }
}

fn minutes<const N: usize>(values: [i64; N]) -> Vec<TimeSpan> {
    values.into_iter().map(mins).collect()
}

fn no_estimate(elapsed: TimeSpan) -> EtaInfo {
    EtaInfo { elapsed, median: None, remaining: None, overrun: None, progress: None }
}

// ── 中位數（§8.2）──

#[test]
fn 樣本0筆不預估() {
    assert_eq!(None, median(&[]));

    let eta = estimate(&in_progress(Some(now() - mins(4))), &[], now()).unwrap();

    assert_eq!(no_estimate(mins(4)), eta);
}

#[test]
fn 樣本2筆不預估() {
    let samples = minutes([5, 6]);
    assert_eq!(None, median(&samples));

    let eta = estimate(&in_progress(Some(now() - mins(4))), &samples, now()).unwrap();

    assert_eq!(no_estimate(mins(4)), eta);
}

#[test]
fn 樣本3筆取中位數() {
    // 傳入順序是新到舊，不是大小順序。
    assert_eq!(Some(mins(6)), median(&minutes([7, 5, 6])));
}

#[test]
fn 偶數筆取中間兩筆平均() {
    let samples = [40, 10, 30, 20].map(secs);

    assert_eq!(Some(secs(25)), median(&samples));
}

#[test]
fn 剛好10筆全部採用() {
    // 第 10 筆（最舊）被排除的話，中位數會是 5m。
    let samples = minutes([1, 2, 3, 4, 5, 6, 7, 8, 9, 100]);

    assert_eq!(Some(secs(330)), median(&samples));
}

#[test]
fn 超過10筆只取最近10筆() {
    // 第 11 筆是極端值；算進去的話中位數會變成 6m。
    let mut samples = minutes([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    samples.push(hours(1000));

    assert_eq!(Some(secs(330)), median(&samples));
}

#[test]
fn 負的樣本當成0() {
    // 和完成耗時「負值當 0」同一條規則；不夾住的話中位數會是 -1m。
    assert_eq!(Some(TimeSpan::ZERO), median(&minutes([-5, -1, 4])));
}

#[test]
fn 極大樣本取平均不溢位() {
    assert_eq!(Some(TimeSpan::MAX), median(&[TimeSpan::MAX; 4]));
}

#[test]
fn 不改動呼叫端的樣本清單() {
    let samples = minutes([7, 5, 6]);

    median(&samples);

    assert_eq!(minutes([7, 5, 6]), samples);
}

// ── 進行中的預估（§8.2）──

#[test]
fn 在預估內回傳剩餘時間與進度() {
    let eta = estimate(&in_progress(Some(now() - secs(252))), &[mins(7); 3], now()).unwrap();

    assert_eq!(secs(252), eta.elapsed);
    assert_eq!(Some(mins(7)), eta.median);
    assert_eq!(Some(secs(168)), eta.remaining);
    assert_eq!(None, eta.overrun);
    assert!((eta.progress.unwrap() - 0.6).abs() < 1e-10);
}

#[test]
fn 剩餘時間保留原始精度由顯示層進位() {
    // 「約剩 3m」的無條件進位是 DisplayFormatter::approx 的事，這裡回傳實際差值 2m10s。
    let eta = estimate(&in_progress(Some(now() - secs(170))), &[mins(5); 3], now()).unwrap();

    assert_eq!(Some(secs(130)), eta.remaining);
}

#[test]
fn 剛好等於預估算在預估內() {
    let eta = estimate(&in_progress(Some(now() - mins(3))), &[mins(3); 3], now()).unwrap();

    assert_eq!(Some(TimeSpan::ZERO), eta.remaining);
    assert_eq!(None, eta.overrun);
    assert_eq!(Some(1.0), eta.progress);
}

#[test]
fn 超過預估回傳Overrun() {
    let expected = secs(400);
    let eta = estimate(&in_progress(Some(now() - secs(580))), &[expected; 3], now()).unwrap();

    assert_eq!(secs(580), eta.elapsed);
    assert_eq!(Some(expected), eta.median);
    assert_eq!(None, eta.remaining);
    assert_eq!(Some(mins(3)), eta.overrun);
    // 超過預估時進度條滿格（改用 Warning 色由 App 決定）。
    assert_eq!(Some(1.0), eta.progress);
}

#[test]
fn 預估為0時不出現NaN() {
    let zeros = [TimeSpan::ZERO; 3];

    let at_start = estimate(&in_progress(Some(now())), &zeros, now()).unwrap();
    let later = estimate(&in_progress(Some(now() - secs(10))), &zeros, now()).unwrap();

    assert_eq!(Some(TimeSpan::ZERO), at_start.remaining);
    assert_eq!(None, at_start.overrun);
    assert_eq!(Some(1.0), at_start.progress);

    assert_eq!(None, later.remaining);
    assert_eq!(Some(secs(10)), later.overrun);
    assert_eq!(Some(1.0), later.progress);
}

#[test]
fn 極大預估值的進度仍在0到1之間() {
    let eta = estimate(&in_progress(Some(now() - mins(1))), &[TimeSpan::MAX; 3], now()).unwrap();

    assert_eq!(Some(TimeSpan::MAX - mins(1)), eta.remaining);
    assert!((0.0..=1.0).contains(&eta.progress.unwrap()));
}

#[test]
fn 排隊中回null() {
    for status in ["queued", "requested", "pending"] {
        let run = RunInfo { run_started_at: Some(now() - mins(2)), ..with_state(Some(status), None) };

        assert_eq!(None, estimate(&run, &[mins(3); 3], now()), "{status}");
    }
}

#[test]
fn 只有進行中的run才預估() {
    for (status, conclusion) in [
        (Some("completed"), Some("success")),
        (Some("completed"), Some("failure")),
        (Some("completed"), Some("cancelled")),
        (Some("completed"), Some("action_required")),
        (Some("waiting"), None),
        (Some("brand_new_status"), None),
        (None, None),
    ] {
        let run = with_state(status, conclusion);

        assert_eq!(None, estimate(&run, &[mins(3); 3], now()), "{status:?} {conclusion:?}");
    }
}

#[test]
fn 開始時間在未來時elapsed為0() {
    // GitHub 的時鐘比本機快 30 秒：不得出現負的已執行時間或大於預估的剩餘時間。
    let run = in_progress(Some(now() + secs(30)));

    let with_samples = estimate(&run, &[mins(3); 3], now()).unwrap();
    let without_samples = estimate(&run, &[], now()).unwrap();

    assert_eq!(TimeSpan::ZERO, with_samples.elapsed);
    assert_eq!(Some(mins(3)), with_samples.remaining);
    assert_eq!(None, with_samples.overrun);
    assert_eq!(Some(0.0), with_samples.progress);
    assert_eq!(TimeSpan::ZERO, without_samples.elapsed);
}

#[test]
fn 進行中的run_started_at缺值也改用created_at() {
    let run = RunInfo { created_at: now() - mins(4), ..in_progress(None) };

    assert_eq!(mins(4), estimate(&run, &[], now()).unwrap().elapsed);
}

#[test]
fn 不同時區的時間戳相減結果一樣() {
    let run = in_progress(Some(now() - secs(252)));

    let eta = estimate(&run, &[], now().to_offset(TAIPEI)).unwrap();

    assert_eq!(secs(252), eta.elapsed);
}

// ── 已完成的耗時（§8.1）──

#[test]
fn 完成耗時是updated_at減run_started_at() {
    for conclusion in ["success", "failure", "timed_out", "cancelled", "skipped", "brand_new"] {
        // created_at 比 run_started_at 早很多（例如重跑），不得拿來算。
        let run = RunInfo {
            created_at: now() - hours(2),
            run_started_at: Some(now() - mins(10)),
            updated_at: now() - mins(10) + secs(192),
            ..with_state(Some("completed"), Some(conclusion))
        };

        assert_eq!(Some(secs(192)), completed_duration(&run), "{conclusion}");
    }
}

#[test]
fn 未完成的run沒有完成耗時() {
    for (status, conclusion) in [
        (Some("queued"), None),
        (Some("in_progress"), None),
        (Some("waiting"), None),
        (Some("completed"), Some("action_required")),
        (Some("brand_new_status"), None),
        (None, None),
    ] {
        assert_eq!(None, completed_duration(&with_state(status, conclusion)), "{status:?}");
    }
}

#[test]
fn run_started_at缺值改用created_at() {
    let run = RunInfo { created_at: now() - mins(10), ..completed(None, now() - mins(7)) };

    assert_eq!(Some(mins(3)), completed_duration(&run));
}

#[test]
fn 完成時間早於開始時間時耗時為0() {
    let run = completed(Some(now()), now() - secs(5));

    assert_eq!(Some(TimeSpan::ZERO), completed_duration(&run));
}

#[test]
fn 完成耗時不受時間戳的時區影響() {
    let run = completed(Some(now()), (now() + secs(45)).to_offset(TAIPEI));

    assert_eq!(Some(secs(45)), completed_duration(&run));
}

// ── 排隊時間（§8.2）──

fn queued(run_attempt: i32, created_at: DateTimeOffset, run_started_at: Option<DateTimeOffset>) -> RunInfo {
    RunInfo { status: some("queued"), run_attempt, created_at, run_started_at, ..template_run() }
}

#[test]
fn 第1次嘗試的run_started_at等於created_at時排隊時間不變() {
    // 第 1 次嘗試的 run_started_at 和 created_at 相同：結果和第一階段的 now − created_at 一樣。
    let queued_at = now() - secs(65);

    assert_eq!(secs(65), queued_duration(&queued(1, queued_at, Some(queued_at)), now()));
}

#[test]
fn 重跑剛送出時run_attempt還是1也從新的run_started_at算() {
    // 重跑剛送出的過渡期：回應的 run_attempt 還是 1，run_started_at 已經是這次嘗試的開始時間（比 created_at 晚 30 分鐘）。
    let started = now() - secs(65);

    assert_eq!(secs(65), queued_duration(&queued(1, started - mins(30), Some(started)), now()));
}

#[test]
fn 重跑的排隊時間從這次嘗試的run_started_at算() {
    // 重跑時 GitHub 保留最初的 created_at，run_started_at 換成這次嘗試的開始時間（比 created_at 晚 30 分鐘）。
    let started = now() - secs(65);

    assert_eq!(secs(65), queued_duration(&queued(2, started - mins(30), Some(started)), now()));
}

#[test]
fn run_started_at缺值時排隊時間退回created_at() {
    assert_eq!(mins(4), queued_duration(&queued(2, now() - mins(4), None), now()));
}

#[test]
fn run_started_at在未來時排隊時間為0() {
    // GitHub 的時鐘比本機快 30 秒：不得出現負的排隊時間。
    let run = queued(2, now() - mins(30), Some(now() + secs(30)));

    assert_eq!(TimeSpan::ZERO, queued_duration(&run, now()));
}
