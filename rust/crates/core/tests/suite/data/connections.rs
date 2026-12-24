//! 連線池的行為（C# 版由 Microsoft.Data.Sqlite 提供，沒有對應的測試）：損毀的復原與兩條工作同時讀寫都靠它。

use std::fs;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use iigy_core::data::{CacheRepository, clear_all_pools, database_initializer};
use iigy_core::error::attempt;
use iigy_core::github::HttpCacheStore;
use iigy_core::models::AccountInfo;
use iigy_core::notifications::NotifiedStore;
use iigy_test_support::{ManualClock, TempWorkspace};

use super::support::{at, connect, corrupt_table, count, ensure};

fn repository(workspace: &TempWorkspace) -> CacheRepository {
    CacheRepository::new(workspace.paths().cache_db_path(), clock())
}

fn clock() -> Arc<ManualClock> {
    ManualClock::new(at((2026, 10, 24), (2, 0, 0)))
}

fn octocat() -> AccountInfo {
    AccountInfo { user_id: 42, login: "octocat".to_owned() }
}

#[test]
fn 建構時不開檔也不建檔() {
    let workspace = TempWorkspace::new();

    let _repository = repository(&workspace);

    assert!(!workspace.paths().cache_db_path().exists());
}

#[test]
fn 可以當成兩個介面使用() {
    let workspace = TempWorkspace::new();
    ensure(&workspace);
    let repository = Arc::new(repository(&workspace));
    let cache: Arc<dyn HttpCacheStore> = repository.clone();
    let notified: Arc<dyn NotifiedStore> = repository;

    notified.add(1, 1, "failure", None, false, at((2026, 10, 24), (2, 0, 0))).unwrap();

    assert!(notified.contains(1, 1, "failure").unwrap());
    assert_eq!(cache.get("/user").unwrap(), None);
}

/// 閒置的連線抓著檔案握柄，清空之後才刪得掉（Windows 的檔案共用規則）。
#[cfg(windows)]
#[test]
fn 清空連線池之後檔案才刪得掉() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&workspace);
    // 別的測試也會清空連線池，重試到這一條還閒置的時候。
    let held = (0..100).any(|_| {
        repository(&workspace).get_account().unwrap();
        fs::rename(&database, workspace.file("moved.db"))
            .and_then(|()| fs::rename(workspace.file("moved.db"), &database))
            .is_err()
    });
    assert!(held, "連線用完應該留在池裡");

    clear_all_pools();

    fs::remove_file(&database).unwrap();
}

/// 清空時正在用的連線，用完也不可以放回池裡：呼叫端接著就要改名或刪除檔案。
#[test]
fn 清空時正在用的連線用完就關閉() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&workspace);
    let clock = clock();
    let (in_use, wait_until_in_use) = mpsc::channel();
    let (release, wait_for_release) = mpsc::channel::<()>();
    let wait_for_release = parking_lot::Mutex::new(wait_for_release);
    // save_account 拿到連線之後才讀時間：在那裡停住，就是「正在用」。
    clock.before_utc_now(move || {
        in_use.send(()).unwrap();
        wait_for_release.lock().recv().unwrap();
    });
    let repository = CacheRepository::new(&database, clock);

    let writer = thread::spawn(move || repository.save_account(&octocat()).unwrap());
    wait_until_in_use.recv().unwrap();
    clear_all_pools();
    release.send(()).unwrap();
    writer.join().unwrap();

    // 這裡不再清空連線池：最後一條連線已經關閉，WAL 才會寫回主檔、檔案才搬得走。
    assert!(!workspace.file("cache.db-wal").exists());
    fs::rename(&database, workspace.file("moved.db")).unwrap();
    assert_eq!(count(&workspace.file("moved.db"), "account"), 1);
}

