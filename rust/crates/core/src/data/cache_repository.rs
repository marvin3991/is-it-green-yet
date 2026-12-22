//! Data/CacheRepository.cs: account, runs, attempts, duration samples, watched runs, HTTP cache,
//! notified and cleanup. Times are UTC ISO 8601 text of fixed width, so SQL can compare them.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, named_params};

use super::database_initializer::open;
use super::require_text;
use crate::github::HttpCacheEntry;
use crate::models::{AccountInfo, RunAttemptRecord, RunInfo};
use crate::notifications::NotificationKind;
use crate::time::{DateTimeOffset, TimeProvider, TimeSpan};
use crate::tracking::category_of;
use crate::tuning;
use crate::{CoreError, Result};

const RUN_COLUMNS: &str = "
    run_id, repo_id, workflow_id, workflow_name, path, run_number, run_attempt, display_title, event,
    status, conclusion, head_branch, head_sha, head_repo_id, head_repo_full_name, head_repo_html_url,
    actor_id, actor_login, triggering_actor_login, pr_numbers, run_started_at, created_at, updated_at, html_url";

/// One connection behind a lock. The C# version opens a pooled connection per call.
pub struct CacheRepository {
    connection: Mutex<Connection>,
    time: Arc<dyn TimeProvider>,
}

impl CacheRepository {
    pub fn open(database_path: &str, time: Arc<dyn TimeProvider>) -> Result<Self> {
        require_text(database_path, "database_path")?;
        Ok(Self { connection: Mutex::new(open(database_path)?), time })
    }

    pub fn get_account(&self) -> Result<Option<AccountInfo>> {
        Ok(self
            .lock()
            .query_row("SELECT user_id, login FROM account WHERE id = 1;", [], |row| {
                Ok(AccountInfo { user_id: row.get("user_id")?, login: row.get("login")? })
            })
            .optional()?)
    }

    pub fn save_account(&self, account: &AccountInfo) -> Result<()> {
        self.lock().execute(
            "INSERT INTO account (id, user_id, login, updated_at) VALUES (1, $userId, $login, $now)
             ON CONFLICT(id) DO UPDATE SET
                 user_id = excluded.user_id, login = excluded.login, updated_at = excluded.updated_at;",
            named_params! {"$userId": account.user_id, "$login": account.login, "$now": self.now_text()},
        )?;
        Ok(())
    }

    /// Newest first (created_at), without the runs marked by `mark_run_gone`.
    pub fn get_runs(&self, repo_id: i64) -> Result<Vec<RunInfo>> {
        let connection = self.lock();
        let mut statement = connection.prepare_cached(&format!(
            "SELECT {RUN_COLUMNS} FROM runs WHERE repo_id = $repoId AND gone = 0 ORDER BY created_at DESC, run_id DESC;"
        ))?;
        let rows = statement.query_and_then(named_params! {"$repoId": repo_id}, read_run)?;
        rows.collect()
    }

    /// Every attempt that was seen per run, lowest attempt first.
    pub fn get_attempts(&self, repo_id: i64) -> Result<HashMap<i64, Vec<RunAttemptRecord>>> {
        let connection = self.lock();
        let mut statement = connection.prepare_cached(
            "SELECT a.run_id, a.run_attempt, a.status, a.conclusion, a.run_started_at, a.updated_at
             FROM run_attempts a JOIN runs r ON r.run_id = a.run_id
             WHERE r.repo_id = $repoId AND r.gone = 0
             ORDER BY a.run_id, a.run_attempt;",
        )?;
        let mut grouped: HashMap<i64, Vec<RunAttemptRecord>> = HashMap::new();
        for attempt in statement.query_and_then(named_params! {"$repoId": repo_id}, read_attempt)? {
            let attempt = attempt?;
            grouped.entry(attempt.run_id).or_default().push(attempt);
        }
        Ok(grouped)
    }

