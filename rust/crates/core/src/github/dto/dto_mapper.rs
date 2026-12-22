//! DTO → models（DtoMapper.cs）。spec §4.2 標明可為 null 的欄位缺值時照規則補（例如 run_attempt 缺值當 1）；
//! 其他用到的欄位缺值或格式不對時，這一筆回 `None`，由呼叫端決定略過這一筆或整份回應不採用。

use super::{JobDto, PullRequestDto, RateLimitDto, ReleaseDto, RepoDto, RunDto, SimpleUserDto, WorkflowDto};
use crate::github::RateLimitSnapshot;
use crate::is_blank;
use crate::models::{
    AccountInfo, JobInfo, PullRequestInfo, ReleaseInfo, RepoCategory, RepoInfo, RunInfo, WorkflowInfo,
};
use crate::time::DateTimeOffset;

/// run_attempt 從 1 開始，schema 非必填，缺值當 1（spec §4.2 E4）。
const FIRST_RUN_ATTEMPT: i32 = 1;

pub fn to_account(dto: &SimpleUserDto) -> Option<AccountInfo> {
    Some(AccountInfo { user_id: dto.id?, login: required(&dto.login)? })
}

pub fn to_repo(dto: Option<&RepoDto>) -> Option<RepoInfo> {
    let dto = dto?;
    let owner = dto.owner.as_ref()?;

    // pushed_at 可為 null（spec §4.2 E2）；格式不對也當成沒有。分類交給 repo_discovery::merge，這裡先填 Own。
    // permissions 是選填（第二階段 spec §4.1），不影響這一筆能不能用；push 另外由 to_can_push 取。
    Some(RepoInfo {
        id: dto.id?,
        full_name: dto.full_name.clone().filter(|name| is_repo_full_name(name))?,
        name: required(&dto.name)?,
        owner_id: owner.id?,
        owner_login: required(&owner.login)?,
        owner_type: required(&owner.r#type)?,
        is_private: dto.private?,
        is_fork: dto.fork?,
        is_archived: dto.archived?,
        is_disabled: dto.disabled?,
        default_branch: required(&dto.default_branch)?,
        html_url: required(&dto.html_url)?,
        pushed_at: optional_time(&dto.pushed_at),
        category: RepoCategory::Own,
    })
}

/// permissions.push；沒有 permissions 物件（或物件裡沒有 push）時是 `None`，代表不確定（第二階段 spec §4.1）。
pub fn to_can_push(dto: &RepoDto) -> Option<bool> {
    dto.permissions.as_ref()?.push
}

pub fn to_workflow(repo_id: i64, dto: Option<&WorkflowDto>) -> Option<WorkflowInfo> {
    let dto = dto?;
    Some(WorkflowInfo {
        repo_id,
        id: dto.id?,
        name: dto.name.clone()?,
        path: required(&dto.path)?,
        state: required(&dto.state)?,
        html_url: required(&dto.html_url)?,
    })
}

/// `repo_id`：查詢的 repo；run 的 `repo_id` 一律用它。
pub fn to_run(repo_id: i64, dto: Option<&RunDto>) -> Option<RunInfo> {
    let dto = dto?;
    let head_repository = dto.head_repository.as_ref()?;

    let mut pull_request_numbers = Vec::new();
    for number in dto.pull_requests.iter().flatten().flatten().filter_map(|pull_request| pull_request.number) {
        if !pull_request_numbers.contains(&number) {
            pull_request_numbers.push(number);
        }
    }

    Some(RunInfo {
        id: dto.id?,
        repo_id,
        workflow_id: dto.workflow_id?,
        workflow_name: dto.name.clone(),
        path: dto.path.clone()?,
        run_number: dto.run_number?,
        run_attempt: dto.run_attempt.unwrap_or(FIRST_RUN_ATTEMPT).max(FIRST_RUN_ATTEMPT),
        display_title: dto.display_title.clone()?,
        event: required(&dto.event)?,
        status: dto.status.clone(),
        conclusion: dto.conclusion.clone(),
        head_branch: dto.head_branch.clone(),
        head_sha: required(&dto.head_sha)?,
        head_repo_id: head_repository.id?,
        head_repo_full_name: head_repository.full_name.clone(),
        head_repo_html_url: head_repository.html_url.clone(),
        actor_id: dto.actor.as_ref().and_then(|actor| actor.id),
        actor_login: dto.actor.as_ref().and_then(|actor| actor.login.clone()),
        triggering_actor_login: dto.triggering_actor.as_ref().and_then(|actor| actor.login.clone()),
        pull_request_numbers,
        run_started_at: optional_time(&dto.run_started_at),
        created_at: optional_time(&dto.created_at)?,
        updated_at: optional_time(&dto.updated_at)?,
        html_url: required(&dto.html_url)?,
    })
}

pub fn to_pull_request(repo_id: i64, dto: Option<&PullRequestDto>) -> Option<PullRequestInfo> {
    let dto = dto?;
    let head = dto.head.as_ref()?;
    Some(PullRequestInfo {
        repo_id,
        number: dto.number?,
        head_repo_id: head.repo.as_ref().and_then(|repo| repo.id),
        head_repo_full_name: head.repo.as_ref().and_then(|repo| repo.full_name.clone()),
        head_ref: required(&head.r#ref)?,
        head_sha: required(&head.sha)?,
        html_url: required(&dto.html_url)?,
    })
}

pub fn to_job(dto: Option<&JobDto>) -> Option<JobInfo> {
    let dto = dto?;
    Some(JobInfo {
        id: dto.id?,
        name: dto.name.clone()?,
        status: required(&dto.status)?,
        conclusion: dto.conclusion.clone(),
        started_at: optional_time(&dto.started_at),
        completed_at: optional_time(&dto.completed_at),
        html_url: dto.html_url.clone(),
    })
}

/// 只讀 resources.core；伺服器時間取回應的 Date 標頭。
pub fn to_rate_limit(dto: &RateLimitDto, server_date: Option<DateTimeOffset>) -> Option<RateLimitSnapshot> {
    let core = dto.resources.as_ref()?.core.as_ref()?;
    Some(RateLimitSnapshot {
        limit: core.limit,
        remaining: core.remaining,
        used: core.used,
        reset_epoch: core.reset,
        resource: Some("core".to_owned()),
        server_date,
    })
}

/// 一定有值：200 就算檢查完成（需求），缺欄位不能變成 ParseError，由 update_check_rules 判斷。
pub fn to_release(dto: &ReleaseDto) -> ReleaseInfo {
    ReleaseInfo { tag_name: dto.tag_name.clone(), html_url: dto.html_url.clone() }
}

/// `owner/repo`：剛好一個斜線，兩邊都不是空白。
pub fn is_repo_full_name(full_name: &str) -> bool {
    full_name.split_once('/').is_some_and(|(owner, repo)| !is_blank(owner) && !is_blank(repo) && !repo.contains('/'))
}

/// UTC ISO 8601（spec §4.1：時間戳一律當 UTC ISO 8601 解析；沒有時區的寫法視為 UTC）。回傳的時差一律是 0。
/// 接受的寫法同 C# 版的兩個格式：`yyyy-MM-ddTHH:mm:ss`，加上選填的小數秒（最多 7 位）與選填的時區。
pub fn parse_time(text: &str) -> Option<DateTimeOffset> {
    const WHOLE_SECONDS: usize = "yyyy-MM-ddTHH:mm:ss".len();
    const MAX_FRACTION_DIGITS: usize = "FFFFFFF".len();

    let (whole, rest) = text.trim().split_at_checked(WHOLE_SECONDS)?;
    // DateTimeOffset::parse 也接受小寫的 t 與空白。
    if whole.as_bytes()["yyyy-MM-dd".len()] != b'T' {
        return None;
    }

    let (fraction, zone) = match rest.strip_prefix('.') {
        Some(rest) => rest.split_at(rest.bytes().take_while(u8::is_ascii_digit).count()),
        None => ("", rest),
    };
    if fraction.len() > MAX_FRACTION_DIGITS {
        return None;
    }

    DateTimeOffset::parse(&format!("{whole}.{fraction:0<1}{}", normalized_zone(zone)?)).map(DateTimeOffset::to_utc)
}

/// 沒有時區或 `Z`，或 `±hh:mm`（冒號可以省略，小時可以只有一位）。
fn normalized_zone(zone: &str) -> Option<String> {
    const MAX_HOUR_DIGITS: usize = "hh".len();

    if zone.is_empty() || zone == "Z" {
        return Some("+00:00".to_owned());
    }
    let digits = zone.strip_prefix(['+', '-'])?;
    let hour_digits = digits.bytes().take(MAX_HOUR_DIGITS).take_while(u8::is_ascii_digit).count();
    let (hours, rest) = digits.split_at(hour_digits);
    let minutes = rest.strip_prefix(':').unwrap_or(rest);
    let sign = &zone[..1];
    (hour_digits > 0 && minutes.len() == "mm".len()).then(|| format!("{sign}{hours:0>2}:{minutes}"))
}

fn optional_time(text: &Option<String>) -> Option<DateTimeOffset> {
    parse_time(text.as_deref()?)
}

/// 缺值或空白都不能用。
fn required(text: &Option<String>) -> Option<String> {
    text.as_ref().filter(|text| !is_blank(text)).cloned()
}
