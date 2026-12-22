//! repo 分類、略過規則、消失與改名判定（Discovery/RepoDiscovery.cs；spec §5）。純函式。

use std::collections::{HashMap, HashSet};

use super::{DiscoveryOptions, RepoClassification, SkipReason, WorkflowCounts};
use crate::localization::{self, AppLanguage};
use crate::models::{RepoCategory, RepoInfo, RepoOverride};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tuning;

/// - `missing_rounds`：更新後每個 repo 連續不見的輪數（不見的才列）。
/// - `renames`：(id, 舊名稱, 新名稱)。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListingRoundResult {
    pub missing_rounds: HashMap<i64, i32>,
    pub remove_ids: Vec<i64>,
    pub renames: Vec<(i64, String, String)>,
}

/// 清單 A 的 owner.id 等於我 → `Own`，否則 `Organization`；只在清單 B → `Collaborator`；兩邊都有以 A 為準。
///
/// fork 不是另一種類別，保留 is_fork 交給 [`classify`] 的第 4 條。分頁途中排序變動時同一個 repo 可能出現兩次，只留第一筆。
pub fn merge(my_user_id: i64, list_a: &[RepoInfo], list_b: Option<&[RepoInfo]>) -> Vec<RepoInfo> {
    let mut seen = HashSet::new();
    let mut merged = Vec::with_capacity(list_a.len() + list_b.map_or(0, <[_]>::len));
    for repo in list_a {
        if seen.insert(repo.id) {
            let category = if repo.owner_id == my_user_id { RepoCategory::Own } else { RepoCategory::Organization };
            merged.push(RepoInfo { category, ..repo.clone() });
        }
    }

    for repo in list_b.unwrap_or_default() {
        // 已經在清單 A 的不採用清單 B 的資料。
        if seen.insert(repo.id) {
            merged.push(RepoInfo { category: RepoCategory::Collaborator, ..repo.clone() });
        }
    }

    merged
}

/// - `latest_local_run_at`：本地紀錄中這個 repo 最新一筆 run 的 created_at；沒有紀錄是 `None`。
/// - `workflows`：`None` 代表還沒查過 workflow 清單，第 7、8 條暫不判定。
pub fn classify(
    repo: &RepoInfo,
    repo_override: RepoOverride,
    options: DiscoveryOptions,
    latest_local_run_at: Option<DateTimeOffset>,
    workflows: Option<WorkflowCounts>,
    now: DateTimeOffset,
) -> RepoClassification {
    let skipped = |reason, can_force_include| RepoClassification {
        repo_id: repo.id,
        monitored: false,
        reason,
        can_force_include,
    };

    // 第 1～3 條：強制納入救不回來（靜音只要取消靜音即可）。
    if repo_override.muted {
        return skipped(SkipReason::Muted, false);
    }
    if repo.is_archived {
        return skipped(SkipReason::Archived, false);
    }
    if repo.is_disabled {
        return skipped(SkipReason::Disabled, false);
    }

    // 第 4～6 條：強制納入時整組跳過，繼續判斷第 7、8 條。
    let forcible = forcible_reason(repo, options, latest_local_run_at, now);
    if forcible != SkipReason::None && !repo_override.force_included {
        return skipped(forcible, true);
    }

    // 第 7、8 條：還沒查過 workflow 清單時不判定；強制納入救不回來（Q30）。
    if let Some(workflows) = workflows {
        if workflows.total <= 0 {
            return skipped(SkipReason::NoWorkflows, false);
        }
        if workflows.active <= 0 {
            return skipped(SkipReason::AllWorkflowsDisabled, false);
        }
    }

    RepoClassification {
        repo_id: repo.id,
        monitored: true,
        reason: SkipReason::None,
        can_force_include: forcible != SkipReason::None,
    }
}

/// 設定開啟，或有任何被強制納入的協作 repo，就要抓清單 B 與探測 B。
pub fn needs_collaborator_list<'a>(
    options: DiscoveryOptions,
    known: impl IntoIterator<Item = (&'a RepoInfo, RepoOverride)>,
) -> bool {
    options.include_collaborators
        || known
            .into_iter()
            .any(|(repo, repo_override)| repo.category == RepoCategory::Collaborator && repo_override.force_included)
}

