//! Discovery/RepoDiscoveryTests.cs。

use std::collections::HashMap;

use iigy_core::discovery::{
    DiscoveryOptions, ListingRoundResult, RepoClassification, SkipReason, WorkflowCounts, classify, evaluate_listing,
    merge, needs_collaborator_list, skip_reason_text,
};
use iigy_core::models::{RepoCategory, RepoInfo, RepoOverride};
use iigy_core::tuning;

use crate::tracking::samples::{days, mins, now, secs};

const MY_ID: i64 = 1001;
const ORG_ID: i64 = 2002;
const PARTNER_ID: i64 = 3003;

const DEFAULTS: DiscoveryOptions = DiscoveryOptions { include_forks: false, include_collaborators: false };
const HAS_WORKFLOWS: Option<WorkflowCounts> = Some(WorkflowCounts { total: 2, active: 2 });
const NO_WORKFLOWS: Option<WorkflowCounts> = Some(WorkflowCounts { total: 0, active: 0 });
const FORCED: RepoOverride = RepoOverride { muted: false, force_included: true };

/// 昨天有 push 的自己的 repo；各測試用 `..` 改需要的欄位。
fn repo(id: i64) -> RepoInfo {
    named(id, "octo-org/sample-app")
}

fn named(id: i64, full_name: &str) -> RepoInfo {
    let (owner, name) = full_name.split_once('/').expect("owner/name");
    RepoInfo {
        id,
        full_name: full_name.into(),
        name: name.into(),
        owner_id: ORG_ID,
        owner_login: owner.into(),
        owner_type: "Organization".into(),
        is_private: false,
        is_fork: false,
        is_archived: false,
        is_disabled: false,
        default_branch: "main".into(),
        html_url: format!("https://github.com/{full_name}"),
        pushed_at: Some(now() - days(1)),
        category: RepoCategory::Own,
    }
}

fn owned(id: i64, full_name: &str, owner_id: i64) -> RepoInfo {
    RepoInfo { owner_id, owner_type: "User".into(), ..named(id, full_name) }
}

fn collaborator(id: i64) -> RepoInfo {
    RepoInfo { category: RepoCategory::Collaborator, ..repo(id) }
}

/// 沒有 push 過的協作 fork：第 4～6 條都會命中。
fn dormant_collaborator_fork() -> RepoInfo {
    RepoInfo { is_fork: true, pushed_at: None, ..collaborator(1) }
}

fn classify_plain(repo: &RepoInfo, workflows: Option<WorkflowCounts>) -> RepoClassification {
    classify(repo, RepoOverride::NONE, DEFAULTS, None, workflows, now())
}

fn monitored(can_force_include: bool) -> RepoClassification {
    RepoClassification { repo_id: 1, monitored: true, reason: SkipReason::None, can_force_include }
}

fn assert_skipped(result: RepoClassification, reason: SkipReason, can_force_include: bool) {
    assert!(!result.monitored);
    assert_eq!(reason, result.reason);
    assert_eq!(can_force_include, result.can_force_include);
}

fn ids(repos: &[RepoInfo]) -> Vec<i64> {
    repos.iter().map(|repo| repo.id).collect()
}

fn no_missing() -> HashMap<i64, i32> {
    HashMap::new()
}

fn rename(id: i64, old: &str, new: &str) -> (i64, String, String) {
    (id, old.to_owned(), new.to_owned())
}

// ── merge（§5.1）──

#[test]
fn 自己的與組織的與協作的分類() {
    let own = owned(1, "sample-user/sample-app", MY_ID);
    let org = named(2, "octo-org/sample-app");
    let partner = owned(3, "octo-partner/sample-app", PARTNER_ID);
    let partner_fork = RepoInfo { is_fork: true, ..owned(4, "octo-partner/sample-app-fork", PARTNER_ID) };

    let merged = merge(MY_ID, &[own, org], Some(&[partner, partner_fork]));

    assert_eq!([1, 2, 3, 4], *ids(&merged));
    assert_eq!(RepoCategory::Own, merged[0].category);
    assert_eq!(RepoCategory::Organization, merged[1].category);
    assert_eq!(RepoCategory::Collaborator, merged[2].category);
    // fork 不是另一種類別：保留原本的類別，由 is_fork 交給第 4 條判斷。
    assert_eq!(RepoCategory::Collaborator, merged[3].category);
    assert!(merged[3].is_fork);
}

