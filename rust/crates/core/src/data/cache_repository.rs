//! cache.db 的所有存取（CacheRepository.cs；spec §14.3）。時間一律存 UTC ISO 8601。
//! 會寫入快取項的方法都在同一個交易裡寫資料與 ETag，確保「有 ETag 就有對應的資料」。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use rusqlite::{Connection, Params, Row, Statement, named_params};
use serde::Serialize;

use super::sqlite::{
    self, PooledConnection, boolean, double, int32, int32_or_null, int64, int64_or_null, text, text_or_null,
};
use super::{PendingRerun, RepoPermissionsUpdate, RepoState, StatusSnapshotRow, require_path, require_text};
use crate::github::{HttpCacheEntry, HttpCacheStore};
use crate::models::{
    AccountInfo, PullRequestInfo, RepoCategory, RepoInfo, RepoOverride, RunAttemptRecord, RunInfo, WorkflowInfo,
};
use crate::notifications::{NotificationKind, NotifiedStore};
use crate::time::{DateTimeOffset, TimeProvider, TimeSpan};
use crate::tracking::category_of;
use crate::{CoreError, Result, tuning};

const REPO_COLUMNS: &str = "
    repo_id, full_name, name, owner_id, owner_login, owner_type, category,
    is_fork, is_archived, is_disabled, is_private, default_branch, html_url, pushed_at";

const RUN_COLUMNS: &str = "
    run_id, repo_id, workflow_id, workflow_name, path, run_number, run_attempt, display_title, event,
    status, conclusion, head_branch, head_sha, head_repo_id, head_repo_full_name, head_repo_html_url,
    actor_id, actor_login, triggering_actor_login, pr_numbers, run_started_at, created_at, updated_at, html_url";

/// 每個方法各拿一條連線（連線池），可以從不同的執行緒同時呼叫。
pub struct CacheRepository {
    database_path: PathBuf,
    /// 只用來填 updated_at、fetched_at、completed_observed_at 等「寫入當下」的時間。
    time: Arc<dyn TimeProvider>,
}

impl CacheRepository {
    /// 不開檔，也不檢查檔案在不在：第一次讀寫時才開。路徑是空白時，每個方法都回 [`CoreError::Argument`]。
    pub fn new(database_path: impl Into<PathBuf>, time: Arc<dyn TimeProvider>) -> Self {
        Self { database_path: database_path.into(), time }
    }

    // ── 帳號 ──────────────────────────────────────────────────────────

    pub fn get_account(&self) -> Result<Option<AccountInfo>> {
        let accounts = read_all(&*self.open()?, "SELECT user_id, login FROM account WHERE id = 1;", [], |row| {
            Ok(AccountInfo { user_id: int64(row, "user_id")?, login: text(row, "login")? })
        })?;
        Ok(accounts.into_iter().next())
    }

    /// account 表只有一列（spec §14.3：主鍵 id = 1）。
    pub fn save_account(&self, account: &AccountInfo) -> Result<()> {
        self.open()?.execute(
            "INSERT INTO account (id, user_id, login, updated_at) VALUES (1, $userId, $login, $now)
             ON CONFLICT(id) DO UPDATE SET
                 user_id = excluded.user_id, login = excluded.login, updated_at = excluded.updated_at;",
            named_params! {"$userId": account.user_id, "$login": account.login, "$now": self.now_text()},
        )?;
        Ok(())
    }

    // ── repo ──────────────────────────────────────────────────────────

    pub fn get_repos(&self) -> Result<Vec<RepoInfo>> {
        let sql = format!("SELECT {REPO_COLUMNS} FROM repos ORDER BY full_name COLLATE NOCASE, repo_id;");
        read_all(&*self.open()?, &sql, [], read_repo)
    }

    /// 只新增或更新 API 欄位，不動監看狀態（[`RepoState`]），也不刪除清單外的 repo：
    /// 探測只看第 1 頁，repo 消失要連續兩輪才算（spec §5.4），刪除由 [`Self::delete_repo`] 負責。
    ///
    /// `permissions` 在同一個交易寫入 repo_permissions（第二階段 spec §4.1）：值是 `None` 的 repo 不確定，不寫、也不蓋掉之前的值；
    /// 有值的 UPSERT。整個是 `None` 時不動權限（例如還不知道帳號）。
    pub fn upsert_repos(
        &self,
        repos: &[RepoInfo],
        cache_entries: &[HttpCacheEntry],
        permissions: Option<&RepoPermissionsUpdate>,
    ) -> Result<()> {
        let now = self.now_text();
        let mut connection = self.open()?;
        let transaction = connection.begin()?;

        // 權限先寫：後面任何一筆 repo 失敗，權限連同 repo 與快取項一起回復。
        if let Some(permissions) = permissions {
            write_permissions(&transaction, permissions, &now)?;
        }

        for_each(&transaction, UPSERT_REPO, repos, |statement, repo| {
            statement.execute(named_params! {
                "$repoId": repo.id,
                "$fullName": repo.full_name,
                "$name": repo.name,
                "$ownerId": repo.owner_id,
                "$ownerLogin": repo.owner_login,
                "$ownerType": repo.owner_type,
                "$category": category_name(repo.category),
                "$isFork": repo.is_fork,
                "$isArchived": repo.is_archived,
                "$isDisabled": repo.is_disabled,
                "$isPrivate": repo.is_private,
                "$defaultBranch": repo.default_branch,
                "$htmlUrl": repo.html_url,
                "$pushedAt": time_or_null(repo.pushed_at),
            })?;
            Ok(())
        })?;

        for entry in cache_entries {
            write_cache(&transaction, entry, &now)?;
        }

        Ok(transaction.commit()?)
    }

    /// 連同 runs、attempts、workflows、PR、耗時樣本、PR 補抓紀錄、該 repo 網址的快取，
    /// 以及所有帳號在這個 repo 的寫入權限、這個 repo 的待確認重跑（計畫的差異表第 3 列：留著只會變成孤兒資料）一起刪除。
    ///
    /// 靜音與強制納入、完成時通知我的標記、notified 不在上述清單裡，保留不動；
    /// notified 由 [`Self::cleanup`] 在 run 不存在後清掉。
    pub fn delete_repo(&self, repo_id: i64) -> Result<()> {
        let mut connection = self.open()?;
        let transaction = connection.begin()?;

        let names = read_all(
            &transaction,
            "SELECT full_name FROM repos WHERE repo_id = $repoId;",
            named_params! {"$repoId": repo_id},
            |row| text_or_null(row, "full_name"),
        )?;
        let full_name = names.into_iter().next().flatten();

        for sql in [
            "DELETE FROM run_attempts WHERE run_id IN (SELECT run_id FROM runs WHERE repo_id = $repoId);",
            "DELETE FROM runs WHERE repo_id = $repoId;",
            "DELETE FROM workflows WHERE repo_id = $repoId;",
            "DELETE FROM pull_requests WHERE repo_id = $repoId;",
            "DELETE FROM duration_samples WHERE repo_id = $repoId;",
            "DELETE FROM pr_seed WHERE repo_id = $repoId;",
            "DELETE FROM repo_permissions WHERE repo_id = $repoId;",
            "DELETE FROM pending_reruns WHERE repo_id = $repoId;",
            "DELETE FROM repos WHERE repo_id = $repoId;",
        ] {
            transaction.execute(sql, named_params! {"$repoId": repo_id})?;
        }

        // 以 repo id 為路徑的網址不必查表；不在 repos 表裡就不知道名稱，
        // /repos/{full_name}/ 形式的網址只能留給之後的 delete_cache_for_prefix。
        for prefix in repo_url_prefixes(repo_id, full_name.as_deref()) {
            delete_cache_for_prefix(&transaction, &prefix)?;
        }

        Ok(transaction.commit()?)
    }