    /// One transaction for runs, attempts, the in_latest_page reset and the cache entry.
    /// pr_numbers only grows. A run in a response exists, so its "gone" mark is cleared.
    pub fn save_runs_page(
        &self,
        repo_id: i64,
        runs: &[RunInfo],
        is_latest_page: bool,
        cache: Option<&HttpCacheEntry>,
    ) -> Result<()> {
        if let Some(run) = runs.iter().find(|run| run.repo_id != repo_id) {
            return Err(CoreError::Argument(format!("a run has repo_id = {}, expected {repo_id}", run.repo_id)));
        }

        let now = self.now_text();
        let mut connection = self.lock();
        let transaction = begin(&mut connection)?;

        // The cache entry goes first: if a run fails, the new ETag is rolled back too.
        if let Some(cache) = cache {
            write_cache(&transaction, cache, &now)?;
        }

        if is_latest_page {
            transaction.execute(
                "UPDATE runs SET in_latest_page = 0 WHERE repo_id = $repoId AND in_latest_page <> 0;",
                named_params! {"$repoId": repo_id},
            )?;
        }

        for run in runs {
            let mut numbers = stored_pull_request_numbers(&transaction, run.id)?;
            numbers.extend(&run.pull_request_numbers);
            upsert_run(&transaction, run, &numbers, is_latest_page, &now)?;
            upsert_attempt(&transaction, run, &now)?;
        }

        transaction.commit()?;
        Ok(())
    }

    /// The run answered 404: keep the local record but hide it.
    pub fn mark_run_gone(&self, run_id: i64) -> Result<()> {
        self.lock().execute("UPDATE runs SET gone = 1 WHERE run_id = $runId;", named_params! {"$runId": run_id})?;
        Ok(())
    }

