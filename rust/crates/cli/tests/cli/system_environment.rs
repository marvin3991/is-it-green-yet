//! 預設環境：真的 Mutex 與事件（§10.5 命令列端第 1、2 步）。名稱加上測試專用的後綴，不碰使用者正在跑的 App。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use iigy_cli::cli_environment::{CliEnvironment, SignalOpen, SystemEnvironment};
use iigy_core::embedded_notices;
use iigy_win::{AppProbe, InstanceNames, SingleInstanceGuard, folders};

fn unique_names() -> InstanceNames {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    InstanceNames::with_suffix(&format!(".cli-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

#[test]
fn 預設環境檢查完不持有Mutex() {
    let names = unique_names();
    let environment = SystemEnvironment::with_names(names.clone());

    let app = SingleInstanceGuard::new(&names).expect("app");
    assert_eq!(environment.probe_app().expect("probe"), AppProbe::Running);
    drop(app);

    // 模擬 App 的控制代碼關掉之後，命令列也沒有握著：重新啟動的 App 又是第一份
    assert!(SingleInstanceGuard::new(&names).expect("restarted").is_first_instance());
}

#[test]
fn 沒有App時回NotRunning() {
    let environment = SystemEnvironment::with_names(unique_names());

    assert_eq!(environment.probe_app().expect("probe"), AppProbe::NotRunning);
}

#[test]
fn 預設環境開得到App建立的刷新事件() {
    let names = unique_names();
    let environment = SystemEnvironment::with_names(names.clone());
    assert!(matches!(environment.open_refresh_signal(), Ok(SignalOpen::Missing)));

    let mut app = SingleInstanceGuard::new(&names).expect("app");
    let (sender, receiver) = mpsc::channel();
    app.start_listening(|| {}, move || sender.send(()).expect("receiver")).expect("listener");
    let Ok(SignalOpen::Opened(signal)) = environment.open_refresh_signal() else { panic!("not opened") };
    signal.set().expect("signal");
    drop(signal);

    receiver.recv_timeout(Duration::from_secs(10)).expect("the app gets the signal");
}

/// 只比對路徑，不碰那個檔案。
#[test]
fn 預設環境讀AppPaths的cache_db() {
    let environment = SystemEnvironment::with_names(unique_names());

    let expected = folders::local_app_data().expect("folder").join("IsItGreenYet").join("cache.db");
    assert_eq!(environment.database_path().expect("path"), expected);
    // 命令列自己的版本：workspace 的版本號接上 + 與 commit
    assert!(environment.cli_version().starts_with(concat!(env!("CARGO_PKG_VERSION"), "+")));
    assert_eq!(environment.read_notices().expect("notices"), embedded_notices::read_all());
}