    pub fn get_repo_states(&self) -> Result<HashMap<i64, RepoState>> {
        let states = read_all(
            &*self.open()?,
            "SELECT repo_id, workflows_total, workflows_active, workflows_checked_at, skip_reason, problem_note,
                    last_success_at, missing_rounds, baseline_t0
             FROM repos;",
            [],
            read_repo_state,
        )?;
        Ok(states.into_iter().map(|state| (state.repo_id, state)).collect())
    }

    /// 狀態存在 repos 表裡；repo 不存在（已被移除）時不做事。
    pub fn save_repo_state(&self, state: &RepoState) -> Result<()> {
        self.open()?.execute(
            "UPDATE repos SET
                 workflows_total = $workflowsTotal,
                 workflows_active = $workflowsActive,
                 workflows_checked_at = $workflowsCheckedAt,
                 skip_reason = $skipReason,
                 problem_note = $problemNote,
                 last_success_at = $lastSuccessAt,
                 missing_rounds = $missingRounds,
                 baseline_t0 = $baselineT0
             WHERE repo_id = $repoId;",
            named_params! {
                "$repoId": state.repo_id,
                "$workflowsTotal": state.workflows_total,
                "$workflowsActive": state.workflows_active,
                "$workflowsCheckedAt": time_or_null(state.workflows_checked_at),
                "$skipReason": state.skip_reason,
                "$problemNote": state.problem_note,
                "$lastSuccessAt": time_or_null(state.last_success_at),
                "$missingRounds": state.missing_rounds,
                "$baselineT0": time_or_null(state.baseline_t0),
            },
        )?;
        Ok(())
    }

    pub fn get_overrides(&self) -> Result<HashMap<i64, RepoOverride>> {
        let sql = "SELECT repo_id, muted, force_included FROM repo_overrides;";
        let overrides = read_all(&*self.open()?, sql, [], |row| {
            let value = RepoOverride { muted: boolean(row, "muted")?, force_included: boolean(row, "force_included")? };
            Ok((int64(row, "repo_id")?, value))
        })?;
        Ok(overrides.into_iter().collect())
    }

    /// 以 repo id 為鍵（改名不影響，spec §5.2）；repo 本身不必已在 repos 表裡。
    pub fn set_override(&self, repo_id: i64, value: RepoOverride) -> Result<()> {
        self.open()?.execute(
            "INSERT INTO repo_overrides (repo_id, muted, force_included, updated_at)
             VALUES ($repoId, $muted, $forceIncluded, $now)
             ON CONFLICT(repo_id) DO UPDATE SET
                 muted = excluded.muted, force_included = excluded.force_included, updated_at = excluded.updated_at;",
            named_params! {
                "$repoId": repo_id,
                "$muted": value.muted,
                "$forceIncluded": value.force_included,
                "$now": self.now_text(),
            },
        )?;
        Ok(())
    }

    // ── workflow ──────────────────────────────────────────────────────

    pub fn get_workflows(&self, repo_id: i64) -> Result<Vec<WorkflowInfo>> {
        read_all(
            &*self.open()?,
            "SELECT repo_id, workflow_id, name, path, state, html_url
             FROM workflows WHERE repo_id = $repoId
             ORDER BY name COLLATE NOCASE, workflow_id;",
            named_params! {"$repoId": repo_id},
            |row| {
                Ok(WorkflowInfo {
                    repo_id: int64(row, "repo_id")?,
                    id: int64(row, "workflow_id")?,
                    name: text(row, "name")?,
                    path: text(row, "path")?,
                    state: text(row, "state")?,
                    html_url: text(row, "html_url")?,
                })
            },
        )
    }

    /// 整批替換這個 repo 的 workflow 清單：不在新清單裡的刪除，其餘更新。
    /// 已存在的 workflow 保留 seed_checked_at／seed_result（補抓狀態不是 API 欄位）。
    pub fn replace_workflows(
        &self,
        repo_id: i64,
        workflows: &[WorkflowInfo],
        cache: Option<&HttpCacheEntry>,
    ) -> Result<()> {
        ensure_same_repo(repo_id, workflows, |workflow| workflow.repo_id)?;

        let now = self.now_text();
        let mut connection = self.open()?;
        let transaction = connection.begin()?;

        let keep_ids: Vec<i64> = workflows.iter().map(|workflow| workflow.id).collect();
        transaction.execute(
            "DELETE FROM workflows
             WHERE repo_id = $repoId AND workflow_id NOT IN (SELECT value FROM json_each($keepIds));",
            named_params! {"$repoId": repo_id, "$keepIds": to_json(&keep_ids)},
        )?;

        for_each(
            &transaction,
            "INSERT INTO workflows (repo_id, workflow_id, name, path, state, html_url)
             VALUES ($repoId, $workflowId, $name, $path, $state, $htmlUrl)
             ON CONFLICT(repo_id, workflow_id) DO UPDATE SET
                 name = excluded.name, path = excluded.path, state = excluded.state, html_url = excluded.html_url;",
            workflows,
            |statement, workflow| {
                statement.execute(named_params! {
                    "$repoId": repo_id,
                    "$workflowId": workflow.id,
                    "$name": workflow.name,
                    "$path": workflow.path,
                    "$state": workflow.state,
                    "$htmlUrl": workflow.html_url,
                })?;
                Ok(())
            },
        )?;

        if let Some(cache) = cache {
            write_cache(&transaction, cache, &now)?;
        }

        Ok(transaction.commit()?)
    }

    // ── run ───────────────────────────────────────────────────────────