/// `round_complete`：這一輪所有分頁都成功；`false` 時不計消失。
///
/// 只看 `known_repos`：清單裡新出現的 repo 由 [`merge`] 與 [`classify`] 處理，`previous_missing` 裡已經不認得的 id 直接丟掉。
/// 在清單裡看得到的 repo 一定還在，不論這一輪完不完整都歸零；同一個 id 的 full_name 不同就回報改名（大小寫不同也算）。
/// 看不到的 repo 只有完整的一輪才累計；連續 `REMOVAL_CONFIRM_ROUNDS` 輪都不見才列入 `remove_ids`（spec §5.4、Q29）。
pub fn evaluate_listing(
    known_repos: &[RepoInfo],
    listed: &[RepoInfo],
    round_complete: bool,
    previous_missing: &HashMap<i64, i32>,
) -> ListingRoundResult {
    let mut listed_by_id: HashMap<i64, &RepoInfo> = HashMap::new();
    for repo in listed {
        listed_by_id.entry(repo.id).or_insert(repo);
    }

    let mut result = ListingRoundResult::default();
    let mut evaluated = HashSet::new();
    for repo in known_repos {
        if !evaluated.insert(repo.id) {
            continue;
        }

        if let Some(current) = listed_by_id.get(&repo.id) {
            if repo.full_name != current.full_name {
                result.renames.push((repo.id, repo.full_name.clone(), current.full_name.clone()));
            }
            continue;
        }

        let previous = previous_missing.get(&repo.id).map_or(0, |rounds| (*rounds).max(0));
        if !round_complete {
            // 分頁中途失敗、或無法確定抓完：這一輪不算數，維持原本的輪數。
            if previous > 0 {
                result.missing_rounds.insert(repo.id, previous);
            }
            continue;
        }

        // 到門檻就一定移除，輪數停在門檻，不會溢位。
        let updated = previous.min(tuning::REMOVAL_CONFIRM_ROUNDS - 1) + 1;
        result.missing_rounds.insert(repo.id, updated);
        if updated >= tuning::REMOVAL_CONFIRM_ROUNDS {
            result.remove_ids.push(repo.id);
        }
    }

    result
}

/// repo 管理頁「原因」欄的文字（spec §5.2，不含「略過：」前綴）；監看中回空字串。用共用的目前語言（[`localization::current`]）。
pub fn skip_reason_text(reason: SkipReason) -> String {
    skip_reason_text_in(reason, localization::current())
}

pub fn skip_reason_text_in(reason: SkipReason, language: AppLanguage) -> String {
    let text = localization::of(language);
    match reason {
        SkipReason::None => "",
        SkipReason::Muted => text.skip_muted,
        SkipReason::Archived => text.skip_archived,
        SkipReason::Disabled => text.skip_disabled,
        SkipReason::Fork => text.skip_fork,
        SkipReason::Collaborator => text.skip_collaborator,
        SkipReason::Stale => return localization::format(text.skip_stale, &[&tuning::STALE_REPO_DAYS.to_string()]),
        // Actions 被停用時可能也落在這一條，分不出來（spec §5.2 第 7 條說明）。
        SkipReason::NoWorkflows => text.skip_no_workflows,
        SkipReason::AllWorkflowsDisabled => text.skip_all_workflows_disabled,
    }
    .to_owned()
}

/// 第 4～6 條中第一個命中的（不看強制納入）；都沒命中回 `SkipReason::None`。
fn forcible_reason(
    repo: &RepoInfo,
    options: DiscoveryOptions,
    latest_local_run_at: Option<DateTimeOffset>,
    now: DateTimeOffset,
) -> SkipReason {
    if repo.is_fork && !options.include_forks {
        return SkipReason::Fork;
    }
    if repo.category == RepoCategory::Collaborator && !options.include_collaborators {
        return SkipReason::Collaborator;
    }

    // 第 6 條：pushed_at 超過 90 天（或沒有值），而且本地沒有 90 天內的 run 紀錄。
    let limit = TimeSpan::from_days(tuning::STALE_REPO_DAYS);
    if !is_within(repo.pushed_at, now, limit) && !is_within(latest_local_run_at, now, limit) {
        return SkipReason::Stale;
    }

    SkipReason::None
}

/// `None` 視為沒有；剛好在期限上算期限內；未來的時間（時鐘誤差）也算期限內。
fn is_within(at: Option<DateTimeOffset>, now: DateTimeOffset, limit: TimeSpan) -> bool {
    at.is_some_and(|at| now - at <= limit)
}
