//! Data/DatabaseInitializer.cs, only creating and upgrading the schema (spec §14.3).
//! Not ported: renaming a corrupt file and rebuilding (SetAside, Discard, Recover…).

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, named_params};

use super::require_text;
use crate::Result;
use crate::tuning;

pub const CURRENT_SCHEMA_VERSION: i64 = 1;

/// Microsoft.Data.Sqlite retries a locked database for 30 seconds by default.
const BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// Creates the file, the folder and missing tables. A corrupt file is an error here.
pub fn ensure(database_path: &str) -> Result<()> {
    require_text(database_path, "database_path")?;
    if let Some(directory) = Path::new(database_path).parent() {
        std::fs::create_dir_all(directory)?;
    }

    let mut connection = open(database_path)?;
    // Reads the header for real: a corrupt file fails here. The pragma returns a row.
    connection.query_row("PRAGMA journal_mode = WAL;", [], |_| Ok(()))?;
    connection.execute_batch(SCHEMA)?;
    create_permissions_table(&mut connection)?;

    let rows: i64 = connection.query_row("SELECT COUNT(*) FROM schema_version;", [], |row| row.get(0))?;
    if rows == 0 {
        connection.execute(
            "INSERT INTO schema_version (version) VALUES ($v);",
            named_params! {"$v": CURRENT_SCHEMA_VERSION},
        )?;
    }
    Ok(())
}

pub(super) fn open(database_path: &str) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
    let connection = Connection::open_with_flags(database_path, flags)?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    Ok(connection)
}

/// The first time repo_permissions is created, drop the cached repo list pages in the same
/// transaction: their ETags would only give a 304 without permissions.
fn create_permissions_table(connection: &mut Connection) -> Result<()> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let exists = transaction
        .query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'repo_permissions';", [], |_| Ok(()))
        .optional()?;
    if exists.is_none() {
        transaction.execute(PERMISSIONS_TABLE, [])?;
        transaction.execute(
            "DELETE FROM http_cache WHERE substr(url, 1, length($prefix)) = $prefix;",
            named_params! {"$prefix": format!("{}/user/repos?", tuning::API_BASE_URL)},
        )?;
    }
    transaction.commit()?;
    Ok(())
}

const PERMISSIONS_TABLE: &str = "
CREATE TABLE IF NOT EXISTS repo_permissions (
    repo_id    INTEGER NOT NULL,
    user_id    INTEGER NOT NULL,
    can_push   INTEGER NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (repo_id, user_id)
);";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL);

