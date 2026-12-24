//! DatabaseInitializerTests.cs。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use iigy_core::CoreError;
use iigy_core::data::database_initializer::{
    self, CURRENT_SCHEMA_VERSION, count_backups, discard, has_override_rows, is_discardable, move_with_sidecars,
    rebuild, recover, set_aside,
};
use iigy_core::data::{CacheRepository, DatabaseInitResult, clear_all_pools};
use iigy_core::github::HttpCacheEntry;
use iigy_core::models::{AccountInfo, RepoOverride};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::tuning;
use iigy_test_support::{ManualClock, TAIPEI, TempWorkspace};

use super::support::{
    PHASE_TWO_TABLES, at, connect, corrupt_table, create_phase_one_database, execute, garble_first_page, scalar_text,
};

/// P1 §14.3 的 13 張表加上第二階段 spec §10.2 的三張，依名稱排序。
const ALL_TABLES: [&str; 16] = [
    "account",
    "duration_samples",
    "http_cache",
    "notified",
    "pending_reruns",
    "pr_seed",
    "pull_requests",
    "repo_overrides",
    "repo_permissions",
    "repos",
    "run_attempts",
    "runs",
    "schema_version",
    "status_snapshot",
    "watched_runs",
    "workflows",
];

/// 清單 A、B 與探測 A、B 的第 1 頁（快取鍵是完整網址，同 `github::api` 組的），加上 Link header 給的第 2 頁。
const REPO_LIST_CACHE_URLS: [&str; 5] = [
    "https://api.github.com/user/repos?affiliation=owner,organization_member&per_page=100",
    "https://api.github.com/user/repos?affiliation=collaborator&per_page=100",
    "https://api.github.com/user/repos?affiliation=owner,organization_member&sort=pushed&per_page=100",
    "https://api.github.com/user/repos?affiliation=collaborator&sort=pushed&per_page=100",
    "https://api.github.com/user/repos?affiliation=owner%2Corganization_member&per_page=100&page=2",
];

const SIDECAR_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

const LATEST_BACKUP_SUFFIX: &str = ".corrupt-latest.bak";

/// docs/behavior.zh-TW.md 與 spec §14.3 寫的數字，故意不用 `tuning::MAX_CORRUPT_BACKUPS`：常數改了，文件也要跟著改。
const DOCUMENTED_NUMBERED_BACKUPS: usize = 5;

fn start() -> DateTimeOffset {
    at((2026, 10, 24), (2, 3, 4))
}

fn ensure(database: &Path) -> Result<DatabaseInitResult, CoreError> {
    database_initializer::ensure(database, &*ManualClock::new(start()))
}

fn set_aside_at_start(database: &Path) -> Result<Option<PathBuf>, CoreError> {
    set_aside(database, &*ManualClock::new(start()))
}

fn repository(database: &Path) -> CacheRepository {
    CacheRepository::new(database, ManualClock::new(start()))
}

fn mute(database: &Path) {
    repository(database).set_override(1001, RepoOverride { muted: true, force_included: false }).unwrap();
}

/// 檔名後面直接接上文字。
fn with(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn write(path: impl AsRef<Path>, content: &str) {
    fs::write(path, content).unwrap();
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap()
}

fn latest_backup(database: &Path) -> PathBuf {
    with(database, LATEST_BACKUP_SUFFIX)
}

/// 資料夾裡檔名以 `cache.db.corrupt-` 開頭的檔案。
fn backup_files(workspace: &TempWorkspace) -> Vec<String> {
    let names = fs::read_dir(workspace.root()).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
    names.filter(|name| name.starts_with("cache.db.corrupt-")).collect()
}

/// 放 `count` 份編號備份（各帶一個 -wal），內容各不相同。回傳每個檔案的路徑與內容，給 [`assert_unchanged`] 比對。
fn add_numbered_backups(database: &Path, count: usize) -> BTreeMap<PathBuf, String> {
    let mut files = BTreeMap::new();
    for number in 0..count {
        // Start 的前一天 02:03 起，一份隔一分鐘。
        let backup = with(database, &format!(".corrupt-2026102302{:02}04.bak", 3 + number));
        for path in [backup.clone(), with(&backup, "-wal")] {
            let content = path.file_name().unwrap().to_str().unwrap().to_owned();
            write(&path, &content);
            files.insert(path, content);
        }
    }
    files
}

fn assert_unchanged(files: &BTreeMap<PathBuf, String>) {
    for (path, content) in files {
        assert_eq!(&read(path), content, "{}", path.display());
    }
}

fn schema_versions(database: &Path) -> Vec<i64> {
    let connection = connect(database);
    let mut statement = connection.prepare("SELECT version FROM schema_version;").unwrap();
    statement.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
}

fn table_names(database: &Path) -> Vec<String> {
    let connection = connect(database);
    let sql = "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name;";
    let mut statement = connection.prepare(sql).unwrap();
    statement.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
}

fn cached(url: &str, etag: &str) -> HttpCacheEntry {
    HttpCacheEntry { url: url.to_owned(), etag: Some(etag.to_owned()), next_url: None, item_ids: Some(vec![2001]) }
}

fn etag(repository: &CacheRepository, url: &str) -> Option<String> {
    repository.get(url).unwrap().and_then(|entry| entry.etag)
}

fn octocat() -> AccountInfo {
    AccountInfo { user_id: 42, login: "octocat".to_owned() }
}

#[test]
fn 首次建立時會產生資料庫檔且不視為復原() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();

    let result = ensure(&database).unwrap();

    assert_eq!(result, DatabaseInitResult { recovered_from_corruption: false, backup_path: None });
    assert!(database.is_file());
}

