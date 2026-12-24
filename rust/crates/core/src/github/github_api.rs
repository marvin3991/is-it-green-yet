//! spec §4.2 的 E1～E10，把 DTO 轉成 models；第二階段 spec §3.1 的寫入端點 E11～E14；以及檢查新版本的 E15（GitHubApi.cs）。
//!
//! 每種資料每次用相同的網址（參數固定、不用會重排的排序），ETag 才有效（spec §4.1）。
//! 304 時 `value` 是 `None`、`cache_entry` 是快取中原有的項目；呼叫端沿用本地資料。
//! 清單裡單筆缺必要欄位時只略過那一筆（spec §15）；repo 清單例外，整頁不採用（見 [`GitHubApi::get_repo_page`]）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::dto::{
    JobsPageDto, PullRequestDto, RateLimitDto, ReleaseDto, RepoDto, RunDto, RunsPageDto, SimpleUserDto,
    WorkflowsPageDto, dto_mapper,
};
use super::{ActionsWriter, ApiOutcome, ApiResult, GitHubClient, RateLimitSnapshot, RepoPage};
use crate::cancel::Cancel;
use crate::models::{AccountInfo, JobInfo, PullRequestInfo, ReleaseInfo, RepoInfo, RunInfo, WorkflowInfo};
use crate::uri::escape_data_string;
use crate::{BoxFuture, CoreError, Result, is_blank, tuning};

pub struct GitHubApi {
    client: Arc<GitHubClient>,
}

impl GitHubApi {
    pub fn new(client: Arc<GitHubClient>) -> Self {
        Self { client }
    }

    /// spec §4.2 E2 的四種網址：清單 A／B（完整，不帶 sort）、探測 A／B（sort=pushed，只抓第 1 頁）。
    pub fn repo_list_url(collaborator: bool, probe: bool) -> String {
        // 不送 type：和 affiliation 同時出現會回 422（spec §4.2 E2）。
        let affiliation = if collaborator { "collaborator" } else { "owner,organization_member" };
        let sort = if probe { "&sort=pushed" } else { "" };
        format!("/user/repos?affiliation={affiliation}{sort}&per_page={}", tuning::LIST_PAGE_SIZE)
    }

    pub async fn get_user(&self, token: Option<&str>, cancel: &Cancel) -> Result<ApiResult<AccountInfo>> {
        let result = self.client.get::<SimpleUserDto>(token, "/user", None, true, cancel).await?;
        Ok(map_single(result, dto_mapper::to_account))
    }

    /// 一頁 repo 清單；`category` 先填 Own，由 repo_discovery::merge 決定。
    ///
    /// 任何一筆缺必要欄位，整頁回 ParseError、不帶快取項：略過一筆會讓它被當成「從清單消失」，
    /// 連續兩輪就會被移出監看（spec §5.4 要求分頁中途失敗不算數）。
    pub async fn get_repo_page(&self, token: Option<&str>, url: &str, cancel: &Cancel) -> Result<ApiResult<RepoPage>> {
        let ids = |page: &Vec<Option<RepoDto>>| {
            map_repos(page).map(|page| page.repos.iter().map(|repo| repo.id).collect()).unwrap_or_default()
        };
        let result = self.client.get::<Vec<Option<RepoDto>>>(token, url, Some(&ids), true, cancel).await?;
        Ok(map_or_parse_error(result, |page| map_repos(page), "repo 清單有項目缺少必要欄位"))
    }

    pub async fn get_workflows(
        &self,
        token: Option<&str>,
        repo: &RepoInfo,
        cancel: &Cancel,
    ) -> Result<ApiResult<Vec<WorkflowInfo>>> {
        let url = format!("{}/actions/workflows?per_page={}", repo_path(repo)?, tuning::LIST_PAGE_SIZE);
        let map = |page: &WorkflowsPageDto| map_workflows(repo.id, page);
        let ids = |page: &WorkflowsPageDto| map(page).iter().map(|workflow| workflow.id).collect();
        let result = self.client.get(token, &url, Some(&ids), true, cancel).await?;
        Ok(map_list(result, map))
    }