#[test]
fn 同時在A與B以A為準() {
    let in_a = owned(10, "sample-user/sample-app", MY_ID);
    let org_in_a = named(11, "octo-org/sample-app");
    // 清單 B 裡同一個 id 的資料（例如抓取時間不同而名稱不同）不採用。
    let same_in_b = RepoInfo { category: RepoCategory::Collaborator, ..owned(10, "sample-user/sample-app-old", MY_ID) };
    let org_in_b = collaborator(11);

    let merged = merge(MY_ID, &[in_a, org_in_a], Some(&[same_in_b, org_in_b]));

    assert_eq!(2, merged.len());
    assert_eq!(RepoCategory::Own, merged[0].category);
    assert_eq!("sample-user/sample-app", merged[0].full_name);
    assert_eq!(RepoCategory::Organization, merged[1].category);
}

#[test]
fn 清單B為null時只用清單A() {
    let merged = merge(MY_ID, &[owned(1, "octo-org/sample-app", MY_ID), repo(2)], None);

    let categories: Vec<_> = merged.iter().map(|repo| repo.category).collect();
    assert_eq!([RepoCategory::Own, RepoCategory::Organization], *categories);
}

#[test]
fn 分頁間重複出現的id只留第一筆() {
    // 分頁途中 repo 排序變動時，同一個 repo 可能出現在兩頁。
    let partner = owned(6, "octo-org/sample-app", PARTNER_ID);

    let merged = merge(MY_ID, &[repo(5), repo(5)], Some(&[partner.clone(), partner]));

    assert_eq!([5, 6], *ids(&merged));
}

#[test]
fn 兩個清單都是空的回空清單() {
    assert!(merge(MY_ID, &[], Some(&[])).is_empty());
    assert!(merge(MY_ID, &[], None).is_empty());
}

// ── classify（§5.2，依序判斷，命中第一個就停）──

#[test]
fn 第1條手動靜音優先於所有規則() {
    let repo = RepoInfo { is_archived: true, is_disabled: true, ..dormant_collaborator_fork() };
    let muted = RepoOverride { muted: true, force_included: true };

    let result = classify(&repo, muted, DEFAULTS, None, NO_WORKFLOWS, now());

    assert_skipped(result, SkipReason::Muted, false);
}

#[test]
fn 第2條封存優先於停用與之後的規則() {
    let repo = RepoInfo { is_archived: true, is_disabled: true, ..dormant_collaborator_fork() };

    assert_skipped(classify_plain(&repo, NO_WORKFLOWS), SkipReason::Archived, false);
}

#[test]
fn 第3條停用優先於fork與之後的規則() {
    let repo = RepoInfo { is_disabled: true, ..dormant_collaborator_fork() };

    assert_skipped(classify_plain(&repo, NO_WORKFLOWS), SkipReason::Disabled, false);
}

#[test]
fn 第4條fork在設定未開啟時略過且可強制納入() {
    let repo = dormant_collaborator_fork();

    assert_skipped(classify_plain(&repo, NO_WORKFLOWS), SkipReason::Fork, true);

    // 設定開啟後不再命中第 4 條，往下判斷到第 5 條。
    let options = DiscoveryOptions { include_forks: true, ..DEFAULTS };
    let included = classify(&repo, RepoOverride::NONE, options, None, NO_WORKFLOWS, now());
    assert_skipped(included, SkipReason::Collaborator, true);
}

#[test]
fn 第5條協作repo在設定未開啟時略過且可強制納入() {
    let repo = RepoInfo { pushed_at: None, ..collaborator(1) };

    assert_skipped(classify_plain(&repo, NO_WORKFLOWS), SkipReason::Collaborator, true);

    let options = DiscoveryOptions { include_collaborators: true, ..DEFAULTS };
    let included = classify(&repo, RepoOverride::NONE, options, None, NO_WORKFLOWS, now());
    assert_skipped(included, SkipReason::Stale, true);
}