    /// 由新到舊（created_at）。被 [`Self::mark_run_gone`] 標成已不存在的 run 不回傳（已移出追蹤）。
    pub fn get_runs(&self, repo_id: i64) -> Result<Vec<RunInfo>> {
        let sql = format!(
            "SELECT {RUN_COLUMNS} FROM runs WHERE repo_id = $repoId AND gone = 0 ORDER BY created_at DESC, run_id DESC;"
        );
        read_all(&*self.open()?, &sql, named_params! {"$repoId": repo_id}, read_run)
    }

    /// 每個 run 看過的所有 attempt，依 attempt 由小到大；範圍與 [`Self::get_runs`] 相同。
    pub fn get_attempts(&self, repo_id: i64) -> Result<HashMap<i64, Vec<RunAttemptRecord>>> {
        let attempts = read_all(
            &*self.open()?,
            "SELECT a.run_id, a.run_attempt, a.status, a.conclusion, a.run_started_at, a.updated_at
             FROM run_attempts a JOIN runs r ON r.run_id = a.run_id
             WHERE r.repo_id = $repoId AND r.gone = 0
             ORDER BY a.run_id, a.run_attempt;",
            named_params! {"$repoId": repo_id},
            read_attempt,
        )?;
        let mut grouped: HashMap<i64, Vec<RunAttemptRecord>> = HashMap::new();
        for attempt in attempts {
            grouped.entry(attempt.run_id).or_default().push(attempt);
        }
        Ok(grouped)
    }

    /// 同一個交易：upsert runs 與 attempts、`is_latest_page` 時重設該 repo 的 in_latest_page、寫入快取項。
    /// pr_numbers 只增不減（PR 關閉後 API 不再回傳）。
    ///
    /// 不是第一頁（E5、E6、PR 分支補抓）時不動既有的 in_latest_page。
    /// 出現在回應裡的 run 一定還存在，所以會清掉「已不存在」的標記。
    /// attempt 第一次被存成完成（`RunState::is_completed`）時記下 completed_observed_at，之後不改。
    pub fn save_runs_page(
        &self,
        repo_id: i64,
        runs: &[RunInfo],
        is_latest_page: bool,
        cache: Option<&HttpCacheEntry>,
    ) -> Result<()> {
        ensure_same_repo(repo_id, runs, |run| run.repo_id)?;

        let now = self.now_text();
        let mut connection = self.open()?;
        let transaction = connection.begin()?;

        // 快取項先寫：後面任何一筆失敗，整個交易連同新的 ETag 一起回復。
        if let Some(cache) = cache {
            write_cache(&transaction, cache, &now)?;
        }

        if is_latest_page {
            transaction.execute(
                "UPDATE runs SET in_latest_page = 0 WHERE repo_id = $repoId AND in_latest_page <> 0;",
                named_params! {"$repoId": repo_id},
            )?;
        }

        write_runs(&transaction, runs, is_latest_page, &now)?;

        Ok(transaction.commit()?)
    }

    /// 單筆 run 回 404：標成已不存在，保留本地紀錄。
    pub fn mark_run_gone(&self, run_id: i64) -> Result<()> {
        self.open()?.execute("UPDATE runs SET gone = 1 WHERE run_id = $runId;", named_params! {"$runId": run_id})?;
        Ok(())
    }

    // ── 耗時樣本 ───────────────────────────────────────────────────────

    /// 由新到舊。
    pub fn get_duration_samples(&self, repo_id: i64, workflow_id: i64) -> Result<Vec<TimeSpan>> {
        read_all(
            &*self.open()?,
            "SELECT duration_seconds FROM duration_samples
             WHERE repo_id = $repoId AND workflow_id = $workflowId
             ORDER BY completed_at DESC, run_id DESC, run_attempt DESC;",
            named_params! {"$repoId": repo_id, "$workflowId": workflow_id},
            |row| read_duration(double(row, "duration_seconds")?),
        )
    }

    /// 每個 repo×workflow 只保留最近 [`tuning::DURATION_SAMPLES_KEPT`] 筆。
    ///
    /// 同一個 (run_id, run_attempt) 重複加入時以最後一次為準；比保留範圍還舊的樣本加入後立刻被剔除。
    pub fn add_duration_sample(
        &self,
        run_id: i64,
        attempt: i32,
        repo_id: i64,
        workflow_id: i64,
        duration: TimeSpan,
        completed_at: DateTimeOffset,
    ) -> Result<()> {
        let mut connection = self.open()?;
        let transaction = connection.begin()?;

        transaction.execute(
            "INSERT INTO duration_samples (run_id, run_attempt, repo_id, workflow_id, duration_seconds, completed_at)
             VALUES ($runId, $attempt, $repoId, $workflowId, $seconds, $completedAt)
             ON CONFLICT(run_id, run_attempt) DO UPDATE SET
                 repo_id = excluded.repo_id,
                 workflow_id = excluded.workflow_id,
                 duration_seconds = excluded.duration_seconds,
                 completed_at = excluded.completed_at;",
            named_params! {
                "$runId": run_id,
                "$attempt": attempt,
                "$repoId": repo_id,
                "$workflowId": workflow_id,
                "$seconds": duration.total_seconds(),
                "$completedAt": completed_at.to_utc_round_trip(),
            },
        )?;
        transaction.execute(
            "DELETE FROM duration_samples
             WHERE repo_id = $repoId AND workflow_id = $workflowId
               AND rowid NOT IN (
                   SELECT rowid FROM duration_samples
                   WHERE repo_id = $repoId AND workflow_id = $workflowId
                   ORDER BY completed_at DESC, run_id DESC, run_attempt DESC
                   LIMIT $keep);",
            named_params! {
                "$repoId": repo_id,
                "$workflowId": workflow_id,
                "$keep": tuning::DURATION_SAMPLES_KEPT as i64,
            },
        )?;

        Ok(transaction.commit()?)
    }

    // ── PR ────────────────────────────────────────────────────────────

    /// 依 PR 編號由小到大。
    pub fn get_pull_requests(&self, repo_id: i64) -> Result<Vec<PullRequestInfo>> {
        read_all(
            &*self.open()?,
            "SELECT repo_id, number, head_repo_id, head_repo_full_name, head_ref, head_sha, html_url
             FROM pull_requests WHERE repo_id = $repoId
             ORDER BY number;",
            named_params! {"$repoId": repo_id},
            |row| {
                Ok(PullRequestInfo {
                    repo_id: int64(row, "repo_id")?,
                    number: int32(row, "number")?,
                    head_repo_id: int64_or_null(row, "head_repo_id")?,
                    head_repo_full_name: text_or_null(row, "head_repo_full_name")?,
                    head_ref: text(row, "head_ref")?,
                    head_sha: text(row, "head_sha")?,
                    html_url: text(row, "html_url")?,
                })
            },
        )
    }