#[test]
fn 目錄不存在時會自動建立() {
    let workspace = TempWorkspace::new();
    let nested = workspace.root().join("a").join("b").join("cache.db");

    ensure(&nested).unwrap();

    assert!(nested.is_file());
}

#[test]
fn 對既有資料庫重複初始化不會遺失資料() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&database).unwrap();
    let repository = repository(&database);
    repository.save_account(&octocat()).unwrap();
    mute(&database);

    let result = ensure(&database).unwrap();

    assert!(!result.recovered_from_corruption);
    assert_eq!(repository.get_account().unwrap(), Some(octocat()));
    assert!(repository.get_overrides().unwrap()[&1001].muted);
}

#[test]
fn 資料庫檔損毀時會改名保留原檔並重建可用的空白資料庫() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    write(&database, "這不是 SQLite 檔，是使用者誤蓋上去的垃圾內容");

    let result = ensure(&database).unwrap();

    assert!(result.recovered_from_corruption);
    assert!(read(result.backup_path.unwrap()).contains("這不是 SQLite 檔"));

    // 重建後必須真的能用
    let repository = repository(&database);
    repository.save_account(&octocat()).unwrap();
    assert_eq!(repository.get_account().unwrap(), Some(octocat()));
}

#[test]
fn 改名時wal等附屬檔跟著主檔一起搬走() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    let backup = with(&database, ".corrupt-20261024100304.bak");
    write(&database, "主檔");
    write(with(&database, "-wal"), "wal");
    write(with(&database, "-journal"), "journal");

    move_with_sidecars(&database, &backup, false).unwrap();

    assert_eq!(read(&backup), "主檔");
    assert_eq!(read(with(&backup, "-wal")), "wal");
    assert_eq!(read(with(&backup, "-journal")), "journal");
    // 不存在的附屬檔直接略過
    assert!(!with(&backup, "-shm").exists());
    for suffix in ["", "-wal", "-journal"] {
        assert!(!with(&database, suffix).exists(), "{suffix}");
    }
}

/// 主檔最後才離開路徑：附屬檔搬不動時 cache.db 還在，下一次重試搬的還是這份資料，不會是路徑上新建的空檔。
/// 編號備份與 latest 共用這個方法。目的地放資料夾讓改名失敗，不靠 Windows 的檔案共用規則。
#[test]
fn 附屬檔搬不動時主檔留在原地() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    let backup = with(&database, ".corrupt-20261024100304.bak");
    write(&database, "主檔");
    write(with(&database, "-wal"), "wal");
    fs::create_dir(with(&backup, "-wal")).unwrap();

    assert!(move_with_sidecars(&database, &backup, false).is_err());

    assert_eq!(read(&database), "主檔");
    assert_eq!(read(with(&database, "-wal")), "wal");
    assert!(!backup.exists());
}

#[test]
fn 損毀時舊的wal等附屬檔不會留在重建的資料庫旁() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    write(&database, "垃圾主檔");
    for suffix in SIDECAR_SUFFIXES {
        write(with(&database, suffix), &format!("垃圾{suffix}"));
    }

    let result = ensure(&database).unwrap();
    clear_all_pools();

    // 無效的殘檔可能已被 SQLite 自己清掉；沒清掉的必須跟著備份檔改名，不能留在原處
    assert!(result.recovered_from_corruption);
    for suffix in SIDECAR_SUFFIXES {
        let leftover = with(&database, suffix);
        assert!(!leftover.exists() || fs::read(&leftover).unwrap() != format!("垃圾{suffix}").as_bytes(), "{suffix}");
    }
    assert_eq!(schema_versions(&database), [CURRENT_SCHEMA_VERSION]);
}

#[test]
fn 備份檔名用time_provider的本地時間() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    write(&database, "垃圾內容");
    // 02:03:04Z 在台北是 10:03:04
    let clock = ManualClock::with_offset(start(), TAIPEI);

    let result = database_initializer::ensure(&database, &*clock).unwrap();

    assert_eq!(result.backup_path, Some(with(&database, ".corrupt-20261024100304.bak")));
}