    /// 主要輪詢：per_page=`RUNS_PAGE_SIZE`，不帶任何篩選。
    pub async fn get_runs(
        &self,
        token: Option<&str>,
        repo: &RepoInfo,
        cancel: &Cancel,
    ) -> Result<ApiResult<Vec<RunInfo>>> {
        let url = format!("{}/actions/runs?per_page={}", repo_path(repo)?, tuning::RUNS_PAGE_SIZE);
        self.get_runs_page(token, repo, &url, cancel).await
    }

    /// PR 分支補抓：head_sha 篩選。
    pub async fn get_runs_for_sha(
        &self,
        token: Option<&str>,
        repo: &RepoInfo,
        head_sha: &str,
        cancel: &Cancel,
    ) -> Result<ApiResult<Vec<RunInfo>>> {
        let url = format!(
            "{}/actions/runs?head_sha={}&per_page={}",
            repo_path(repo)?,
            escape_data_string(not_blank(head_sha, "head_sha 不可以是空白。")?),
            tuning::RUNS_PAGE_SIZE
        );
        self.get_runs_page(token, repo, &url, cancel).await
    }

    /// E5：某 workflow 在預設分支的 run，per_page=`SEED_PAGE_SIZE`。
    /// 分支名稱可能含 /、#、%、空白、中文，branch 參數一律用 [`escape_data_string`] 編碼（Review Focus 1）。
    pub async fn get_default_branch_runs(
        &self,
        token: Option<&str>,
        repo: &RepoInfo,
        workflow_id: i64,
        cancel: &Cancel,
    ) -> Result<ApiResult<Vec<RunInfo>>> {
        let url = format!(
            "{}/actions/workflows/{workflow_id}/runs?branch={}&per_page={}",
            repo_path(repo)?,
            escape_data_string(not_blank(&repo.default_branch, "預設分支不可以是空白。")?),
            tuning::SEED_PAGE_SIZE
        );
        self.get_runs_page(token, repo, &url, cancel).await
    }

    pub async fn get_run(
        &self,
        token: Option<&str>,
        repo: &RepoInfo,
        run_id: i64,
        cancel: &Cancel,
    ) -> Result<ApiResult<RunInfo>> {
        let url = format!("{}/actions/runs/{run_id}", repo_path(repo)?);
        let result = self.client.get::<RunDto>(token, &url, None, true, cancel).await?;
        Ok(map_single(result, |dto| dto_mapper::to_run(repo.id, Some(dto))))
    }

    pub async fn get_open_pull_requests(
        &self,
        token: Option<&str>,
        repo: &RepoInfo,
        cancel: &Cancel,
    ) -> Result<ApiResult<Vec<PullRequestInfo>>> {
        let url = format!("{}/pulls?state=open&per_page={}", repo_path(repo)?, tuning::LIST_PAGE_SIZE);
        let map = |page: &Vec<Option<PullRequestDto>>| map_pull_requests(repo.id, page);
        let ids = |page: &Vec<Option<PullRequestDto>>| map(page).iter().map(|pull| pull.number.into()).collect();
        let result = self.client.get(token, &url, Some(&ids), true, cancel).await?;
        Ok(map_list(result, map))
    }