#[test]
fn 第6條超過90天沒有活動略過且可強制納入() {
    let repo = RepoInfo { pushed_at: Some(now() - days(91)), ..repo(1) };

    let result = classify(&repo, RepoOverride::NONE, DEFAULTS, Some(now() - days(120)), NO_WORKFLOWS, now());

    assert_skipped(result, SkipReason::Stale, true);
}

#[test]
fn 第7條沒有workflow略過且不可強制納入() {
    // 總數為 0 時先命中第 7 條，不會落到第 8 條。
    assert_skipped(classify_plain(&repo(1), NO_WORKFLOWS), SkipReason::NoWorkflows, false);
}

#[test]
fn 第8條workflow全部停用略過且不可強制納入() {
    let result = classify_plain(&repo(1), Some(WorkflowCounts { total: 3, active: 0 }));

    assert_skipped(result, SkipReason::AllWorkflowsDisabled, false);
}

#[test]
fn 都沒命中就監看() {
    let repo = RepoInfo { pushed_at: Some(now() - days(3)), ..repo(1) };

    let result = classify_plain(&repo, Some(WorkflowCounts { total: 3, active: 1 }));

    assert_eq!(monitored(false), result);
}

#[test]
fn stale但90天內有run就監看() {
    let repo = RepoInfo { pushed_at: Some(now() - days(200)), ..repo(1) };

    let result = classify(&repo, RepoOverride::NONE, DEFAULTS, Some(now() - days(30)), HAS_WORKFLOWS, now());

    assert!(result.monitored);
    assert_eq!(SkipReason::None, result.reason);
}

#[test]
fn pushed_at為null且沒有本地run算stale() {
    let repo = RepoInfo { pushed_at: None, ..repo(1) };

    assert_skipped(classify_plain(&repo, HAS_WORKFLOWS), SkipReason::Stale, true);
}

#[test]
fn 剛好90天不算超過() {
    let limit = now() - days(tuning::STALE_REPO_DAYS);
    let exactly = RepoInfo { pushed_at: Some(limit), ..repo(1) };
    let just_over = RepoInfo { pushed_at: Some(limit - secs(1)), ..repo(1) };

    assert!(classify_plain(&exactly, HAS_WORKFLOWS).monitored);
    assert_eq!(SkipReason::Stale, classify_plain(&just_over, HAS_WORKFLOWS).reason);

    // 本地 run 剛好 90 天前也算「90 天內有紀錄」。
    assert!(classify(&just_over, RepoOverride::NONE, DEFAULTS, Some(limit), HAS_WORKFLOWS, now()).monitored);
}

#[test]
fn 未來的時間戳不算stale() {
    // GitHub 時間比本機快（時鐘誤差）時，pushed_at 或 run 時間可能在未來。
    let future = Some(now() + mins(5));
    let future_push = RepoInfo { pushed_at: future, ..repo(1) };
    let never_pushed = RepoInfo { pushed_at: None, ..repo(2) };

    assert!(classify_plain(&future_push, HAS_WORKFLOWS).monitored);
    assert!(classify(&never_pushed, RepoOverride::NONE, DEFAULTS, future, HAS_WORKFLOWS, now()).monitored);
}

#[test]
fn 強制納入救回stale() {
    let repo = RepoInfo { pushed_at: Some(now() - days(365)), ..repo(1) };

    // 監看中；can_force_include 仍為 true，管理頁才能取消強制納入。
    assert_eq!(monitored(true), classify(&repo, FORCED, DEFAULTS, None, HAS_WORKFLOWS, now()));
}

#[test]
fn 強制納入同時救回fork與協作與stale() {
    let result = classify(&dormant_collaborator_fork(), FORCED, DEFAULTS, None, HAS_WORKFLOWS, now());

    assert_eq!(monitored(true), result);
}

#[test]
fn 封存不可強制納入() {
    let archived = RepoInfo { is_archived: true, ..repo(1) };
    let disabled = RepoInfo { is_disabled: true, ..repo(2) };
    let forced = |repo| classify(repo, FORCED, DEFAULTS, None, HAS_WORKFLOWS, now());

    assert_skipped(forced(&archived), SkipReason::Archived, false);
    assert_skipped(forced(&disabled), SkipReason::Disabled, false);
}

