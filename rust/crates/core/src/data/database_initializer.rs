//! 建立與升級 cache.db（DatabaseInitializer.cs；spec §14.3），檔案損毀時改名保留後重建（同 SAM）。
//!
//! 留檔規則：編號備份（`cache.db.corrupt-<時間戳>[-序號].bak`）最多 [`tuning::MAX_CORRUPT_BACKUPS`] 份，滿了改名到固定檔名
//! `cache.db.corrupt-latest.bak`，覆寫上一次的這個檔（[`set_aside`]）。程式絕不刪、不覆寫任何編號備份；只會刪目前路徑的 cache.db
//! 與它的附屬檔（[`discard`]，只有持續損毀的重試會用），或主檔已經不在時留下的附屬檔（[`set_aside`]），或覆寫 latest 與它的附屬檔。

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, named_params};

use super::{DatabaseInitResult, require_path, sqlite, status_snapshot_reader};
use crate::error::attempt;
use crate::time::{DateTimeOffset, TimeProvider, TimeSpan};
use crate::{CoreError, Result, hook_scope, tuning};

pub const CURRENT_SCHEMA_VERSION: i64 = 1;

/// 編號備份滿額之後用的固定後綴：`cache.db.corrupt-latest.bak`，每次覆寫。
const LATEST_BACKUP_SUFFIX: &str = ".corrupt-latest.bak";

/// 編號備份的檔名依序是：資料庫檔名、這一段、時間戳、`-序號`（同一秒的第二份起才有）、副檔名。
const NUMBERED_BACKUP_INFIX: &str = ".corrupt-";
const BACKUP_EXTENSION: &str = ".bak";

/// 時間戳 `yyyyMMddHHmmss` 的長度（spec §14.3）。
const BACKUP_TIMESTAMP_LENGTH: usize = 14;

/// 同一秒內第二次損毀時，備份檔名從這個序號開始加。
const FIRST_DUPLICATE_BACKUP_NUMBER: u32 = 2;

const SIDECAR_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// 確保資料庫可用。檔案不存在就建立；檔案損毀就改名保留後重建（[`recover`]），這條路不刪主檔與編號備份，滿額時覆寫 latest、清掉它舊的附屬檔。
/// `time` 只用來產生損毀備份檔名（本地時間）。
pub fn ensure(database_path: &Path, time: &dyn TimeProvider) -> Result<DatabaseInitResult> {
    require_path(database_path)?;
    if let Some(directory) = directory_of(database_path)? {
        fs::create_dir_all(&directory).map_err(|error| with_path(error, &directory))?;
    }

    match create_schema(database_path) {
        Ok(()) => Ok(DatabaseInitResult { recovered_from_corruption: false, backup_path: None }),
        // 走到這裡代表檔案存在但不是可用的 SQLite 資料庫（或內容毀損）。
        // 保留原檔供日後搶救，重建一個空白資料庫讓程式還能用；快取丟了只會重抓。
        Err(error) if error.is_database_corruption() && database_path.is_file() => recover(database_path, time),
        Err(error) => Err(error),
    }
}

/// 把損毀的資料庫改名保留（[`set_aside`]），重建空白資料庫（[`rebuild`]）。
/// `ensure` 不做完整檢查，內容的損毀要到讀寫時才發現，那時由 `MonitorEngine` 依留檔規則呼叫 [`set_aside`] 或 [`discard`]，
/// 再呼叫 [`rebuild`]（spec §15）。`time` 只用來產生備份檔名（本地時間）。
pub fn recover(database_path: &Path, time: &dyn TimeProvider) -> Result<DatabaseInitResult> {
    let backup_path = set_aside(database_path, time)?;
    rebuild(database_path)?;
    Ok(DatabaseInitResult { recovered_from_corruption: true, backup_path })
}