    /// 每次 E7 回 200 時整批替換（spec §14.3）。
    pub fn replace_pull_requests(
        &self,
        repo_id: i64,
        pull_requests: &[PullRequestInfo],
        cache: Option<&HttpCacheEntry>,
    ) -> Result<()> {
        ensure_same_repo(repo_id, pull_requests, |pull_request| pull_request.repo_id)?;

        let now = self.now_text();
        let mut connection = self.open()?;
        let transaction = connection.begin()?;

        transaction
            .execute("DELETE FROM pull_requests WHERE repo_id = $repoId;", named_params! {"$repoId": repo_id})?;

        for_each(
            &transaction,
            "INSERT INTO pull_requests (repo_id, number, head_repo_id, head_repo_full_name, head_ref, head_sha, html_url, fetched_at)
             VALUES ($repoId, $number, $headRepoId, $headRepoFullName, $headRef, $headSha, $htmlUrl, $now)
             ON CONFLICT(repo_id, number) DO UPDATE SET
                 head_repo_id = excluded.head_repo_id,
                 head_repo_full_name = excluded.head_repo_full_name,
                 head_ref = excluded.head_ref,
                 head_sha = excluded.head_sha,
                 html_url = excluded.html_url,
                 fetched_at = excluded.fetched_at;",
            pull_requests,
            |statement, pull_request| {
                statement.execute(named_params! {
                    "$repoId": repo_id,
                    "$number": pull_request.number,
                    "$headRepoId": pull_request.head_repo_id,
                    "$headRepoFullName": pull_request.head_repo_full_name,
                    "$headRef": pull_request.head_ref,
                    "$headSha": pull_request.head_sha,
                    "$htmlUrl": pull_request.html_url,
                    "$now": now,
                })?;
                Ok(())
            },
        )?;

        if let Some(cache) = cache {
            write_cache(&transaction, cache, &now)?;
        }

        Ok(transaction.commit()?)
    }

    pub fn pr_seed_checked(&self, repo_id: i64, head_sha: &str) -> Result<bool> {
        require_text(head_sha, "head_sha")?;
        exists(
            &*self.open()?,
            "SELECT 1 FROM pr_seed WHERE repo_id = $repoId AND head_sha = $headSha LIMIT 1;",
            named_params! {"$repoId": repo_id, "$headSha": head_sha},
        )
    }

    pub fn mark_pr_seed_checked(&self, repo_id: i64, head_sha: &str, at: DateTimeOffset) -> Result<()> {
        require_text(head_sha, "head_sha")?;
        self.open()?.execute(
            "INSERT INTO pr_seed (repo_id, head_sha, checked_at) VALUES ($repoId, $headSha, $checkedAt)
             ON CONFLICT(repo_id, head_sha) DO UPDATE SET checked_at = excluded.checked_at;",
            named_params! {"$repoId": repo_id, "$headSha": head_sha, "$checkedAt": at.to_utc_round_trip()},
        )?;
        Ok(())
    }

    // ── 完成時通知我 ──────────────────────────────────────────────────

    pub fn get_watched(&self) -> Result<HashSet<i64>> {
        let ids = read_all(&*self.open()?, "SELECT run_id FROM watched_runs;", [], |row| int64(row, "run_id"))?;
        Ok(ids.into_iter().collect())
    }

    /// 重複標記時保留第一次的 created_at；取消不存在的標記不做事。
    pub fn set_watched(&self, run_id: i64, watched: bool) -> Result<()> {
        let connection = self.open()?;
        if watched {
            connection.execute(
                "INSERT INTO watched_runs (run_id, created_at) VALUES ($runId, $now) ON CONFLICT(run_id) DO NOTHING;",
                named_params! {"$runId": run_id, "$now": self.now_text()},
            )?;
        } else {
            connection.execute("DELETE FROM watched_runs WHERE run_id = $runId;", named_params! {"$runId": run_id})?;
        }
        Ok(())
    }

    // ── HTTP 快取 ─────────────────────────────────────────────────────

    /// 存下的 item_ids 無法解析時當成沒有快取：沒有可信的項目清單就不該送 ETag，
    /// 否則 304 時拿不到對應的資料（快取丟了只會重抓，spec §14.3）。
    pub fn get(&self, url: &str) -> Result<Option<HttpCacheEntry>> {
        require_text(url, "url")?;
        let entries = read_all(
            &*self.open()?,
            "SELECT url, etag, next_url, item_ids FROM http_cache WHERE url = $url;",
            named_params! {"$url": url},
            |row| {
                // JSON 的 null 和沒有 item_ids 一樣，都是「沒有清單」。
                let item_ids = match text_or_null(row, "item_ids")?.map(|json| serde_json::from_str(&json)) {
                    None => None,
                    Some(Ok(ids)) => ids,
                    Some(Err(_)) => return Ok(None),
                };
                Ok(Some(HttpCacheEntry {
                    url: text(row, "url")?,
                    etag: text_or_null(row, "etag")?,
                    next_url: text_or_null(row, "next_url")?,
                    item_ids,
                }))
            },
        )?;
        Ok(entries.into_iter().next().flatten())
    }

    pub fn put_cache(&self, entry: &HttpCacheEntry) -> Result<()> {
        write_cache(&*self.open()?, entry, &self.now_text())
    }

    /// 刪除網址以 `url_prefix` 開頭的快取項（例如 repo 改名後的舊網址）。
    /// 逐字比對、區分大小寫；底線與百分比不當萬用字元。空白前綴會刪光所有快取，視為呼叫錯誤。
    pub fn delete_cache_for_prefix(&self, url_prefix: &str) -> Result<()> {
        require_text(url_prefix, "url_prefix")?;
        delete_cache_for_prefix(&*self.open()?, url_prefix)
    }

    // ── 通知去重 ───────────────────────────────────────────────────────

    pub fn contains(&self, run_id: i64, run_attempt: i32, conclusion: &str) -> Result<bool> {
        exists(
            &*self.open()?,
            "SELECT 1 FROM notified
             WHERE run_id = $runId AND run_attempt = $runAttempt AND conclusion = $conclusion
             LIMIT 1;",
            named_params! {"$runId": run_id, "$runAttempt": run_attempt, "$conclusion": conclusion},
        )
    }

    /// 同一個鍵已經有紀錄時保留第一筆（去重鍵保證最多通知一次，spec §9.2）。
    pub fn add(
        &self,
        run_id: i64,
        run_attempt: i32,
        conclusion: &str,
        kind: Option<NotificationKind>,
        suppressed: bool,
        at: DateTimeOffset,
    ) -> Result<()> {
        self.open()?.execute(
            "INSERT INTO notified (run_id, run_attempt, conclusion, kind, notified_at, suppressed)
             VALUES ($runId, $runAttempt, $conclusion, $kind, $notifiedAt, $suppressed)
             ON CONFLICT(run_id, run_attempt, conclusion) DO NOTHING;",
            named_params! {
                "$runId": run_id,
                "$runAttempt": run_attempt,
                "$conclusion": conclusion,
                "$kind": kind.map(NotificationKind::name),
                "$notifiedAt": at.to_utc_round_trip(),
                "$suppressed": suppressed,
            },
        )?;
        Ok(())
    }