#[test]
fn 強制納入救不回沒有workflow() {
    let fork_without_workflows = RepoInfo { is_fork: true, ..repo(1) };
    let forced = |workflows| classify(&fork_without_workflows, FORCED, DEFAULTS, None, workflows, now());

    assert_skipped(forced(NO_WORKFLOWS), SkipReason::NoWorkflows, false);
    let all_disabled = forced(Some(WorkflowCounts { total: 2, active: 0 }));
    assert_skipped(all_disabled, SkipReason::AllWorkflowsDisabled, false);
}

#[test]
fn 還沒查過workflow時第7與第8條不判定() {
    let result = classify_plain(&repo(1), None);

    assert!(result.monitored);
    assert_eq!(SkipReason::None, result.reason);
}

#[test]
fn 設定開啟後fork與協作直接監看() {
    let options = DiscoveryOptions { include_forks: true, include_collaborators: true };
    let repo = RepoInfo { is_fork: true, ..collaborator(1) };

    assert_eq!(monitored(false), classify(&repo, RepoOverride::NONE, options, None, HAS_WORKFLOWS, now()));
}

// ── needs_collaborator_list（§5.1）──

#[test]
fn 有強制納入的協作repo時要抓清單B() {
    let own = owned(1, "octo-org/sample-app", MY_ID);
    let [not_forced, forced] = [collaborator(2), collaborator(3)];
    let own_forced = (&own, FORCED);
    let collaborator_not_forced = (&not_forced, RepoOverride::NONE);
    let collaborator_forced = (&forced, FORCED);

    assert!(!needs_collaborator_list(DEFAULTS, [own_forced, collaborator_not_forced]));
    assert!(needs_collaborator_list(DEFAULTS, [own_forced, collaborator_not_forced, collaborator_forced]));
}

#[test]
fn 設定開啟時要抓清單B() {
    assert!(needs_collaborator_list(DiscoveryOptions { include_collaborators: true, ..DEFAULTS }, []));
    // 「包含 fork」與清單 B 無關。
    assert!(!needs_collaborator_list(DiscoveryOptions { include_forks: true, ..DEFAULTS }, []));
}

// ── evaluate_listing（§5.4）──

#[test]
fn 分頁未完成不算消失() {
    // 150 個 repo 分兩頁（每頁 100）。第 2 頁失敗，或第 2 頁回 304 卻沒有 Link 而無法確定抓完，
    // 這一輪都不完整：不得累計消失、不得移除，即使某些 repo 上一輪已經不見過一次。
    let known: Vec<RepoInfo> = (1..=150).map(|id| named(id, &format!("octo-org/sample-app-{id}"))).collect();
    let first_page = &known[..tuning::LIST_PAGE_SIZE as usize];
    let previous_missing = HashMap::from([(120, 1), (5, 1)]);

    let result = evaluate_listing(&known, first_page, false, &previous_missing);

    assert!(result.remove_ids.is_empty());
    assert!(result.renames.is_empty());
    // repo 120 不在已抓到的頁裡：維持 1，不累計。repo 5 在第 1 頁出現，確定還在，歸零。
    assert_eq!(HashMap::from([(120, 1)]), result.missing_rounds);

    // 下一輪完整（第 2 頁照存下的 next 抓到，304 的頁用快取內容）時，全部都在，沒有人被移除。
    let complete = evaluate_listing(&known, &known, true, &result.missing_rounds);
    assert!(complete.remove_ids.is_empty());
    assert!(complete.missing_rounds.is_empty());
}

#[test]
fn 連續兩輪不見才移除() {
    let known = [named(1, "octo-org/sample-app"), named(2, "octo-org/sample-app-2"), named(3, "octo-org/sample-app-3")];
    let listed = &known[..2];

    let round1 = evaluate_listing(&known, listed, true, &no_missing());
    assert!(round1.remove_ids.is_empty());
    assert_eq!(HashMap::from([(3, 1)]), round1.missing_rounds);

    let round2 = evaluate_listing(&known, listed, true, &round1.missing_rounds);
    assert_eq!([3], *round2.remove_ids);
    assert_eq!(HashMap::from([(3, tuning::REMOVAL_CONFIRM_ROUNDS)]), round2.missing_rounds);
}