/// 把損毀的資料庫連同附屬檔改名保留：編號備份未滿 [`tuning::MAX_CORRUPT_BACKUPS`] 份時用編號檔名，滿了就改名到 latest，覆寫上一次的 latest。
/// 任何一步失敗都回錯誤（例如別的程式開著）：`MonitorEngine` 退避後重試，App 啟動時（[`ensure`]）顯示錯誤後結束。
///
/// 回傳備份的完整路徑；主檔已經不在、沒有東西可以保留時回 `None`。
pub fn set_aside(database_path: &Path, time: &dyn TimeProvider) -> Result<Option<PathBuf>> {
    hook_scope!("SetAside");
    require_path(database_path)?;

    // 連線池裡閒置的連線還抓著檔案握柄，不釋放就改不了名。
    sqlite::clear_all_pools();

    // 上一次改名成功、create_schema 失敗而且沒留下新檔：只剩殘留的附屬檔，留著會讓重建再次失敗。
    if !database_path.is_file() {
        delete_sidecars(database_path)?;
        return Ok(None);
    }

    // 先確認搬得動：別的程式開著時什麼都不動，附屬檔不會和主檔分開。
    ensure_sidecars_not_in_use(database_path, Access::Read)?;
    ensure_not_in_use(database_path, Access::Read)?;

    if count_backups(database_path)? >= tuning::MAX_CORRUPT_BACKUPS {
        return overwrite_latest(database_path).map(Some);
    }

    let backup_path = next_backup_path(database_path, time.local_now());
    move_with_sidecars(database_path, &backup_path, false)?;
    Ok(Some(backup_path))
}

/// 重建空白資料庫。呼叫前舊檔要已經離開這個路徑（[`set_aside`] 或 [`discard`]）。
pub fn rebuild(database_path: &Path) -> Result<()> {
    create_schema(database_path)
}

/// 磁碟上有幾份程式產生的編號備份。latest、使用者自己命名的檔案、備份的附屬檔都不算。資料夾不存在時是 0。
pub fn count_backups(database_path: &Path) -> Result<usize> {
    let Some(directory) = directory_of(database_path)?.filter(|directory| directory.is_dir()) else {
        return Ok(0);
    };
    let Some(database_name) = database_path.file_name().and_then(|name| name.to_str()) else {
        return Ok(0);
    };

    let mut count = 0;
    for entry in fs::read_dir(&directory).map_err(|error| with_path(error, &directory))? {
        let entry = entry?;
        let is_backup = entry.file_name().to_str().is_some_and(|name| is_numbered_backup(name, database_name));
        if is_backup && !entry.file_type()?.is_dir() {
            count += 1;
        }
    }
    Ok(count)
}

/// 程式產生的編號備份：資料庫檔名接 `.corrupt-<時間戳>.bak` 或 `.corrupt-<時間戳>-<序號>.bak`（[`next_backup_path`]）。
/// 只認 ASCII 數字；整個檔名都要符合，擋掉 `.bak-wal` 這類附屬檔。使用者自己命名的檔案與 latest 都不算。
fn is_numbered_backup(file_name: &str, database_name: &str) -> bool {
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let Some(stamp) = file_name
        .strip_prefix(database_name)
        .and_then(|rest| rest.strip_prefix(NUMBERED_BACKUP_INFIX))
        .and_then(|rest| rest.strip_suffix(BACKUP_EXTENSION))
    else {
        return false;
    };
    let (stamp, number) = match stamp.split_once('-') {
        Some((stamp, number)) => (stamp, Some(number)),
        None => (stamp, None),
    };
    stamp.len() == BACKUP_TIMESTAMP_LENGTH && is_number(stamp) && number.is_none_or(is_number)
}

/// 用唯讀、不進連線池的連線查 repo_overrides 有沒有資料列（靜音與強制納入，spec §14.3）。不會建立主檔；主檔存在時 SQLite 可能在旁邊留下
/// -shm 與空的 -wal，之後改名或刪除時會一起處理。
/// 檔案不存在、表不存在、損毀、鎖定等任何錯誤都回 `false`：呼叫端只有在記憶體旗標說「這個程序自己建的而且沒設過」時才問，這裡只是多一層確認。
pub fn has_override_rows(database_path: &Path) -> bool {
    attempt(|| {
        // 遇到鎖定不多等（實際是逾時的下限 1 秒）：判斷不出來就當沒有，接著刪檔也會因為別的程式開著而失敗、走退避。
        let connection = status_snapshot_reader::open(database_path, TimeSpan::ZERO)?;
        Ok(connection.prepare("SELECT 1 FROM repo_overrides LIMIT 1;")?.exists([])?)
    })
    .unwrap_or(false)
}

/// 這份損毀的資料庫可以不留檔直接丟棄：磁碟上至少已有 1 份編號備份，而且讀不到 repo_overrides 的資料列。
/// 呼叫端只有在記憶體旗標說「這個程序自己建的而且沒設過」時才問它（`MonitorEngine`）。
pub fn is_discardable(database_path: &Path) -> Result<bool> {
    Ok(count_backups(database_path)? > 0 && !has_override_rows(database_path))
}

