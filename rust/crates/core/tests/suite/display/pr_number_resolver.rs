//! Display/PrNumberResolverTests.cs。

use iigy_core::display::pr_number_resolver::resolve;
use iigy_core::models::{PullRequestInfo, RunInfo};

use super::samples::{self, FORK_HTML_URL, FORK_REPO_ID, OTHER_SHA, REPO_ID, SHA, pull_request, run_with_event};
use crate::tracking::samples::some;

const HERE: Option<i64> = Some(REPO_ID);
const FORK: Option<i64> = Some(FORK_REPO_ID);

/// feature/login 上的 `pull_request` run，帶這些 PR 編號。
fn pull_request_run<const N: usize>(numbers: [i32; N]) -> RunInfo {
    RunInfo {
        head_branch: some("feature/login"),
        pull_request_numbers: numbers.into(),
        ..run_with_event("pull_request")
    }
}

#[test]
fn 同sha的開啟中PR優先() {
    let open = [pull_request(7, OTHER_SHA, HERE), pull_request(9, SHA, HERE)];

    assert_eq!([9], *resolve(&pull_request_run([5]), Some(&open), &[3]));
}

#[test]
fn 比對不到退回pull_requests() {
    let open = [pull_request(7, OTHER_SHA, HERE)];

    // 有多個時全部回傳（tooltip 列出全部），順序照 API。
    assert_eq!([5, 6], *resolve(&pull_request_run([5, 6]), Some(&open), &[3]));
}

#[test]
fn 都沒有用本地保存的編號() {
    // PR 關閉後 API 不再回傳，靠第一次觀察到時存下的編號。
    let open = [pull_request(7, OTHER_SHA, HERE)];

    assert_eq!([4], *resolve(&pull_request_run([]), Some(&open), &[4]));
}

#[test]
fn fork空陣列且比對不到回空() {
    let run = RunInfo {
        head_repo_id: FORK_REPO_ID,
        head_repo_full_name: some("fork-user/sample-app"),
        head_repo_html_url: some(FORK_HTML_URL),
        ..pull_request_run([])
    };
    let open = [pull_request(7, OTHER_SHA, FORK)];

    assert!(resolve(&run, Some(&open), &[]).is_empty());
}

#[test]
fn fork的run可用來源repo相同的開啟中PR比對到() {
    let run = RunInfo { head_repo_id: FORK_REPO_ID, ..pull_request_run([]) };
    let open = [pull_request(8, SHA, FORK)];

    assert_eq!([8], *resolve(&run, Some(&open), &[]));
}

#[test]
fn 同sha但來源repo不同的PR不採用() {
    let open = [pull_request(8, SHA, FORK)];

    assert_eq!([5], *resolve(&pull_request_run([5]), Some(&open), &[]));
}

#[test]
fn 開啟中PR的來源repo缺值時不採用() {
    let open = [pull_request(8, SHA, None)];

    assert!(resolve(&pull_request_run([]), Some(&open), &[]).is_empty());
}

#[test]
fn 其他repo的開啟中PR不採用() {
    let open = [PullRequestInfo { repo_id: 999, ..pull_request(8, SHA, HERE) }];

    assert!(resolve(&pull_request_run([]), Some(&open), &[]).is_empty());
}

#[test]
fn 非pull_request事件不比對開啟中PR() {
    // §10.6 第 1 步只在 event 是 pull_request 時做；其餘步驟照常。
    let open = [pull_request(9, SHA, HERE)];
    let push = RunInfo { pull_request_numbers: vec![5], ..samples::run() };

    assert_eq!([5], *resolve(&push, Some(&open), &[]));
    assert!(resolve(&run_with_event("pull_request_target"), Some(&open), &[]).is_empty());
}

#[test]
fn PR追蹤停用時跳過比對() {
    assert_eq!([5], *resolve(&pull_request_run([5]), None, &[3]));
    assert_eq!([3], *resolve(&pull_request_run([]), None, &[3]));
}

#[test]
fn 同sha有多個開啟中PR時全部依編號排序() {
    let open = [pull_request(12, SHA, HERE), pull_request(9, SHA, HERE), pull_request(12, SHA, HERE)];

    assert_eq!([9, 12], *resolve(&pull_request_run([]), Some(&open), &[]));
}

#[test]
fn 重複與不合理的編號只留有效的一個() {
    assert_eq!([5, 6], *resolve(&pull_request_run([5, 0, 5, -1, 6]), None, &[]));
    assert_eq!([4], *resolve(&pull_request_run([]), None, &[4, 4, 0]));
    assert!(resolve(&pull_request_run([0]), None, &[-2]).is_empty());
}

#[test]
fn sha空白時不比對開啟中PR() {
    let run = RunInfo { head_sha: String::new(), ..pull_request_run([]) };
    let open = [pull_request(8, "", HERE)];

    assert!(resolve(&run, Some(&open), &[]).is_empty());
}