#[test]
fn 同一秒內再次損毀時備份檔名不衝突也不覆蓋舊備份() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();

    write(&database, "第一次的垃圾");
    let first = ensure(&database).unwrap().backup_path.unwrap();
    clear_all_pools();
    fs::remove_file(&database).unwrap();
    write(&database, "第二次的垃圾");
    let second = ensure(&database).unwrap();

    assert!(second.recovered_from_corruption);
    let second = second.backup_path.unwrap();
    assert_ne!(first, second);
    assert_eq!(read(first), "第一次的垃圾");
    assert_eq!(read(second), "第二次的垃圾");
}

#[test]
fn 檔頭正確但內容毀損時也會復原() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&database).unwrap();
    clear_all_pools();
    let mut content = fs::read(&database).unwrap();
    garble_first_page(&mut content);
    fs::write(&database, content).unwrap();
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(with(&database, suffix));
    }

    let result = ensure(&database).unwrap();

    assert!(result.recovered_from_corruption);
    assert_eq!(schema_versions(&database), [CURRENT_SCHEMA_VERSION]);
}

#[test]
fn 執行中發現損毀時recover改名保留原檔並重建空白資料庫() {
    // ensure 不做完整檢查，內容的損毀要到讀寫時才發現；那時 MonitorEngine 依留檔規則呼叫 set_aside 或 discard，
    // 再 rebuild（spec §15）；recover 等於 set_aside 加 rebuild。
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&database).unwrap();
    let repository = repository(&database);
    repository.save_account(&octocat()).unwrap();
    let clock = ManualClock::with_offset(start(), TAIPEI);

    let result = recover(&database, &*clock).unwrap();

    assert!(result.recovered_from_corruption);
    let backup = result.backup_path.unwrap();
    assert_eq!(backup, with(&database, ".corrupt-20261024100304.bak"));
    assert_eq!(scalar_text(&backup, "SELECT login FROM account;").as_deref(), Some("octocat"));
    assert_eq!(repository.get_account().unwrap(), None);
    assert_eq!(schema_versions(&database), [CURRENT_SCHEMA_VERSION]);
}

#[test]
fn 不是損毀的開啟錯誤直接丟出且不改名() {
    let workspace = TempWorkspace::new();
    // 路徑被資料夾佔住：SQLite 回 CANTOPEN，不是檔案壞掉，不能把它當損毀改名。
    let database = workspace.paths().cache_db_path();
    fs::create_dir(&database).unwrap();

    assert!(matches!(ensure(&database), Err(CoreError::Sqlite(_))));

    assert!(database.is_dir());
    assert!(backup_files(&workspace).is_empty());
}

#[test]
fn 路徑為空字串時丟出參數例外() {
    assert!(matches!(ensure(Path::new("   ")), Err(CoreError::Argument(_))));
    assert!(matches!(set_aside_at_start(Path::new("")), Err(CoreError::Argument(_))));
}

#[test]
fn 建立spec列出的所有資料表() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();

    ensure(&database).unwrap();

    assert_eq!(table_names(&database), ALL_TABLES);
}

#[test]
fn 第一階段的資料庫開啟後補建三張表而且版本仍是1() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    create_phase_one_database(&workspace);
    let repository = repository(&database);
    repository.save_account(&octocat()).unwrap();
    let phase_one: Vec<&str> = ALL_TABLES.into_iter().filter(|table| !PHASE_TWO_TABLES.contains(table)).collect();
    assert_eq!(table_names(&database), phase_one);

    let result = ensure(&database).unwrap();

    // 新增資料表不升 schema 版本（第二階段 spec §10.2），第一階段的資料原封不動。
    assert!(!result.recovered_from_corruption);
    assert_eq!(table_names(&database), ALL_TABLES);
    assert_eq!(schema_versions(&database), [1]);
    assert_eq!(repository.get_account().unwrap(), Some(octocat()));
}

#[test]
fn 第一次建立repo_permissions時刪掉repo清單的快取() {
    // 第一階段存下的 ETag 只會換來 304，讀不到 permissions；建表的那一次刪掉清單 A、B 所有分頁的快取（第二階段 spec §4.1）。
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    create_phase_one_database(&workspace);
    let repository = repository(&database);
    for url in REPO_LIST_CACHE_URLS {
        repository.put_cache(&cached(url, "W/\"list\"")).unwrap();
    }

    ensure(&database).unwrap();

    for url in REPO_LIST_CACHE_URLS {
        assert_eq!(repository.get(url).unwrap(), None, "{url}");
    }
}