/// 別的執行緒正在清空時，後到的也要等連線都關好才返回：呼叫端接著就要改名或刪除檔案。
/// 平常只有引擎會清空；測試同時跑好幾個引擎時，資料庫的重建會因此失敗。
#[test]
fn 同時清空時每一個都等到連線關好才返回() {
    const ROUNDS: usize = 40;
    let workspace = TempWorkspace::new();
    ensure(&workspace);
    let repository = repository(&workspace);
    let (saved, wait_until_saved) = mpsc::channel();
    let (clearing, wait_until_clearing) = mpsc::channel();

    let still_open = thread::scope(|scope| {
        // 通知之後立刻清空：它拿走閒置的連線、正在關的時候，另一邊剛好也來清空。
        scope.spawn(move || {
            for () in wait_until_saved {
                clearing.send(()).unwrap();
                clear_all_pools();
            }
        });
        let still_open = (0..ROUNDS).filter(|_| {
            // 先寫入，池裡才有一條閒置的連線。
            repository.save_account(&octocat()).unwrap();
            saved.send(()).unwrap();
            wait_until_clearing.recv().unwrap();
            clear_all_pools();
            // 最後一條連線關好之後 WAL 才會消失。
            workspace.file("cache.db-wal").exists()
        });
        let still_open = still_open.count();
        drop(saved);
        still_open
    });

    assert_eq!(still_open, 0);
}

/// 執行中重建之後，同一個物件接著用新的檔案，不會讀到舊連線看到的內容。
#[test]
fn 重建之後讀寫的是新的檔案() {
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&workspace);
    let repository = repository(&workspace);
    repository.save_account(&octocat()).unwrap();
    corrupt_table(&database, "account");
    assert!(repository.get_account().unwrap_err().is_database_corruption());

    database_initializer::recover(&database, &*clock()).unwrap();

    assert_eq!(repository.get_account().unwrap(), None);
    repository.save_account(&octocat()).unwrap();
    assert_eq!(repository.get_account().unwrap(), Some(octocat()));
}

/// 別的連線正在寫入時要等它，不是立刻失敗：App 的兩條工作與命令列會同時用同一個檔案。
#[test]
fn 別的連線佔著寫入鎖時等到放開為止() {
    const HELD: Duration = Duration::from_millis(300);
    let workspace = TempWorkspace::new();
    let database = workspace.paths().cache_db_path();
    ensure(&workspace);
    let repository = repository(&workspace);
    let locker = connect(&database);
    locker.execute_batch("BEGIN IMMEDIATE; DELETE FROM account;").unwrap();
    let release = thread::spawn(move || {
        thread::sleep(HELD);
        locker.execute_batch("COMMIT;").unwrap();
    });

    let started = Instant::now();
    // 先讀再寫的交易：延遲交易讀完之後才要寫入鎖，會立刻回 SQLITE_BUSY，不會等。
    repository.delete_repo(1001).unwrap();
    let waited = started.elapsed();

    release.join().unwrap();
    assert!(waited >= HELD / 2, "{waited:?}");
}

/// 兩條工作交錯讀寫：每一筆都要成功，而且看得到彼此寫入的結果。
#[test]
fn 多個執行緒同時讀寫都成功() {
    const THREADS: i64 = 4;
    const ROUNDS: i64 = 25;
    let workspace = TempWorkspace::new();
    ensure(&workspace);
    let repository = repository(&workspace);

    thread::scope(|scope| {
        for number in 0..THREADS {
            let repository = &repository;
            scope.spawn(move || {
                for round in 0..ROUNDS {
                    let run_id = number * ROUNDS + round;
                    repository.set_watched(run_id, true).unwrap();
                    assert!(repository.get_watched().unwrap().contains(&run_id));
                }
            });
        }
    });

    assert_eq!(repository.get_watched().unwrap().len(), (THREADS * ROUNDS) as usize);
}

/// 執行到一半 panic（C# 的例外）時連線要還回去、交易要回復，下一次呼叫不受影響。
#[test]
fn 中途panic之後照常可用() {
    let workspace = TempWorkspace::new();
    ensure(&workspace);
    let clock = clock();
    let repository = CacheRepository::new(workspace.paths().cache_db_path(), clock.clone());
    clock.before_utc_now(|| panic!("注入的失敗"));

    assert!(attempt(|| repository.save_account(&octocat())).is_err());

    clock.clear_before_utc_now();
    repository.save_account(&octocat()).unwrap();
    assert_eq!(repository.get_account().unwrap(), Some(octocat()));
}