    // ── 寫入與狀態表（第二階段 spec §4.1、§6.2、§10.2）──────────────────

    /// 只回 user_id 是這個帳號的資料列：其他帳號讀到的值一律視為不確定（第二階段 spec §4.1）。
    /// 沒有資料列的 repo 不在回傳值裡，也是不確定。寫入見 [`Self::upsert_repos`]。
    pub fn get_repo_permissions(&self, user_id: i64) -> Result<HashMap<i64, bool>> {
        let permissions = read_all(
            &*self.open()?,
            "SELECT repo_id, can_push FROM repo_permissions WHERE user_id = $userId;",
            named_params! {"$userId": user_id},
            |row| Ok((int64(row, "repo_id")?, boolean(row, "can_push")?)),
        )?;
        Ok(permissions.into_iter().collect())
    }

    /// 依 run_id 由小到大。
    ///
    /// 讀不懂的資料列（例如時間欄不是這個程式寫的格式）逐列略過，其他列照常讀回；SQLite 本身的錯誤（損毀、鎖定等）照常回傳。
    /// 略過一列時呼叫 `skipped`：那一列的 run_id 與原因（run_id 是 INTEGER PRIMARY KEY，一定讀得到）。
    pub fn get_pending_reruns(&self, mut skipped: impl FnMut(i64, CoreError)) -> Result<Vec<PendingRerun>> {
        let connection = self.open()?;
        let mut statement = connection.prepare(
            "SELECT run_id, repo_id, prev_attempt, requested_at, notify FROM pending_reruns ORDER BY run_id;",
        )?;
        let mut rows = statement.query([])?;
        let mut reruns = Vec::new();
        while let Some(row) = rows.next()? {
            let run_id = int64(row, "run_id")?;
            match read_pending_rerun(row, run_id) {
                Ok(rerun) => reruns.push(rerun),
                Err(error @ CoreError::Sqlite(_)) => return Err(error),
                Err(error) => skipped(run_id, error),
            }
        }
        Ok(reruns)
    }

    /// 同一個 run 再寫一次時整列覆蓋（例如同一個 run 又送了一次重跑）。
    pub fn upsert_pending_rerun(&self, row: &PendingRerun) -> Result<()> {
        self.open()?.execute(
            "INSERT INTO pending_reruns (run_id, repo_id, prev_attempt, requested_at, notify)
             VALUES ($runId, $repoId, $prevAttempt, $requestedAt, $notify)
             ON CONFLICT(run_id) DO UPDATE SET
                 repo_id = excluded.repo_id,
                 prev_attempt = excluded.prev_attempt,
                 requested_at = excluded.requested_at,
                 notify = excluded.notify;",
            named_params! {
                "$runId": row.run_id,
                "$repoId": row.repo_id,
                "$prevAttempt": row.previous_attempt,
                "$requestedAt": row.requested_at.to_utc_round_trip(),
                "$notify": row.notify,
            },
        )?;
        Ok(())
    }

    /// 不存在的 run 不做事。
    pub fn delete_pending_rerun(&self, run_id: i64) -> Result<()> {
        self.open()?.execute("DELETE FROM pending_reruns WHERE run_id = $runId;", named_params! {"$runId": run_id})?;
        Ok(())
    }

    pub fn get_status_snapshot(&self) -> Result<Option<StatusSnapshotRow>> {
        read_status_snapshot(&*self.open()?)
    }

    /// UPSERT id = 1，每次整列寫：status_json 與 heartbeat_at 一起寫，不單獨更新心跳（第二階段 spec §10.2）。
    /// stopped_at 是 `None` 時寫成 NULL（啟動後第一次寫入時清掉上一次結束的時間）。
    pub fn save_status_snapshot(&self, row: &StatusSnapshotRow) -> Result<()> {
        self.open()?.execute(
            "INSERT INTO status_snapshot (id, written_at, heartbeat_at, stopped_at, app_version, status_json,
                                          refresh_started_seq, refresh_done_seq, refresh_partial)
             VALUES (1, $writtenAt, $heartbeatAt, $stoppedAt, $appVersion, $statusJson,
                     $refreshStartedSeq, $refreshDoneSeq, $refreshPartial)
             ON CONFLICT(id) DO UPDATE SET
                 written_at = excluded.written_at,
                 heartbeat_at = excluded.heartbeat_at,
                 stopped_at = excluded.stopped_at,
                 app_version = excluded.app_version,
                 status_json = excluded.status_json,
                 refresh_started_seq = excluded.refresh_started_seq,
                 refresh_done_seq = excluded.refresh_done_seq,
                 refresh_partial = excluded.refresh_partial;",
            named_params! {
                "$writtenAt": row.written_at.to_utc_round_trip(),
                "$heartbeatAt": row.heartbeat_at.to_utc_round_trip(),
                "$stoppedAt": time_or_null(row.stopped_at),
                "$appVersion": row.app_version,
                "$statusJson": row.status_json,
                "$refreshStartedSeq": row.refresh_started_seq,
                "$refreshDoneSeq": row.refresh_done_seq,
                "$refreshPartial": row.refresh_partial,
            },
        )?;
        Ok(())
    }

    // ── 清理 ──────────────────────────────────────────────────────────

    /// 刪除 created_at 超過 [`tuning::RUN_RETENTION_DAYS`] 的 run 與 attempt，但保留 `protected_run_ids`
    /// （追蹤鍵的 latest 與 last_decisive 組、被標記的 run）與 in_latest_page 的 run；
    /// notified 只刪 run_id 已不在 runs 表的紀錄。
    ///
    /// 剛好滿保留天數不算超過。watched_runs 裡的 run 就算呼叫端漏傳也一樣保留。
    pub fn cleanup(&self, now: DateTimeOffset, protected_run_ids: &HashSet<i64>) -> Result<()> {
        const EXPIRED_RUNS: &str = "
            SELECT run_id FROM runs
            WHERE created_at < $cutoff
              AND in_latest_page = 0
              AND run_id NOT IN (SELECT value FROM json_each($protectedIds))
              AND run_id NOT IN (SELECT run_id FROM watched_runs)";

        let mut connection = self.open()?;
        let transaction = connection.begin()?;

        let cutoff = (now - TimeSpan::from_days(tuning::RUN_RETENTION_DAYS)).to_utc_round_trip();
        let protected_ids = to_json(protected_run_ids);
        for table in ["run_attempts", "runs"] {
            transaction.execute(
                &format!("DELETE FROM {table} WHERE run_id IN ({EXPIRED_RUNS});"),
                named_params! {"$cutoff": cutoff, "$protectedIds": protected_ids},
            )?;
        }
        transaction.execute("DELETE FROM notified WHERE run_id NOT IN (SELECT run_id FROM runs);", [])?;

        Ok(transaction.commit()?)
    }

    fn open(&self) -> Result<PooledConnection> {
        require_path(&self.database_path)?;
        sqlite::open(&self.database_path)
    }

    fn now_text(&self) -> String {
        self.time.utc_now().to_utc_round_trip()
    }
}