#[test]
fn 第二次初始化不再刪repo清單的快取() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();

    // 全新的資料庫：repo_permissions 在這一次建立，之後只判斷這一次。
    ensure(&database).unwrap();
    let repository = repository(&database);
    for url in REPO_LIST_CACHE_URLS {
        repository.put_cache(&cached(url, "W/\"list\"")).unwrap();
    }

    ensure(&database).unwrap();

    for url in REPO_LIST_CACHE_URLS {
        assert_eq!(etag(&repository, url).as_deref(), Some("W/\"list\""), "{url}");
    }
}

#[test]
fn 其他網址的快取不受影響() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    create_phase_one_database(&workspace);
    let repository = repository(&database);
    let others = [
        "https://api.github.com/user",
        "https://api.github.com/repos/octo-org/sample-app/actions/runs?per_page=30",
        "https://api.github.com/repos/octo-org/sample-app/pulls?state=open&per_page=100",
        // 開頭同樣是 /user/repos，但不是 repo 清單
        "https://api.github.com/user/repository_invitations?per_page=100",
    ];
    for url in others.into_iter().chain(REPO_LIST_CACHE_URLS) {
        repository.put_cache(&cached(url, "W/\"keep\"")).unwrap();
    }

    ensure(&database).unwrap();

    for url in others {
        assert_eq!(etag(&repository, url).as_deref(), Some("W/\"keep\""), "{url}");
    }
    for url in REPO_LIST_CACHE_URLS {
        assert_eq!(repository.get(url).unwrap(), None, "{url}");
    }
}

#[test]
fn 重複初始化後schema_version仍只有一筆且為目前版本() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();

    for _ in 0..3 {
        ensure(&database).unwrap();
    }

    assert_eq!(schema_versions(&database), [CURRENT_SCHEMA_VERSION]);
}

#[test]
fn journal_mode是wal() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();

    ensure(&database).unwrap();

    assert_eq!(scalar_text(&database, "PRAGMA journal_mode;").as_deref(), Some("wal"));
}

// ── 備份的上限與丟棄（spec §14.3、§15）─────────────────────────────

#[test]
fn 編號備份未滿上限時set_aside用編號檔名() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    let existing = add_numbered_backups(&database, tuning::MAX_CORRUPT_BACKUPS - 1);
    write(&database, "這次的損毀檔");
    write(with(&database, "-wal"), "這次的 wal");

    let backup = set_aside(&database, &*ManualClock::with_offset(start(), TAIPEI)).unwrap().unwrap();

    assert_eq!(backup, with(&database, ".corrupt-20261024100304.bak"));
    assert_eq!(read(&backup), "這次的損毀檔");
    assert_eq!(read(with(&backup, "-wal")), "這次的 wal");
    assert!(!database.exists());
    assert!(!with(&database, "-wal").exists());
    assert!(!latest_backup(&database).exists());
    assert_eq!(count_backups(&database).unwrap(), tuning::MAX_CORRUPT_BACKUPS);
    assert_unchanged(&existing);
}

/// latest 不算名額：編號還有空位時不能動它。
#[test]
fn 編號備份未滿而且已有latest時用編號檔名latest不動() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    let latest = latest_backup(&database);
    let existing = add_numbered_backups(&database, tuning::MAX_CORRUPT_BACKUPS - 1);
    write(&latest, "舊的 latest");
    write(&database, "這次的損毀檔");

    let backup = set_aside_at_start(&database).unwrap().unwrap();

    assert_ne!(backup, latest);
    assert_eq!(read(backup), "這次的損毀檔");
    assert_eq!(read(latest), "舊的 latest");
    assert_eq!(count_backups(&database).unwrap(), tuning::MAX_CORRUPT_BACKUPS);
    assert_unchanged(&existing);
}

#[test]
fn 編號備份滿額時改名到latest再一次就覆寫而且舊的附屬檔被清掉() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    let latest = latest_backup(&database);
    let existing = add_numbered_backups(&database, tuning::MAX_CORRUPT_BACKUPS);

    write(&database, "第一次");
    write(with(&database, "-wal"), "第一次 wal");
    write(with(&database, "-shm"), "第一次 shm");
    assert_eq!(set_aside_at_start(&database).unwrap().as_ref(), Some(&latest));
    assert_eq!(read(&latest), "第一次");
    assert_eq!(read(with(&latest, "-wal")), "第一次 wal");
    assert_eq!(read(with(&latest, "-shm")), "第一次 shm");

    // 這一次沒有 -wal、-shm：latest 舊的同名附屬檔要清掉，舊 WAL 不能配上新的主檔。
    write(&database, "第二次");
    write(with(&database, "-journal"), "第二次 journal");
    assert_eq!(set_aside_at_start(&database).unwrap().as_ref(), Some(&latest));

    assert_eq!(read(&latest), "第二次");
    assert_eq!(read(with(&latest, "-journal")), "第二次 journal");
    assert!(!with(&latest, "-wal").exists());
    assert!(!with(&latest, "-shm").exists());
    assert!(!database.exists());
    assert!(!with(&database, "-journal").exists());
    assert_eq!(count_backups(&database).unwrap(), tuning::MAX_CORRUPT_BACKUPS);
    assert_unchanged(&existing);
}