CREATE TABLE IF NOT EXISTS account (
    id         INTEGER PRIMARY KEY CHECK (id = 1),
    user_id    INTEGER NOT NULL,
    login      TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS repos (
    repo_id              INTEGER PRIMARY KEY,
    full_name            TEXT NOT NULL,
    name                 TEXT NOT NULL,
    owner_id             INTEGER NOT NULL,
    owner_login          TEXT NOT NULL,
    owner_type           TEXT NOT NULL,
    category             TEXT NOT NULL,
    is_fork              INTEGER NOT NULL,
    is_archived          INTEGER NOT NULL,
    is_disabled          INTEGER NOT NULL,
    is_private           INTEGER NOT NULL,
    default_branch       TEXT NOT NULL,
    html_url             TEXT NOT NULL,
    pushed_at            TEXT NULL,
    workflows_total      INTEGER NULL,
    workflows_active     INTEGER NULL,
    workflows_checked_at TEXT NULL,
    skip_reason          TEXT NULL,
    problem_note         TEXT NULL,
    last_success_at      TEXT NULL,
    missing_rounds       INTEGER NOT NULL DEFAULT 0,
    baseline_t0          TEXT NULL
);

CREATE TABLE IF NOT EXISTS workflows (
    repo_id         INTEGER NOT NULL,
    workflow_id     INTEGER NOT NULL,
    name            TEXT NOT NULL,
    path            TEXT NOT NULL,
    state           TEXT NOT NULL,
    html_url        TEXT NOT NULL,
    seed_checked_at TEXT NULL,
    seed_result     TEXT NULL,
    PRIMARY KEY (repo_id, workflow_id)
);

CREATE TABLE IF NOT EXISTS repo_overrides (
    repo_id        INTEGER PRIMARY KEY,
    muted          INTEGER NOT NULL,
    force_included INTEGER NOT NULL,
    updated_at     TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS http_cache (
    url        TEXT PRIMARY KEY NOT NULL,
    etag       TEXT NULL,
    next_url   TEXT NULL,
    item_ids   TEXT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS runs (
    run_id                 INTEGER PRIMARY KEY,
    repo_id                INTEGER NOT NULL,
    workflow_id            INTEGER NOT NULL,
    workflow_name          TEXT NULL,
    path                   TEXT NOT NULL,
    run_number             INTEGER NOT NULL,
    run_attempt            INTEGER NOT NULL,
    display_title          TEXT NOT NULL,
    event                  TEXT NOT NULL,
    status                 TEXT NULL,
    conclusion             TEXT NULL,
    head_branch            TEXT NULL,
    head_sha               TEXT NOT NULL,
    head_repo_id           INTEGER NOT NULL,
    head_repo_full_name    TEXT NULL,
    head_repo_html_url     TEXT NULL,
    actor_id               INTEGER NULL,
    actor_login            TEXT NULL,
    triggering_actor_login TEXT NULL,
    pr_numbers             TEXT NOT NULL,
    run_started_at         TEXT NULL,
    created_at             TEXT NOT NULL,
    updated_at             TEXT NOT NULL,
    html_url               TEXT NOT NULL,
    in_latest_page         INTEGER NOT NULL DEFAULT 0,
    gone                   INTEGER NOT NULL DEFAULT 0,
    fetched_at             TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_runs_repo ON runs(repo_id);

CREATE TABLE IF NOT EXISTS run_attempts (
    run_id                INTEGER NOT NULL,
    run_attempt           INTEGER NOT NULL,
    status                TEXT NULL,
    conclusion            TEXT NULL,
    run_started_at        TEXT NULL,
    updated_at            TEXT NOT NULL,
    completed_observed_at TEXT NULL,
    PRIMARY KEY (run_id, run_attempt)
);

CREATE TABLE IF NOT EXISTS duration_samples (
    run_id           INTEGER NOT NULL,
    run_attempt      INTEGER NOT NULL,
    repo_id          INTEGER NOT NULL,
    workflow_id      INTEGER NOT NULL,
    duration_seconds REAL NOT NULL,
    completed_at     TEXT NOT NULL,
    PRIMARY KEY (run_id, run_attempt)
);
CREATE INDEX IF NOT EXISTS idx_duration_samples_workflow
    ON duration_samples(repo_id, workflow_id, completed_at);

CREATE TABLE IF NOT EXISTS pull_requests (
    repo_id             INTEGER NOT NULL,
    number              INTEGER NOT NULL,
    head_repo_id        INTEGER NULL,
    head_repo_full_name TEXT NULL,
    head_ref            TEXT NOT NULL,
    head_sha            TEXT NOT NULL,
    html_url            TEXT NOT NULL,
    fetched_at          TEXT NOT NULL,
    PRIMARY KEY (repo_id, number)
);

CREATE TABLE IF NOT EXISTS pr_seed (
    repo_id    INTEGER NOT NULL,
    head_sha   TEXT NOT NULL,
    checked_at TEXT NOT NULL,
    PRIMARY KEY (repo_id, head_sha)
);

CREATE TABLE IF NOT EXISTS notified (
    run_id      INTEGER NOT NULL,
    run_attempt INTEGER NOT NULL,
    conclusion  TEXT NOT NULL,
    kind        TEXT NULL,
    notified_at TEXT NOT NULL,
    suppressed  INTEGER NOT NULL,
    PRIMARY KEY (run_id, run_attempt, conclusion)
);

CREATE TABLE IF NOT EXISTS watched_runs (
    run_id     INTEGER PRIMARY KEY,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS status_snapshot (
    id                  INTEGER PRIMARY KEY CHECK (id = 1),
    written_at          TEXT NOT NULL,
    heartbeat_at        TEXT NOT NULL,
    stopped_at          TEXT NULL,
    app_version         TEXT NOT NULL,
    status_json         TEXT NOT NULL,
    refresh_started_seq INTEGER NOT NULL,
    refresh_done_seq    INTEGER NOT NULL,
    refresh_partial     INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS pending_reruns (
    run_id       INTEGER PRIMARY KEY,
    repo_id      INTEGER NOT NULL,
    prev_attempt INTEGER NOT NULL,
    requested_at TEXT NOT NULL,
    notify       INTEGER NOT NULL
);
";