impl HttpCacheStore for CacheRepository {
    fn get(&self, url: &str) -> Result<Option<HttpCacheEntry>> {
        Self::get(self, url)
    }
}

impl NotifiedStore for CacheRepository {
    fn contains(&self, run_id: i64, run_attempt: i32, conclusion: &str) -> Result<bool> {
        Self::contains(self, run_id, run_attempt, conclusion)
    }

    fn add(
        &self,
        run_id: i64,
        run_attempt: i32,
        conclusion: &str,
        kind: Option<NotificationKind>,
        suppressed: bool,
        at: DateTimeOffset,
    ) -> Result<()> {
        Self::add(self, run_id, run_attempt, conclusion, kind, suppressed, at)
    }
}

// ── 內部：repo 寫入 ────────────────────────────────────────────────

const UPSERT_REPO: &str = "
    INSERT INTO repos (repo_id, full_name, name, owner_id, owner_login, owner_type, category,
                       is_fork, is_archived, is_disabled, is_private, default_branch, html_url, pushed_at)
    VALUES ($repoId, $fullName, $name, $ownerId, $ownerLogin, $ownerType, $category,
            $isFork, $isArchived, $isDisabled, $isPrivate, $defaultBranch, $htmlUrl, $pushedAt)
    ON CONFLICT(repo_id) DO UPDATE SET
        full_name = excluded.full_name,
        name = excluded.name,
        owner_id = excluded.owner_id,
        owner_login = excluded.owner_login,
        owner_type = excluded.owner_type,
        category = excluded.category,
        is_fork = excluded.is_fork,
        is_archived = excluded.is_archived,
        is_disabled = excluded.is_disabled,
        is_private = excluded.is_private,
        default_branch = excluded.default_branch,
        html_url = excluded.html_url,
        pushed_at = excluded.pushed_at;";

/// `None` 是不確定（回應沒有 permissions 物件）：不寫成 false，也不蓋掉之前讀到的值（第二階段 spec §4.1）。
fn write_permissions(connection: &Connection, permissions: &RepoPermissionsUpdate, now: &str) -> Result<()> {
    let known: Vec<(i64, bool)> =
        permissions.can_push.iter().filter_map(|(repo_id, can_push)| Some((*repo_id, (*can_push)?))).collect();
    for_each(
        connection,
        "INSERT INTO repo_permissions (repo_id, user_id, can_push, updated_at)
         VALUES ($repoId, $userId, $canPush, $now)
         ON CONFLICT(repo_id, user_id) DO UPDATE SET
             can_push = excluded.can_push, updated_at = excluded.updated_at;",
        &known,
        |statement, (repo_id, can_push)| {
            statement.execute(named_params! {
                "$repoId": repo_id, "$userId": permissions.user_id, "$canPush": can_push, "$now": now,
            })?;
            Ok(())
        },
    )
}

// ── 內部：run 寫入 ─────────────────────────────────────────────────

fn write_runs(connection: &Connection, runs: &[RunInfo], is_latest_page: bool, now: &str) -> Result<()> {
    if runs.is_empty() {
        return Ok(());
    }

    let mut stored_numbers = connection.prepare("SELECT pr_numbers FROM runs WHERE run_id = $runId;")?;
    // in_latest_page 取較大值：第一頁先整批歸零再設 1；其他來源（is_latest_page = false）保留原值。
    let mut upsert_run = connection.prepare(&format!(
        "INSERT INTO runs ({RUN_COLUMNS}, in_latest_page, gone, fetched_at)
         VALUES ($runId, $repoId, $workflowId, $workflowName, $path, $runNumber, $runAttempt, $displayTitle, $event,
                 $status, $conclusion, $headBranch, $headSha, $headRepoId, $headRepoFullName, $headRepoHtmlUrl,
                 $actorId, $actorLogin, $triggeringActorLogin, $prNumbers, $runStartedAt, $createdAt, $updatedAt, $htmlUrl,
                 $inLatestPage, 0, $now)
         ON CONFLICT(run_id) DO UPDATE SET
             repo_id = excluded.repo_id,
             workflow_id = excluded.workflow_id,
             workflow_name = excluded.workflow_name,
             path = excluded.path,
             run_number = excluded.run_number,
             run_attempt = excluded.run_attempt,
             display_title = excluded.display_title,
             event = excluded.event,
             status = excluded.status,
             conclusion = excluded.conclusion,
             head_branch = excluded.head_branch,
             head_sha = excluded.head_sha,
             head_repo_id = excluded.head_repo_id,
             head_repo_full_name = excluded.head_repo_full_name,
             head_repo_html_url = excluded.head_repo_html_url,
             actor_id = excluded.actor_id,
             actor_login = excluded.actor_login,
             triggering_actor_login = excluded.triggering_actor_login,
             pr_numbers = excluded.pr_numbers,
             run_started_at = excluded.run_started_at,
             created_at = excluded.created_at,
             updated_at = excluded.updated_at,
             html_url = excluded.html_url,
             in_latest_page = MAX(runs.in_latest_page, excluded.in_latest_page),
             gone = 0,
             fetched_at = excluded.fetched_at;"
    ))?;
    let mut upsert_attempt = connection.prepare(
        "INSERT INTO run_attempts (run_id, run_attempt, status, conclusion, run_started_at, updated_at, completed_observed_at)
         VALUES ($runId, $runAttempt, $status, $conclusion, $runStartedAt, $updatedAt, $observedAt)
         ON CONFLICT(run_id, run_attempt) DO UPDATE SET
             status = excluded.status,
             conclusion = excluded.conclusion,
             run_started_at = excluded.run_started_at,
             updated_at = excluded.updated_at,
             completed_observed_at = COALESCE(run_attempts.completed_observed_at, excluded.completed_observed_at);",
    )?;

    for run in runs {
        let pull_request_numbers = merged_pull_request_numbers(&mut stored_numbers, run)?;
        upsert_run.execute(named_params! {
            "$runId": run.id,
            "$repoId": run.repo_id,
            "$workflowId": run.workflow_id,
            "$workflowName": run.workflow_name,
            "$path": run.path,
            "$runNumber": run.run_number,
            "$runAttempt": run.run_attempt,
            "$displayTitle": run.display_title,
            "$event": run.event,
            "$status": run.status,
            "$conclusion": run.conclusion,
            "$headBranch": run.head_branch,
            "$headSha": run.head_sha,
            "$headRepoId": run.head_repo_id,
            "$headRepoFullName": run.head_repo_full_name,
            "$headRepoHtmlUrl": run.head_repo_html_url,
            "$actorId": run.actor_id,
            "$actorLogin": run.actor_login,
            "$triggeringActorLogin": run.triggering_actor_login,
            "$prNumbers": to_json(&pull_request_numbers),
            "$runStartedAt": time_or_null(run.run_started_at),
            "$createdAt": run.created_at.to_utc_round_trip(),
            "$updatedAt": run.updated_at.to_utc_round_trip(),
            "$htmlUrl": run.html_url,
            "$inLatestPage": is_latest_page,
            "$now": now,
        })?;

        let completed = category_of(run.status.as_deref(), run.conclusion.as_deref()).is_completed();
        upsert_attempt.execute(named_params! {
            "$runId": run.id,
            "$runAttempt": run.run_attempt,
            "$status": run.status,
            "$conclusion": run.conclusion,
            "$runStartedAt": time_or_null(run.run_started_at),
            "$updatedAt": run.updated_at.to_utc_round_trip(),
            "$observedAt": completed.then_some(now),
        })?;
    }
    Ok(())
}