#[test]
fn 升級前已有8份編號備份時一份都不刪只動latest() {
    const BACKUPS_BEFORE_UPGRADE: usize = 8;
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    let existing = add_numbered_backups(&database, BACKUPS_BEFORE_UPGRADE);
    write(&database, "升級後第一次");

    let backup = set_aside_at_start(&database).unwrap().unwrap();

    assert_eq!(backup, latest_backup(&database));
    assert_eq!(read(backup), "升級後第一次");
    assert_eq!(count_backups(&database).unwrap(), BACKUPS_BEFORE_UPGRADE);
    assert_unchanged(&existing);
}

#[test]
fn count_backups只算程式會產生的兩種檔名形狀() {
    for file_name in [
        "cache.db.corrupt-20261024100000.bak",
        "cache.db.corrupt-20261024100000-2.bak",
        "cache.db.corrupt-20261024100000-12.bak",
    ] {
        let workspace = TempWorkspace::new();
        write(workspace.file(file_name), "備份");

        assert_eq!(count_backups(&workspace.paths().cache_db_path()).unwrap(), 1, "{file_name}");
    }
}

#[test]
fn count_backups不算其他檔名() {
    for file_name in [
        "cache.db.corrupt-重要.bak",
        "cache.db.corrupt-20261024100000 - 複本.bak",
        "cache.db.corrupt-20261024100000.bak.bak",
        "cache.db.corrupt-20261024100000.bak-wal",
        "cache.db.corrupt-20261024100000-2.bak-shm",
        "cache.db.corrupt-latest.bak",
        "cache.db.corrupt-2026102410000.bak",
        "cache.db.corrupt-202610241000000.bak",
        "cache.db.corrupt-２０２６１０２４１０００００.bak",
        "cache.db.corrupt-20261024100000-.bak",
        "xcache.db.corrupt-20261024100000.bak",
        "cacheXdb.corrupt-20261024100000.bak",
        "settings.json.broken-20261024100000.bak",
    ] {
        let workspace = TempWorkspace::new();
        write(workspace.file(file_name), "不是程式留的編號備份");

        assert_eq!(count_backups(&workspace.paths().cache_db_path()).unwrap(), 0, "{file_name}");
    }
}

#[test]
fn count_backups不算資料夾而且資料夾不存在時是0() {
    let workspace = TempWorkspace::new();
    fs::create_dir(workspace.file("cache.db.corrupt-20261024100000.bak")).unwrap();

    assert_eq!(count_backups(&workspace.paths().cache_db_path()).unwrap(), 0);
    assert_eq!(count_backups(&workspace.root().join("不存在").join("cache.db")).unwrap(), 0);
}

#[test]
fn 沒有編號備份時不可丟棄() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&database).unwrap();

    assert!(!is_discardable(&database).unwrap());
}

#[test]
fn 只有latest或使用者自己命名的備份時不可丟棄() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&database).unwrap();
    write(latest_backup(&database), "latest");
    write(with(&database, ".corrupt-重要.bak"), "使用者自己命名");

    assert!(!is_discardable(&database).unwrap());
}

#[test]
fn repo_overrides有資料列時不可丟棄() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&database).unwrap();
    mute(&database);
    add_numbered_backups(&database, 1);

    assert!(has_override_rows(&database));
    assert!(!is_discardable(&database).unwrap());
}

#[test]
fn 有編號備份而且repo_overrides沒有資料列時可以丟棄() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&database).unwrap();
    add_numbered_backups(&database, 1);

    assert!(!has_override_rows(&database));
    assert!(is_discardable(&database).unwrap());
}

#[test]
fn repo_overrides壞掉讀不到時可以丟棄() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&database).unwrap();
    mute(&database);
    add_numbered_backups(&database, 1);
    corrupt_table(&database, "repo_overrides");

    assert!(!has_override_rows(&database));
    assert!(is_discardable(&database).unwrap());
}

#[test]
fn repo_overrides不存在或檔案不是sqlite時可以丟棄() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&database).unwrap();
    execute(&database, "DROP TABLE repo_overrides;");
    add_numbered_backups(&database, 1);
    assert!(is_discardable(&database).unwrap());

    discard(&database).unwrap();
    write(&database, "這不是 SQLite 檔");
    assert!(is_discardable(&database).unwrap());
}

#[test]
fn 資料庫檔不存在時可以丟棄而且不會建立檔案() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    add_numbered_backups(&database, 1);

    assert!(is_discardable(&database).unwrap());

    assert!(!database.exists());
    assert!(SIDECAR_SUFFIXES.iter().all(|suffix| !with(&database, suffix).exists()));
}