/// 刪掉目前路徑的資料庫與它的附屬檔，不動任何備份。對不存在的檔不是錯誤，部分成功後重試可以接著做；別的程式開著時回錯誤，由呼叫端退避後重試。
pub fn discard(database_path: &Path) -> Result<()> {
    // 連線池裡閒置的連線還抓著檔案握柄，不釋放就刪不掉。
    sqlite::clear_all_pools();
    delete_file(database_path)?;
    delete_sidecars(database_path)
}

/// WAL / journal 殘檔改名為同名加後綴，主檔最後才改名為 `backup_path`；殘檔會讓重建再次失敗。
/// 主檔最後才走：別的程式在檢查之後才開著附屬檔時 cache.db 還在，下一次重試搬的還是這份資料，不會把路徑上新建的空檔留成備份或蓋掉 latest。
/// 主檔在檢查之後才搬不動時，已經搬走的附屬檔會和它分開，只損失 WAL：編號路徑留下孤兒附屬檔；latest 在下一次重試之前是舊主檔配新 WAL，
/// 重試時清掉這份 WAL（舊主檔本來就要被蓋掉）。
/// 無效的殘檔通常在開啟失敗或關閉連線時已被 SQLite 自己清掉，這裡搬走的是它留下來的。
///
/// `overwrite`：主檔的目的地已有舊檔時覆寫（latest）。附屬檔一律覆寫。
pub fn move_with_sidecars(database_path: &Path, backup_path: &Path, overwrite: bool) -> Result<()> {
    for suffix in SIDECAR_SUFFIXES {
        let sidecar = append(database_path, suffix);
        if sidecar.is_file() {
            move_file(&sidecar, &append(backup_path, suffix), true)?;
        }
    }
    move_file(database_path, backup_path, overwrite)
}

/// 同一秒內再次損毀時不覆蓋前一份備份，改加序號。
fn next_backup_path(database_path: &Path, local_now: DateTimeOffset) -> PathBuf {
    let at = local_now.civil();
    let stamp = format!("{:04}{:02}{:02}{:02}{:02}{:02}", at.year, at.month, at.day, at.hour, at.minute, at.second);
    let with_number =
        |number: &str| append(database_path, &format!("{NUMBERED_BACKUP_INFIX}{stamp}{number}{BACKUP_EXTENSION}"));

    let mut candidate = with_number("");
    let mut number = FIRST_DUPLICATE_BACKUP_NUMBER;
    while candidate.is_file() {
        candidate = with_number(&format!("-{number}"));
        number += 1;
    }
    candidate
}

/// 主檔與附屬檔改名到 latest。主檔與它的附屬檔呼叫端確認過；這裡先確認 latest 與它的附屬檔蓋得過去，再清掉舊的附屬檔（舊 WAL 不能配上新主檔）。
fn overwrite_latest(database_path: &Path) -> Result<PathBuf> {
    let latest = append(database_path, LATEST_BACKUP_SUFFIX);
    ensure_not_in_use(&latest, Access::ReadWrite)?;
    ensure_sidecars_not_in_use(&latest, Access::ReadWrite)?;
    delete_sidecars(&latest)?;

    move_with_sidecars(database_path, &latest, true)?;

    Ok(latest)
}

// ── 檔案（C# 的 FileStream、File.Move、File.Delete）──────────────────

/// 要被蓋掉的目的地用 `ReadWrite`，唯讀的檔也擋下來；來源用 `Read`，唯讀的檔照樣搬得動。
#[derive(Clone, Copy)]
enum Access {
    Read,
    ReadWrite,
}

/// 檔案存在時要能獨占打開，否則回錯誤、什麼都不動。比改名嚴格：允許刪除的握柄（FILE_SHARE_DELETE）搬得動也會擋下來，放開之後下一次重試才搬。
fn ensure_not_in_use(path: &Path, access: Access) -> Result<()> {
    if path.is_file() {
        let mut options = OpenOptions::new();
        options.read(true).write(matches!(access, Access::ReadWrite));
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FileShare.None：別人有任何握柄就打不開。
            options.share_mode(0);
        }
        options.open(path).map_err(|error| with_path(error, path))?;
    }
    Ok(())
}

/// 每個現存的附屬檔都要能獨占打開，否則回錯誤、什麼都不動。
fn ensure_sidecars_not_in_use(database_path: &Path, access: Access) -> Result<()> {
    SIDECAR_SUFFIXES.iter().try_for_each(|suffix| ensure_not_in_use(&append(database_path, suffix), access))
}