/// 已經存下的和這次的 PR 編號：聯集後由小到大排序，去掉重複。
fn merged_pull_request_numbers(stored_numbers: &mut Statement<'_>, run: &RunInfo) -> Result<BTreeSet<i32>> {
    let stored = stored_numbers
        .query_and_then(named_params! {"$runId": run.id}, |row| text_or_null(row, "pr_numbers"))?
        .next()
        .transpose()?
        .flatten();
    let mut numbers: BTreeSet<i32> = run.pull_request_numbers.iter().copied().collect();
    numbers.extend(stored.as_deref().map(parse_pull_request_numbers).unwrap_or_default());
    Ok(numbers)
}

/// 格式錯誤時當成沒有編號；下一次 API 回應會再補回來。
fn parse_pull_request_numbers(json: &str) -> Vec<i32> {
    serde_json::from_str(json).unwrap_or_default()
}

// ── 內部：快取 ─────────────────────────────────────────────────────

fn write_cache(connection: &Connection, entry: &HttpCacheEntry, now: &str) -> Result<()> {
    require_text(&entry.url, "url")?;
    connection.execute(
        "INSERT INTO http_cache (url, etag, next_url, item_ids, updated_at)
         VALUES ($url, $etag, $nextUrl, $itemIds, $now)
         ON CONFLICT(url) DO UPDATE SET
             etag = excluded.etag, next_url = excluded.next_url, item_ids = excluded.item_ids, updated_at = excluded.updated_at;",
        named_params! {
            "$url": entry.url,
            "$etag": entry.etag,
            "$nextUrl": entry.next_url,
            "$itemIds": entry.item_ids.as_ref().map(to_json),
            "$now": now,
        },
    )?;
    Ok(())
}

/// 用 substr 逐字比對，避開 LIKE 把 repo 名稱裡的 `_`、`%` 當萬用字元。
fn delete_cache_for_prefix(connection: &Connection, url_prefix: &str) -> Result<()> {
    connection.execute(
        "DELETE FROM http_cache WHERE substr(url, 1, length($prefix)) = $prefix;",
        named_params! {"$prefix": url_prefix},
    )?;
    Ok(())
}

/// 一個 repo 的 API 網址可能以完整網址或相對路徑當快取鍵，兩種都刪。
/// 除了自己組的 `/repos/{full_name}/`，第 2 頁以後的網址是 Link header 給的，
/// 可能是 `/repositories/{repo_id}/` 形式（spec §4.1 分頁、轉址），一樣刪。
/// 結尾的斜線避免刪到名稱或 id 開頭相同的其他 repo（例如 sample-app 與 sample-app-v2、1001 與 10010）。
///
/// `full_name` 是 `None` 代表 repo 不在 repos 表裡，只回傳以 id 為路徑的前綴。
fn repo_url_prefixes(repo_id: i64, full_name: Option<&str>) -> Vec<String> {
    let mut paths = vec![format!("/repositories/{repo_id}/")];
    paths.extend(full_name.map(|full_name| format!("/repos/{full_name}/")));
    paths.into_iter().flat_map(|path| [format!("{}{path}", tuning::API_BASE_URL), path]).collect()
}

// ── 內部：讀取對應 ─────────────────────────────────────────────────

fn read_repo(row: &Row<'_>) -> Result<RepoInfo> {
    Ok(RepoInfo {
        id: int64(row, "repo_id")?,
        full_name: text(row, "full_name")?,
        name: text(row, "name")?,
        owner_id: int64(row, "owner_id")?,
        owner_login: text(row, "owner_login")?,
        owner_type: text(row, "owner_type")?,
        is_private: boolean(row, "is_private")?,
        is_fork: boolean(row, "is_fork")?,
        is_archived: boolean(row, "is_archived")?,
        is_disabled: boolean(row, "is_disabled")?,
        default_branch: text(row, "default_branch")?,
        html_url: text(row, "html_url")?,
        pushed_at: read_time_or_null(row, "pushed_at")?,
        category: parse_category(&text(row, "category")?)?,
    })
}

fn read_repo_state(row: &Row<'_>) -> Result<RepoState> {
    Ok(RepoState {
        repo_id: int64(row, "repo_id")?,
        workflows_total: int32_or_null(row, "workflows_total")?,
        workflows_active: int32_or_null(row, "workflows_active")?,
        workflows_checked_at: read_time_or_null(row, "workflows_checked_at")?,
        skip_reason: text_or_null(row, "skip_reason")?,
        problem_note: text_or_null(row, "problem_note")?,
        last_success_at: read_time_or_null(row, "last_success_at")?,
        missing_rounds: int32(row, "missing_rounds")?,
        baseline_t0: read_time_or_null(row, "baseline_t0")?,
    })
}

fn read_run(row: &Row<'_>) -> Result<RunInfo> {
    Ok(RunInfo {
        id: int64(row, "run_id")?,
        repo_id: int64(row, "repo_id")?,
        workflow_id: int64(row, "workflow_id")?,
        workflow_name: text_or_null(row, "workflow_name")?,
        path: text(row, "path")?,
        run_number: int32(row, "run_number")?,
        run_attempt: int32(row, "run_attempt")?,
        display_title: text(row, "display_title")?,
        event: text(row, "event")?,
        status: text_or_null(row, "status")?,
        conclusion: text_or_null(row, "conclusion")?,
        head_branch: text_or_null(row, "head_branch")?,
        head_sha: text(row, "head_sha")?,
        head_repo_id: int64(row, "head_repo_id")?,
        head_repo_full_name: text_or_null(row, "head_repo_full_name")?,
        head_repo_html_url: text_or_null(row, "head_repo_html_url")?,
        actor_id: int64_or_null(row, "actor_id")?,
        actor_login: text_or_null(row, "actor_login")?,
        triggering_actor_login: text_or_null(row, "triggering_actor_login")?,
        pull_request_numbers: parse_pull_request_numbers(&text(row, "pr_numbers")?),
        run_started_at: read_time_or_null(row, "run_started_at")?,
        created_at: read_time(row, "created_at")?,
        updated_at: read_time(row, "updated_at")?,
        html_url: text(row, "html_url")?,
    })
}