#[test]
fn discard只刪主檔與它的附屬檔() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    let mut kept = add_numbered_backups(&database, tuning::MAX_CORRUPT_BACKUPS);
    for (suffix, content) in [
        (LATEST_BACKUP_SUFFIX, "latest"),
        (".corrupt-latest.bak-wal", "latest wal"),
        (".corrupt-重要.bak", "使用者自己命名"),
    ] {
        write(with(&database, suffix), content);
        kept.insert(with(&database, suffix), content.to_owned());
    }
    write(&database, "損毀檔");
    for suffix in SIDECAR_SUFFIXES {
        write(with(&database, suffix), "附屬檔");
    }

    discard(&database).unwrap();

    assert!(!database.exists());
    assert!(SIDECAR_SUFFIXES.iter().all(|suffix| !with(&database, suffix).exists()));
    assert_unchanged(&kept);
}

#[test]
fn discard對不存在的檔不丟例外而且部分成功後重試可以接著做() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();

    discard(&database).unwrap();

    // 上一次主檔刪掉了、附屬檔沒刪成：這一次接著刪。
    write(with(&database, "-wal"), "殘留");
    discard(&database).unwrap();
    assert!(!with(&database, "-wal").exists());
}

#[test]
fn 主檔不存在時set_aside回null清掉殘留附屬檔接著rebuild可用() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    for suffix in SIDECAR_SUFFIXES {
        write(with(&database, suffix), "殘留");
    }

    let backup = set_aside_at_start(&database).unwrap();
    rebuild(&database).unwrap();

    assert_eq!(backup, None);
    assert!(backup_files(&workspace).is_empty());
    assert_eq!(schema_versions(&database), [CURRENT_SCHEMA_VERSION]);
}

#[test]
fn 反覆用垃圾檔呼叫ensure超過上限次數時編號備份停在上限總共最多多一份latest() {
    const EXTRA_ROUNDS: usize = 3;
    const ROUNDS: usize = tuning::MAX_CORRUPT_BACKUPS + EXTRA_ROUNDS;
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    let mut first = None;

    for round in 0..ROUNDS {
        clear_all_pools();
        write(&database, &format!("第 {round} 次的垃圾"));

        let result = ensure(&database).unwrap();

        assert!(result.recovered_from_corruption);
        first = first.or(result.backup_path);
        assert_eq!(schema_versions(&database), [CURRENT_SCHEMA_VERSION]);
    }

    assert_eq!(count_backups(&database).unwrap(), DOCUMENTED_NUMBERED_BACKUPS);
    let backups = backup_files(&workspace).into_iter().filter(|name| name.ends_with(".bak")).count();
    assert_eq!(backups, DOCUMENTED_NUMBERED_BACKUPS + 1);
    assert_eq!(read(first.unwrap()), "第 0 次的垃圾");
    assert_eq!(read(latest_backup(&database)), format!("第 {} 次的垃圾", ROUNDS - 1));
}

#[test]
fn 時鐘撥回同一秒時不覆蓋舊的編號備份() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    let set_aside_at = |time| set_aside(&database, &*ManualClock::new(time)).unwrap().unwrap();

    write(&database, "第一份");
    let first = set_aside_at(start());
    write(&database, "第二份");
    let second = set_aside_at(start() + TimeSpan::from_hours(1));

    // 時鐘撥回第一份的那一秒。
    write(&database, "第三份");
    let third = set_aside_at(start());

    assert!(first != second && second != third && first != third);
    assert_eq!(read(first), "第一份");
    assert_eq!(read(second), "第二份");
    assert_eq!(read(third), "第三份");
    assert_eq!(count_backups(&database).unwrap(), 3);
}