/// `File.Move`。std 的 rename 在 Windows 上比較寬鬆：目的地是唯讀，或是別的程式開著但允許刪除時，會改用另一種方式蓋過去；
/// 沒有「不覆寫」的選項，連資料夾也會搬。這幾種都先擋下來，和 C# 版在同樣的情況下失敗。
fn move_file(from: &Path, to: &Path, overwrite: bool) -> Result<()> {
    if !from.is_file() {
        return Err(with_path(io::ErrorKind::NotFound.into(), from));
    }
    match fs::symlink_metadata(to) {
        Ok(_) if !overwrite => return Err(with_path(io::ErrorKind::AlreadyExists.into(), to)),
        Ok(existing) if existing.is_dir() => return Err(with_path(io::ErrorKind::PermissionDenied.into(), to)),
        Ok(_) => ensure_not_in_use(to, Access::ReadWrite)?,
        Err(_) => {}
    }
    fs::rename(from, to).map_err(|error| with_path(error, from))
}

/// `File.Delete`：檔案不存在不是錯誤，資料夾不存在才是。std 的 remove_file 在 Windows 上連唯讀的檔也會刪，先擋下來。
fn delete_file(path: &Path) -> Result<()> {
    if cfg!(windows) && fs::symlink_metadata(path).is_ok_and(|file| file.permissions().readonly()) {
        return Err(with_path(io::ErrorKind::PermissionDenied.into(), path));
    }
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound && directory_of(path)?.is_none_or(|it| it.is_dir()) => {
            Ok(())
        }
        result => result.map_err(|error| with_path(error, path)),
    }
}

fn delete_sidecars(database_path: &Path) -> Result<()> {
    SIDECAR_SUFFIXES.iter().try_for_each(|suffix| delete_file(&append(database_path, suffix)))
}

/// 檔名後面直接接上文字，不當成副檔名處理。
fn append(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    name.into()
}

/// 所在的資料夾；磁碟的根目錄沒有上一層。
fn directory_of(path: &Path) -> Result<Option<PathBuf>> {
    Ok(std::path::absolute(path)?.parent().map(Path::to_owned))
}

/// 檔案的錯誤帶上路徑，記錄裡才看得出是哪一個檔（.NET 的訊息本來就有）。
fn with_path(error: io::Error, path: &Path) -> CoreError {
    CoreError::Io(io::Error::new(error.kind(), format!("{}：{error}", path.display())))
}

// ── 資料表 ────────────────────────────────────────────────────────

fn create_schema(database_path: &Path) -> Result<()> {
    let mut connection = sqlite::open(database_path)?;

    // 先做一次真正會讀到 header 的操作，損毀檔會在這裡就回錯誤。這個 pragma 會回一列。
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

/// 第一次建立 repo_permissions 時（建立前先查這張表在不在），同一個交易刪掉 repo 清單所有分頁的快取（第二階段 spec §4.1「升級時的一次性重抓」）：
/// 第一階段存下的 ETag 只會換來 304，讀不到 permissions；刪掉之後下一次抓清單就會拿到完整回應。表已經存在就什麼都不做。
///
/// 快取鍵是完整網址（`github::client`），清單 A、B、探測與 Link 給的第 2 頁以後都以 `/user/repos?` 開頭（E2）。
/// 用 substr 逐字比對，同 `CacheRepository` 的前綴刪除。
fn create_permissions_table(connection: &mut sqlite::PooledConnection) -> Result<()> {
    let transaction = connection.begin()?;
    if !permissions_table_exists(&transaction)? {
        transaction.execute(PERMISSIONS_TABLE, [])?;
        transaction.execute(
            "DELETE FROM http_cache WHERE substr(url, 1, length($prefix)) = $prefix;",
            named_params! {"$prefix": format!("{}/user/repos?", tuning::API_BASE_URL)},
        )?;
    }
    transaction.commit()?;
    Ok(())
}

fn permissions_table_exists(connection: &Connection) -> Result<bool> {
    Ok(connection
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'repo_permissions';")?
        .exists([])?)
}

const PERMISSIONS_TABLE: &str = "
CREATE TABLE IF NOT EXISTS repo_permissions (
    repo_id    INTEGER NOT NULL,
    user_id    INTEGER NOT NULL,
    can_push   INTEGER NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (repo_id, user_id)
);";

/// 欄位對照 spec §14.3；時間一律是 UTC ISO 8601 文字，整數 id 都是 int64。
/// repos.name 與 runs.path 不在 spec 的「主要欄位」裡，但 `RepoInfo`／`RunInfo` 需要它們才能完整往返。
/// 最後兩張是第二階段 spec §10.2 新增的表：第一階段的 DB 第一次被開啟時補建，不升 schema 版本；
/// pending_reruns 多一個 repo_id（計畫的差異表第 2 列）。repo_permissions 另外建，見 [`create_permissions_table`]。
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