#[test]
fn 只有一輪不見之後又出現就重新計算() {
    let known = [named(1, "octo-org/sample-app"), named(2, "octo-org/sample-app-2")];

    let round1 = evaluate_listing(&known, &known[..1], true, &no_missing());
    let round2 = evaluate_listing(&known, &known, true, &round1.missing_rounds);
    let round3 = evaluate_listing(&known, &known[..1], true, &round2.missing_rounds);

    assert!(round2.missing_rounds.is_empty());
    assert!(round3.remove_ids.is_empty());
    assert_eq!(HashMap::from([(2, 1)]), round3.missing_rounds);
}

#[test]
fn 不完整的一輪不打斷也不累計連續不見() {
    let known = [named(1, "octo-org/sample-app"), named(2, "octo-org/sample-app-2")];

    let round1 = evaluate_listing(&known, &known[..1], true, &no_missing());
    let partial = evaluate_listing(&known, &[], false, &round1.missing_rounds);
    let round2 = evaluate_listing(&known, &known[..1], true, &partial.missing_rounds);

    assert_eq!(HashMap::from([(2, 1)]), partial.missing_rounds);
    assert!(partial.remove_ids.is_empty());
    assert_eq!([2], *round2.remove_ids);
}

#[test]
fn 同id改名回報() {
    let known = [named(7, "octo-org/sample-app"), named(8, "octo-org/sample-app-2")];
    let listed = [named(7, "octo-org/sample-app-renamed"), named(8, "octo-org/Sample-App-2")];

    let result = evaluate_listing(&known, &listed, true, &no_missing());

    // 只改大小寫也算改名（網址與顯示都要跟著換）。
    assert_eq!(
        [
            rename(7, "octo-org/sample-app", "octo-org/sample-app-renamed"),
            rename(8, "octo-org/sample-app-2", "octo-org/Sample-App-2"),
        ],
        *result.renames
    );
    assert!(result.missing_rounds.is_empty());
    assert!(result.remove_ids.is_empty());
}

#[test]
fn 不完整的一輪也回報看到的改名() {
    let known = [named(7, "octo-org/sample-app"), named(8, "octo-org/sample-app-2")];

    let result = evaluate_listing(&known, &[named(7, "octo-org/sample-app-renamed")], false, &no_missing());

    assert_eq!([rename(7, "octo-org/sample-app", "octo-org/sample-app-renamed")], *result.renames);
    assert!(result.missing_rounds.is_empty());
}

#[test]
fn 已經不認得的repo的舊紀錄會清掉() {
    let known = [repo(1)];
    let previous_missing = HashMap::from([(999, 1)]);

    let complete = evaluate_listing(&known, &known, true, &previous_missing);
    let partial = evaluate_listing(&known, &[], false, &previous_missing);

    assert!(complete.missing_rounds.is_empty());
    assert!(partial.missing_rounds.is_empty());
    assert!(complete.remove_ids.is_empty());
}

#[test]
fn 新出現的repo不在這裡處理() {
    // 清單裡有、本地還沒有的 repo 由 merge 與 classify 處理，這裡只看已知的 repo。
    let result = evaluate_listing(&[repo(1)], &[repo(1), named(2, "octo-org/sample-app-2")], true, &no_missing());

    assert_eq!(ListingRoundResult::default(), result);
}

#[test]
fn 空的已知清單回空結果() {
    assert_eq!(ListingRoundResult::default(), evaluate_listing(&[], &[], true, &no_missing()));
}

#[test]
fn 已知清單有重複id時只算一次() {
    let result = evaluate_listing(&[repo(1), repo(1)], &[], true, &no_missing());

    assert_eq!(HashMap::from([(1, 1)]), result.missing_rounds);
}

// ── skip_reason_text ──

#[test]
fn 略過原因文字照spec() {
    for (reason, expected) in [
        (SkipReason::Muted, "已靜音"),
        (SkipReason::Archived, "已封存"),
        (SkipReason::Disabled, "已停用"),
        (SkipReason::Fork, "fork"),
        (SkipReason::Collaborator, "協作 repo"),
        (SkipReason::Stale, "超過 90 天沒有活動"),
        (SkipReason::NoWorkflows, "沒有 workflow（或 Actions 已停用，無法分辨）"),
        (SkipReason::AllWorkflowsDisabled, "workflow 都已停用"),
        (SkipReason::None, ""),
    ] {
        assert_eq!(expected, skip_reason_text(reason));
    }
}