    /// Newest first.
    pub fn get_duration_samples(&self, repo_id: i64, workflow_id: i64) -> Result<Vec<TimeSpan>> {
        let connection = self.lock();
        let mut statement = connection.prepare_cached(
            "SELECT duration_seconds FROM duration_samples
             WHERE repo_id = $repoId AND workflow_id = $workflowId
             ORDER BY completed_at DESC, run_id DESC, run_attempt DESC;",
        )?;
        let rows = statement.query_map(named_params! {"$repoId": repo_id, "$workflowId": workflow_id}, |row| {
            row.get(0).map(TimeSpan::from_secs_f64)
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Keeps the latest DURATION_SAMPLES_KEPT samples per repo and workflow.
    pub fn add_duration_sample(
        &self,
        run_id: i64,
        attempt: i32,
        repo_id: i64,
        workflow_id: i64,
        duration: TimeSpan,
        completed_at: DateTimeOffset,
    ) -> Result<()> {
        let mut connection = self.lock();
        let transaction = begin(&mut connection)?;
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
        transaction.commit()?;
        Ok(())
    }

    pub fn get_watched(&self) -> Result<HashSet<i64>> {
        let connection = self.lock();
        let mut statement = connection.prepare_cached("SELECT run_id FROM watched_runs;")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Marking twice keeps the first created_at.
    pub fn set_watched(&self, run_id: i64, watched: bool) -> Result<()> {
        if watched {
            self.lock().execute(
                "INSERT INTO watched_runs (run_id, created_at) VALUES ($runId, $now) ON CONFLICT(run_id) DO NOTHING;",
                named_params! {"$runId": run_id, "$now": self.now_text()},
            )?;
        } else {
            self.lock().execute("DELETE FROM watched_runs WHERE run_id = $runId;", named_params! {"$runId": run_id})?;
        }
        Ok(())
    }

    /// Unreadable item_ids count as no cache: without the ids an ETag must not be sent.
    pub fn get(&self, url: &str) -> Result<Option<HttpCacheEntry>> {
        require_text(url, "url")?;
        let connection = self.lock();
        let mut statement =
            connection.prepare_cached("SELECT url, etag, next_url, item_ids FROM http_cache WHERE url = $url;")?;
        let row = statement
            .query_row(named_params! {"$url": url}, |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get::<_, Option<String>>(3)?))
            })
            .optional()?;
        let Some((url, etag, next_url, item_ids)) = row else {
            return Ok(None);
        };

        let item_ids = match item_ids {
            None => None,
            Some(json) => match serde_json::from_str(&json) {
                Ok(ids) => ids,
                Err(_) => return Ok(None),
            },
        };
        Ok(Some(HttpCacheEntry { url, etag, next_url, item_ids }))
    }

    pub fn put_cache(&self, entry: &HttpCacheEntry) -> Result<()> {
        write_cache(&self.lock(), entry, &self.now_text())
    }

    /// Compares character by character: `_` and `%` are not wildcards.
    pub fn delete_cache_for_prefix(&self, url_prefix: &str) -> Result<()> {
        require_text(url_prefix, "url_prefix")?;
        self.lock().execute(
            "DELETE FROM http_cache WHERE substr(url, 1, length($prefix)) = $prefix;",
            named_params! {"$prefix": url_prefix},
        )?;
        Ok(())
    }

    pub fn contains_notified(&self, run_id: i64, run_attempt: i32, conclusion: &str) -> Result<bool> {
        let connection = self.lock();
        let mut statement = connection.prepare_cached(
            "SELECT 1 FROM notified
             WHERE run_id = $runId AND run_attempt = $runAttempt AND conclusion = $conclusion
             LIMIT 1;",
        )?;
        Ok(statement.exists(named_params! {
            "$runId": run_id, "$runAttempt": run_attempt, "$conclusion": conclusion,
        })?)
    }

    /// Keeps the first record of a key.
    pub fn add_notified(
        &self,
        run_id: i64,
        run_attempt: i32,
        conclusion: &str,
        kind: Option<NotificationKind>,
        suppressed: bool,
        at: DateTimeOffset,
    ) -> Result<()> {
        self.lock().execute(
            "INSERT INTO notified (run_id, run_attempt, conclusion, kind, notified_at, suppressed)
             VALUES ($runId, $runAttempt, $conclusion, $kind, $notifiedAt, $suppressed)
             ON CONFLICT(run_id, run_attempt, conclusion) DO NOTHING;",
            named_params! {
                "$runId": run_id,
                "$runAttempt": run_attempt,
                "$conclusion": conclusion,
                "$kind": kind.map(|kind| format!("{kind:?}")),
                "$notifiedAt": at.to_utc_round_trip(),
                "$suppressed": suppressed,
            },
        )?;
        Ok(())
    }

    /// Deletes runs older than RUN_RETENTION_DAYS except protected, watched and first page runs.
    pub fn cleanup(&self, now: DateTimeOffset, protected_run_ids: &HashSet<i64>) -> Result<()> {
        const EXPIRED_RUNS: &str = "
            SELECT run_id FROM runs
            WHERE created_at < $cutoff
              AND in_latest_page = 0
              AND run_id NOT IN (SELECT value FROM json_each($protectedIds))
              AND run_id NOT IN (SELECT run_id FROM watched_runs)";

        let cutoff = now - TimeSpan::from_days(tuning::RUN_RETENTION_DAYS);
        let cutoff = cutoff.to_utc_round_trip();
        let protected_ids = to_json(protected_run_ids);
        let mut connection = self.lock();
        let transaction = begin(&mut connection)?;
        for table in ["run_attempts", "runs"] {
            transaction.execute(
                &format!("DELETE FROM {table} WHERE run_id IN ({EXPIRED_RUNS});"),
                named_params! {"$cutoff": cutoff, "$protectedIds": protected_ids},
            )?;
        }
        transaction.execute("DELETE FROM notified WHERE run_id NOT IN (SELECT run_id FROM runs);", [])?;
        transaction.commit()?;
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.connection.lock().unwrap()
    }

    fn now_text(&self) -> String {
        self.time.utc_now().to_utc_round_trip()
    }
}

/// BEGIN IMMEDIATE, as Microsoft.Data.Sqlite does; rusqlite's default is DEFERRED.
fn begin(connection: &mut Connection) -> rusqlite::Result<Transaction<'_>> {
    connection.transaction_with_behavior(TransactionBehavior::Immediate)
}