    /// E8：filter=latest，跟著 Link 抓完所有頁（不帶 If-None-Match）。
    ///
    /// 任何一頁失敗就回傳那一頁的錯誤（不回部分結果）。Link 指回已抓過的頁時停止，避免無限迴圈；
    /// 兩頁之間 job 清單變動造成的重複項以 id 去重。回傳的結果不帶快取項。
    pub async fn get_jobs(
        &self,
        token: Option<&str>,
        repo: &RepoInfo,
        run_id: i64,
        cancel: &Cancel,
    ) -> Result<ApiResult<Vec<JobInfo>>> {
        let mut url = format!(
            "{}/actions/runs/{run_id}/jobs?filter=latest&per_page={}",
            repo_path(repo)?,
            tuning::LIST_PAGE_SIZE
        );
        let mut visited = HashSet::new();
        let mut jobs = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut deprecated = false;
        let mut moved_to = None;

        loop {
            let mut page = self.client.get::<JobsPageDto>(token, &url, None, false, cancel).await?;
            deprecated |= page.deprecated;
            page.deprecated = deprecated;
            moved_to = moved_to.or(page.moved_to.take());
            page.moved_to.clone_from(&moved_to);
            let entry = page.cache_entry.take();
            if page.outcome != ApiOutcome::Ok {
                return Ok(page.map(|_| Vec::new()));
            }

            let (current, next) = entry.map_or((None, None), |entry| (Some(entry.url), entry.next_url));
            visited.insert(current.unwrap_or(url));
            for job in page.value.iter().flat_map(map_jobs) {
                if seen_ids.insert(job.id) {
                    jobs.push(job);
                }
            }

            match next {
                Some(next) if visited.insert(next.clone()) => url = next,
                _ => return Ok(page.map(|_| jobs)),
            }
        }
    }

    /// E10：只讀 resources.core。要的是當下的數字，不帶 If-None-Match（304 拿不到內容）。
    pub async fn get_rate_limit(&self, token: Option<&str>, cancel: &Cancel) -> Result<ApiResult<RateLimitSnapshot>> {
        let result = self.client.get::<RateLimitDto>(token, "/rate_limit", None, false, cancel).await?;
        let server_date = result.rate_limit.as_ref().and_then(|snapshot| snapshot.server_date);
        Ok(map_single(result, |dto| dto_mapper::to_rate_limit(dto, server_date)))
    }

    /// E15：專案自己的最新 release，只用於檢查新版本。
    /// `conditional`：`false` 時不查快取、不帶 If-None-Match（見 update_check_rules::should_send_etag）。
    pub async fn get_latest_release(
        &self,
        token: Option<&str>,
        conditional: bool,
        cancel: &Cancel,
    ) -> Result<ApiResult<ReleaseInfo>> {
        let url = format!("{}/releases/latest", GitHubClient::repo_path(tuning::PROJECT_REPO_FULL_NAME)?);
        let result = self.client.get::<ReleaseDto>(token, &url, None, conditional, cancel).await?;
        Ok(map_single(result, |dto| Some(dto_mapper::to_release(dto))))
    }

    /// E9：失敗 job 的 log 尾端。
    pub async fn get_job_log_tail(
        &self,
        token: Option<&str>,
        repo: &RepoInfo,
        job_id: i64,
        tail_lines: i32,
        cancel: &Cancel,
    ) -> Result<(ApiResult<()>, Vec<String>)> {
        self.client.download_job_log_tail(token, &repo.full_name, job_id, tail_lines, cancel).await
    }

    async fn get_runs_page(
        &self,
        token: Option<&str>,
        repo: &RepoInfo,
        url: &str,
        cancel: &Cancel,
    ) -> Result<ApiResult<Vec<RunInfo>>> {
        let map = |page: &RunsPageDto| map_runs(repo.id, page);
        let ids = |page: &RunsPageDto| map(page).iter().map(|run| run.id).collect();
        let result = self.client.get(token, url, Some(&ids), true, cancel).await?;
        Ok(map_list(result, map))
    }

    /// `POST /repos/{owner}/{repo}/actions/runs/{run_id}/{action}`；結果原樣交回，分類與重送由引擎處理。
    fn post_run_action<'a>(
        &'a self,
        token: Option<&'a str>,
        repo: &'a RepoInfo,
        run_id: i64,
        action: &'static str,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ApiResult<()>>> {
        Box::pin(async move {
            let path = format!("{}/actions/runs/{run_id}/{action}", repo_path(repo)?);
            self.client.post(token, &path, cancel).await
        })
    }
}

impl ActionsWriter for GitHubApi {
    /// E11：重跑失敗的 job 與其下游 job。
    fn rerun_failed_jobs<'a>(
        &'a self,
        token: Option<&'a str>,
        repo: &'a RepoInfo,
        run_id: i64,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ApiResult<()>>> {
        self.post_run_action(token, repo, run_id, "rerun-failed-jobs", cancel)
    }