/// 開著的檔案沒有允許刪除就不能改名或刪除，這是 Windows 的檔案共用規則，所以只在 Windows 上執行。
#[cfg(windows)]
mod windows {
    use std::fs::{File, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;

    use super::*;

    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    const FILE_SHARE_DELETE: u32 = 4;

    /// 別的程式開著這個檔（`FileShare.ReadWrite`，不允許刪除）。
    fn hold(path: &Path) -> File {
        hold_with(path, FILE_SHARE_READ | FILE_SHARE_WRITE)
    }

    fn hold_with(path: &Path, share: u32) -> File {
        OpenOptions::new().read(true).share_mode(share).open(path).unwrap()
    }

    fn set_read_only(path: &Path, read_only: bool) {
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_readonly(read_only);
        fs::set_permissions(path, permissions).unwrap();
    }

    fn assert_set_aside_fails(database: &Path) {
        let result = set_aside_at_start(database);
        assert!(matches!(result, Err(CoreError::Io(_))), "{result:?}");
    }

    #[test]
    fn 別的程式開著cache_db時set_aside與discard都丟例外而且檔案不動() {
        let workspace = TempWorkspace::new();
        let database = workspace.paths().cache_db_path();
        let kept = add_numbered_backups(&database, 1);
        write(&database, "損毀檔");

        {
            let _holder = hold(&database);
            assert_set_aside_fails(&database);
            assert!(matches!(discard(&database), Err(CoreError::Io(_))));
        }

        assert_eq!(read(&database), "損毀檔");
        assert_eq!(count_backups(&database).unwrap(), 1);
        assert_unchanged(&kept);
    }

    /// 主檔與附屬檔要一起搬：有一個搬不動時什麼都不動。
    #[test]
    fn 別的程式開著wal時set_aside丟例外而且主檔沒有被搬走() {
        assert_held_sidecar_blocks_set_aside("-wal", 0);
    }

    #[test]
    fn 編號備份滿額時別的程式開著wal也丟例外而且主檔沒有被搬走() {
        assert_held_sidecar_blocks_set_aside("-wal", tuning::MAX_CORRUPT_BACKUPS);
    }

    /// WAL 排在前面，沒有先檢查的話它會先被搬走，和主檔分開。
    #[test]
    fn 別的程式開著shm時set_aside丟例外而且wal留在主檔旁() {
        assert_held_sidecar_blocks_set_aside("-shm", 0);
    }

    #[test]
    fn 編號備份滿額時別的程式開著shm也丟例外而且wal留在主檔旁() {
        assert_held_sidecar_blocks_set_aside("-shm", tuning::MAX_CORRUPT_BACKUPS);
    }

    /// 主檔搬不動的話，附屬檔先搬就會和主檔分開。
    #[test]
    fn 未滿額時別的程式開著cache_db就丟例外而且附屬檔留在主檔旁() {
        let workspace = TempWorkspace::new();
        let database = workspace.paths().cache_db_path();
        write(&database, "損毀檔");
        write(with(&database, "-wal"), "它的 wal");

        {
            let _holder = hold(&database);
            assert_set_aside_fails(&database);
        }

        assert_eq!(read(&database), "損毀檔");
        assert_eq!(read(with(&database, "-wal")), "它的 wal");
        assert!(backup_files(&workspace).is_empty());
    }

    /// `held_suffix`：被別的程式開著的附屬檔。
    fn assert_held_sidecar_blocks_set_aside(held_suffix: &str, existing_backups: usize) {
        let workspace = TempWorkspace::new();
        let database = workspace.paths().cache_db_path();
        let kept = add_numbered_backups(&database, existing_backups);
        write(&database, "損毀檔");
        write(with(&database, "-wal"), "它的 wal");
        write(with(&database, "-shm"), "它的 shm");

        {
            let _holder = hold(&with(&database, held_suffix));
            assert_set_aside_fails(&database);
        }

        assert_eq!(read(&database), "損毀檔");
        assert_eq!(read(with(&database, "-wal")), "它的 wal");
        assert_eq!(read(with(&database, "-shm")), "它的 shm");
        assert!(!latest_backup(&database).exists());
        assert_eq!(count_backups(&database).unwrap(), existing_backups);
        assert_unchanged(&kept);
    }

    /// 主檔先搬走的話，cache.db 已不在、latest 卻只換了一半，下一次重試可能拿新建的空檔蓋掉 latest。
    #[test]
    fn 滿額時別的程式開著latest就丟例外而且什麼都不動() {
        assert_held_file_blocks_latest(LATEST_BACKUP_SUFFIX);
    }

    #[test]
    fn 滿額時別的程式開著latest的wal就丟例外而且什麼都不動() {
        assert_held_file_blocks_latest(".corrupt-latest.bak-wal");
    }

    #[test]
    fn 滿額時別的程式開著latest的shm就丟例外而且什麼都不動() {
        assert_held_file_blocks_latest(".corrupt-latest.bak-shm");
    }

    #[test]
    fn 滿額時別的程式開著latest的journal就丟例外而且什麼都不動() {
        assert_held_file_blocks_latest(".corrupt-latest.bak-journal");
    }

    /// 主檔搬不動時 latest 舊的附屬檔也不能先刪掉。
    #[test]
    fn 滿額時別的程式開著cache_db就丟例外而且latest的附屬檔不動() {
        assert_held_file_blocks_latest("");
    }

    /// `held_suffix`：接在資料庫路徑後面，就是被別的程式開著的檔。
    fn assert_held_file_blocks_latest(held_suffix: &str) {
        assert_blocked_latest_is_untouched(|database| {
            let _holder = hold(&with(database, held_suffix));
            assert_set_aside_fails(database);
        });
    }

    /// 唯讀的 latest 蓋不過去：檢查要在清掉它舊的附屬檔之前擋下來。
    #[test]
    fn 滿額時latest是唯讀就丟例外而且什麼都不動() {
        assert_read_only_blocks_latest(LATEST_BACKUP_SUFFIX);
    }

    #[test]
    fn 滿額時latest的附屬檔是唯讀就丟例外而且什麼都不動() {
        assert_read_only_blocks_latest(".corrupt-latest.bak-shm");
    }

    /// `read_only_suffix`：接在資料庫路徑後面，就是唯讀的檔。
    fn assert_read_only_blocks_latest(read_only_suffix: &str) {
        assert_blocked_latest_is_untouched(|database| {
            let path = with(database, read_only_suffix);
            set_read_only(&path, true);
            assert_set_aside_fails(database);
            // 唯讀的檔刪不掉，TempWorkspace 收尾時會失敗。
            set_read_only(&path, false);
        });
    }

    /// 編號備份滿額、已經有 latest 與它的附屬檔時，`blocked` 裡的改名失敗之後每個檔都和原來一樣。
    fn assert_blocked_latest_is_untouched(blocked: impl FnOnce(&Path)) {
        let workspace = TempWorkspace::new();
        let database = workspace.paths().cache_db_path();
        let latest = latest_backup(&database);
        let kept = add_numbered_backups(&database, tuning::MAX_CORRUPT_BACKUPS);
        write(&database, "損毀檔");
        write(&latest, "舊的 latest");
        for suffix in SIDECAR_SUFFIXES {
            write(with(&latest, suffix), &format!("舊的{suffix}"));
        }

        blocked(&database);

        assert_eq!(read(&database), "損毀檔");
        assert_eq!(read(&latest), "舊的 latest");
        for suffix in SIDECAR_SUFFIXES {
            assert_eq!(read(with(&latest, suffix)), format!("舊的{suffix}"));
        }
        assert_eq!(count_backups(&database).unwrap(), tuning::MAX_CORRUPT_BACKUPS);
        assert_unchanged(&kept);
    }

    // ── std 的檔案操作比 .NET 寬鬆的地方（C# 版沒有這些測試：那邊是 .NET 本來的行為）──────

    #[test]
    fn 唯讀的cache_db不會被discard刪掉() {
        let workspace = TempWorkspace::new();
        let database = workspace.paths().cache_db_path();
        write(&database, "損毀檔");
        set_read_only(&database, true);

        let result = discard(&database);

        set_read_only(&database, false);
        assert!(matches!(result, Err(CoreError::Io(_))));
        assert_eq!(read(&database), "損毀檔");
    }

    #[test]
    fn 唯讀的cache_db照樣改名保留() {
        let workspace = TempWorkspace::new();
        let database = workspace.paths().cache_db_path();
        write(&database, "損毀檔");
        set_read_only(&database, true);

        let backup = set_aside_at_start(&database).unwrap().unwrap();

        set_read_only(&backup, false);
        assert_eq!(read(&backup), "損毀檔");
        assert!(!database.exists());
    }

    #[test]
    fn 目的地蓋不過去時附屬檔與主檔都留在原地() {
        type Prepare = fn(&Path) -> Option<File>;
        let read_only: Prepare = |path| {
            set_read_only(path, true);
            None
        };
        // 允許刪除的握柄：std 的 rename 會改用 POSIX 的方式蓋過去，MoveFileEx 不會。
        let held: Prepare = |path| Some(hold_with(path, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE));

        for prepare in [read_only, held] {
            let workspace = TempWorkspace::new();
            let database = workspace.paths().cache_db_path();
            let backup = with(&database, ".corrupt-20261024100304.bak");
            let orphan = with(&backup, "-wal");
            write(&database, "主檔");
            write(with(&database, "-wal"), "wal");
            write(&orphan, "孤兒");
            let holder = prepare(&orphan);

            let result = move_with_sidecars(&database, &backup, false);

            drop(holder);
            set_read_only(&orphan, false);
            assert!(matches!(result, Err(CoreError::Io(_))));
            assert_eq!(read(&database), "主檔");
            assert_eq!(read(with(&database, "-wal")), "wal");
            assert_eq!(read(&orphan), "孤兒");
        }
    }
}

#[test]
fn 主檔的目的地已經有檔案時不覆寫() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    let backup = with(&database, ".corrupt-20261024100304.bak");
    write(&database, "主檔");
    write(&backup, "先前的備份");

    assert!(matches!(move_with_sidecars(&database, &backup, false), Err(CoreError::Io(_))));
    assert_eq!(read(&database), "主檔");
    assert_eq!(read(&backup), "先前的備份");

    move_with_sidecars(&database, &backup, true).unwrap();
    assert_eq!(read(&backup), "主檔");
}

#[test]
fn 資料夾整個不見時discard與set_aside都回錯誤() {
    // C# 的 File.Delete 對不存在的檔不丟例外，對不存在的資料夾會。
    let workspace = TempWorkspace::new();
    let database = workspace.root().join("不存在").join("cache.db");

    assert!(matches!(discard(&database), Err(CoreError::Io(_))));
    assert!(matches!(set_aside_at_start(&database), Err(CoreError::Io(_))));
}