fn upsert_run(
    connection: &Connection,
    run: &RunInfo,
    pull_request_numbers: &BTreeSet<i32>,
    is_latest_page: bool,
    now: &str,
) -> Result<()> {
    // in_latest_page takes the larger value: other sources than the first page keep it.
    let mut statement = connection.prepare_cached(&format!(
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
    statement.execute(named_params! {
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
        "$prNumbers": to_json(pull_request_numbers),
        "$runStartedAt": time_or_null(run.run_started_at),
        "$createdAt": run.created_at.to_utc_round_trip(),
        "$updatedAt": run.updated_at.to_utc_round_trip(),
        "$htmlUrl": run.html_url,
        "$inLatestPage": is_latest_page,
        "$now": now,
    })?;
    Ok(())
}

fn upsert_attempt(connection: &Connection, run: &RunInfo, now: &str) -> Result<()> {
    let completed = category_of(run.status.as_deref(), run.conclusion.as_deref()).is_completed();
    let mut statement = connection.prepare_cached(
        "INSERT INTO run_attempts (run_id, run_attempt, status, conclusion, run_started_at, updated_at, completed_observed_at)
         VALUES ($runId, $runAttempt, $status, $conclusion, $runStartedAt, $updatedAt, $observedAt)
         ON CONFLICT(run_id, run_attempt) DO UPDATE SET
             status = excluded.status,
             conclusion = excluded.conclusion,
             run_started_at = excluded.run_started_at,
             updated_at = excluded.updated_at,
             completed_observed_at = COALESCE(run_attempts.completed_observed_at, excluded.completed_observed_at);",
    )?;
    statement.execute(named_params! {
        "$runId": run.id,
        "$runAttempt": run.run_attempt,
        "$status": run.status,
        "$conclusion": run.conclusion,
        "$runStartedAt": time_or_null(run.run_started_at),
        "$updatedAt": run.updated_at.to_utc_round_trip(),
        "$observedAt": completed.then_some(now),
    })?;
    Ok(())
}

/// A sorted set, so merging is a union.
fn stored_pull_request_numbers(connection: &Connection, run_id: i64) -> Result<BTreeSet<i32>> {
    let mut statement = connection.prepare_cached("SELECT pr_numbers FROM runs WHERE run_id = $runId;")?;
    let json: Option<String> = statement.query_row(named_params! {"$runId": run_id}, |row| row.get(0)).optional()?;
    Ok(json.map(|json| parse_pull_request_numbers(&json).into_iter().collect()).unwrap_or_default())
}

/// Bad text counts as no numbers; the next API response fills them in again.
fn parse_pull_request_numbers(json: &str) -> Vec<i32> {
    serde_json::from_str(json).unwrap_or_default()
}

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

fn read_run(row: &Row<'_>) -> Result<RunInfo> {
    Ok(RunInfo {
        id: row.get("run_id")?,
        repo_id: row.get("repo_id")?,
        workflow_id: row.get("workflow_id")?,
        workflow_name: row.get("workflow_name")?,
        path: row.get("path")?,
        run_number: row.get("run_number")?,
        run_attempt: row.get("run_attempt")?,
        display_title: row.get("display_title")?,
        event: row.get("event")?,
        status: row.get("status")?,
        conclusion: row.get("conclusion")?,
        head_branch: row.get("head_branch")?,
        head_sha: row.get("head_sha")?,
        head_repo_id: row.get("head_repo_id")?,
        head_repo_full_name: row.get("head_repo_full_name")?,
        head_repo_html_url: row.get("head_repo_html_url")?,
        actor_id: row.get("actor_id")?,
        actor_login: row.get("actor_login")?,
        triggering_actor_login: row.get("triggering_actor_login")?,
        pull_request_numbers: parse_pull_request_numbers(&row.get::<_, String>("pr_numbers")?),
        run_started_at: read_time_or_null(row, "run_started_at")?,
        created_at: read_time(row, "created_at")?,
        updated_at: read_time(row, "updated_at")?,
        html_url: row.get("html_url")?,
    })
}

fn read_attempt(row: &Row<'_>) -> Result<RunAttemptRecord> {
    Ok(RunAttemptRecord {
        run_id: row.get("run_id")?,
        attempt: row.get("run_attempt")?,
        status: row.get("status")?,
        conclusion: row.get("conclusion")?,
        run_started_at: read_time_or_null(row, "run_started_at")?,
        updated_at: read_time(row, "updated_at")?,
    })
}

fn read_time(row: &Row<'_>, column: &str) -> Result<DateTimeOffset> {
    parse_time(&row.get::<_, String>(column)?)
}

fn read_time_or_null(row: &Row<'_>, column: &str) -> Result<Option<DateTimeOffset>> {
    let text: Option<String> = row.get(column)?;
    text.map(|text| parse_time(&text)).transpose()
}

fn parse_time(text: &str) -> Result<DateTimeOffset> {
    DateTimeOffset::parse(text).ok_or_else(|| CoreError::Data(format!("not a time: {text}")))
}

fn time_or_null(value: Option<DateTimeOffset>) -> Option<String> {
    value.map(DateTimeOffset::to_utc_round_trip)
}

/// Lists and sets of integers always serialize.
fn to_json<T: serde::Serialize>(values: &T) -> String {
    serde_json::to_string(values).expect("integers serialize")
}