    /// E12：整個 run 重跑。
    fn rerun_all<'a>(
        &'a self,
        token: Option<&'a str>,
        repo: &'a RepoInfo,
        run_id: i64,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ApiResult<()>>> {
        self.post_run_action(token, repo, run_id, "rerun", cancel)
    }

    /// E13：取消。
    fn cancel_run<'a>(
        &'a self,
        token: Option<&'a str>,
        repo: &'a RepoInfo,
        run_id: i64,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ApiResult<()>>> {
        self.post_run_action(token, repo, run_id, "cancel", cancel)
    }

    /// E14：強制取消。
    fn force_cancel_run<'a>(
        &'a self,
        token: Option<&'a str>,
        repo: &'a RepoInfo,
        run_id: i64,
        cancel: &'a Cancel,
    ) -> BoxFuture<'a, Result<ApiResult<()>>> {
        self.post_run_action(token, repo, run_id, "force-cancel", cancel)
    }
}

fn repo_path(repo: &RepoInfo) -> Result<String> {
    GitHubClient::repo_path(&repo.full_name)
}

fn not_blank<'a>(text: &'a str, message: &str) -> Result<&'a str> {
    if is_blank(text) { Err(CoreError::Argument(message.to_owned())) } else { Ok(text) }
}

/// 任何一筆無效就回 `None`（整頁不採用）。
fn map_repos(page: &[Option<RepoDto>]) -> Option<RepoPage> {
    let mut repos = Vec::with_capacity(page.len());
    let mut can_push = HashMap::with_capacity(page.len());
    for dto in page {
        let repo = dto_mapper::to_repo(dto.as_ref())?;
        can_push.insert(repo.id, dto.as_ref().and_then(dto_mapper::to_can_push));
        repos.push(repo);
    }
    Some(RepoPage { repos, can_push })
}

fn map_workflows(repo_id: i64, page: &WorkflowsPageDto) -> Vec<WorkflowInfo> {
    page.workflows.iter().flatten().filter_map(|dto| dto_mapper::to_workflow(repo_id, dto.as_ref())).collect()
}

fn map_runs(repo_id: i64, page: &RunsPageDto) -> Vec<RunInfo> {
    page.workflow_runs.iter().flatten().filter_map(|dto| dto_mapper::to_run(repo_id, dto.as_ref())).collect()
}

fn map_pull_requests(repo_id: i64, page: &[Option<PullRequestDto>]) -> Vec<PullRequestInfo> {
    page.iter().filter_map(|dto| dto_mapper::to_pull_request(repo_id, dto.as_ref())).collect()
}

fn map_jobs(page: &JobsPageDto) -> impl Iterator<Item = JobInfo> + '_ {
    page.jobs.iter().flatten().filter_map(|dto| dto_mapper::to_job(dto.as_ref()))
}

/// 清單：Ok 時逐筆轉換（無效的略過），其他結果原樣傳回。
fn map_list<P, T>(result: ApiResult<P>, map: impl Fn(&P) -> Vec<T>) -> ApiResult<Vec<T>> {
    result.map(|page| map(&page))
}

/// 單一物件：Ok 但缺必要欄位時回 ParseError、不帶快取項（不更新 ETag）。
fn map_single<D, T>(result: ApiResult<D>, map: impl Fn(&D) -> Option<T>) -> ApiResult<T> {
    map_or_parse_error(result, map, "回應缺少必要欄位")
}

/// Ok 但 `map` 回 `None` 時改成 ParseError、不帶快取項；其他欄位（狀態碼、額度、標頭、限流資訊）原樣保留。
fn map_or_parse_error<D, T>(
    result: ApiResult<D>,
    map: impl Fn(&D) -> Option<T>,
    unusable_message: &str,
) -> ApiResult<T> {
    let mut mapped = result.and_then(|dto| map(&dto));
    if mapped.outcome == ApiOutcome::Ok && mapped.value.is_none() {
        mapped.outcome = ApiOutcome::ParseError;
        mapped.cache_entry = None;
        mapped.message = Some(unusable_message.to_owned());
    }
    mapped
}