fn read_attempt(row: &Row<'_>) -> Result<RunAttemptRecord> {
    Ok(RunAttemptRecord {
        run_id: int64(row, "run_id")?,
        attempt: int32(row, "run_attempt")?,
        status: text_or_null(row, "status")?,
        conclusion: text_or_null(row, "conclusion")?,
        run_started_at: read_time_or_null(row, "run_started_at")?,
        updated_at: read_time(row, "updated_at")?,
    })
}

fn read_pending_rerun(row: &Row<'_>, run_id: i64) -> Result<PendingRerun> {
    Ok(PendingRerun {
        run_id,
        repo_id: int64(row, "repo_id")?,
        previous_attempt: int32(row, "prev_attempt")?,
        requested_at: read_time(row, "requested_at")?,
        notify: boolean(row, "notify")?,
    })
}

/// 讀 status_snapshot 那一列（第二階段 spec §10.2：主鍵 id = 1）；`status_snapshot_reader`（命令列的唯讀連線）也用它，欄位對應只有一份。
pub(super) fn read_status_snapshot(connection: &Connection) -> Result<Option<StatusSnapshotRow>> {
    let rows = read_all(
        connection,
        "SELECT written_at, heartbeat_at, stopped_at, app_version, status_json,
                refresh_started_seq, refresh_done_seq, refresh_partial
         FROM status_snapshot WHERE id = 1;",
        [],
        |row| {
            Ok(StatusSnapshotRow {
                written_at: read_time(row, "written_at")?,
                heartbeat_at: read_time(row, "heartbeat_at")?,
                stopped_at: read_time_or_null(row, "stopped_at")?,
                app_version: text(row, "app_version")?,
                status_json: text(row, "status_json")?,
                refresh_started_seq: int64(row, "refresh_started_seq")?,
                refresh_done_seq: int64(row, "refresh_done_seq")?,
                refresh_partial: boolean(row, "refresh_partial")?,
            })
        },
    )?;
    Ok(rows.into_iter().next())
}

/// 存進 repos.category 的名稱（C# 列舉的名稱）。
const fn category_name(category: RepoCategory) -> &'static str {
    match category {
        RepoCategory::Own => "Own",
        RepoCategory::Organization => "Organization",
        RepoCategory::Collaborator => "Collaborator",
    }
}

/// category 是本程式自己寫入的名稱；讀到別的值代表檔案被外部改過。
fn parse_category(value: &str) -> Result<RepoCategory> {
    [RepoCategory::Own, RepoCategory::Organization, RepoCategory::Collaborator]
        .into_iter()
        .find(|category| category_name(*category) == value)
        .ok_or_else(|| CoreError::Data(format!("cache.db 的 repos.category 是無法辨識的值「{value}」。")))
}

/// 本程式寫入的一定讀得回來；NaN 或超出範圍代表檔案被外部改過（.NET 丟例外，這裡不讓它變成 panic）。
fn read_duration(seconds: f64) -> Result<TimeSpan> {
    let ticks = seconds * TimeSpan::TICKS_PER_SECOND as f64;
    if ticks >= i64::MIN as f64 && ticks <= i64::MAX as f64 {
        Ok(TimeSpan::from_secs_f64(seconds))
    } else {
        Err(CoreError::Data(format!("cache.db 的 duration_samples.duration_seconds 超出範圍：{seconds}。")))
    }
}

fn read_time(row: &Row<'_>, column: &str) -> Result<DateTimeOffset> {
    parse_time(&text(row, column)?)
}

fn read_time_or_null(row: &Row<'_>, column: &str) -> Result<Option<DateTimeOffset>> {
    text_or_null(row, column)?.as_deref().map(parse_time).transpose()
}

/// 時間的儲存格式是 UTC 的 ISO 8601 往返格式（`2026-10-24T02:00:00.0000000+00:00`，[`DateTimeOffset::to_utc_round_trip`]）。
/// 位數固定、時區固定，所以 SQL 裡的字串比較就等於時間比較。
fn parse_time(value: &str) -> Result<DateTimeOffset> {
    DateTimeOffset::parse(value)
        .map(DateTimeOffset::to_utc)
        .ok_or_else(|| CoreError::Data(format!("cache.db 裡有無法辨識的時間「{value}」。")))
}

fn time_or_null(value: Option<DateTimeOffset>) -> Option<String> {
    value.map(DateTimeOffset::to_utc_round_trip)
}

// ── 內部：SQLite 共用 ──────────────────────────────────────────────
//
// 陳述式用完就釋放，不留在連線的快取裡（C# 版也是每次重新準備）：同一個方法裡重複執行的只準備一次。

fn read_all<T>(
    connection: &Connection,
    sql: &str,
    params: impl Params,
    map: impl FnMut(&Row<'_>) -> Result<T>,
) -> Result<Vec<T>> {
    connection.prepare(sql)?.query_and_then(params, map)?.collect()
}

fn exists(connection: &Connection, sql: &str, params: impl Params) -> Result<bool> {
    Ok(connection.prepare(sql)?.exists(params)?)
}

/// 每一項各執行一次 `sql`；沒有任何一項時不做事。
fn for_each<T>(
    connection: &Connection,
    sql: &str,
    items: &[T],
    mut run: impl FnMut(&mut Statement<'_>, &T) -> Result<()>,
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let mut statement = connection.prepare(sql)?;
    items.iter().try_for_each(|item| run(&mut statement, item))
}

/// 寫入前檢查：清單裡每一筆都必須屬於指定的 repo，否則整批不寫。
fn ensure_same_repo<T>(repo_id: i64, items: &[T], repo_of: impl Fn(&T) -> i64) -> Result<()> {
    match items.iter().map(repo_of).find(|actual| *actual != repo_id) {
        Some(actual) => {
            Err(CoreError::Argument(format!("清單裡有 repo_id = {actual} 的項目，和指定的 repo_id = {repo_id} 不符。")))
        }
        None => Ok(()),
    }
}

/// 整數的清單與集合一定轉得成 JSON。
fn to_json(values: &impl Serialize) -> String {
    serde_json::to_string(values).expect("integers serialize")
}
