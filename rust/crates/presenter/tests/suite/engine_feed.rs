use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use iigy_core::CoreError;
use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::engine::{EngineCommand, MonitorSnapshot};
use iigy_core::models::ConnectionIssue;
use iigy_presenter::engine_feed::EngineFeed;
use parking_lot::Mutex;

use super::settings_world::auth_snapshot;

fn feed() -> Arc<EngineFeed> {
    EngineFeed::new(|_| {}, |_, _| {})
}

fn snapshot() -> Arc<MonitorSnapshot> {
    auth_snapshot(AuthStatus::Ok, TokenSource::GhStored, ConnectionIssue::NONE)
}

/// 會數被叫了幾次的 `wake`。
fn counter() -> (Arc<AtomicUsize>, impl Fn() + Send + Sync + 'static) {
    let count = Arc::new(AtomicUsize::new(0));
    let wake = count.clone();
    (count, move || {
        wake.fetch_add(1, Ordering::SeqCst);
    })
}

#[test]
fn 沒有視窗開著時也記得最新的快照() {
    let feed = feed();
    assert!(feed.latest_snapshot().is_none());

    let (first, second) = (snapshot(), snapshot());
    feed.publish(&first);
    feed.publish(&second);

    assert!(Arc::ptr_eq(&feed.latest_snapshot().unwrap(), &second));
}

#[test]
fn 連續好幾份快照只叫一次而且只拿得到最新的() {
    let feed = feed();
    let (woken, wake) = counter();
    let subscription = feed.subscribe(wake);
    assert!(subscription.take().is_none());

    let last = snapshot();
    feed.publish(&snapshot());
    feed.publish(&snapshot());
    feed.publish(&last);

    assert_eq!(woken.load(Ordering::SeqCst), 1);
    assert!(Arc::ptr_eq(&subscription.take().unwrap(), &last));
    assert!(subscription.take().is_none());
}

#[test]
fn 拿走之後再來的快照會再叫一次() {
    let feed = feed();
    let (woken, wake) = counter();
    let subscription = feed.subscribe(wake);

    feed.publish(&snapshot());
    subscription.take();
    feed.publish(&snapshot());

    assert_eq!(woken.load(Ordering::SeqCst), 2);
    assert!(subscription.take().is_some());
}

#[test]
fn 每個視窗各有自己的一份() {
    let feed = feed();
    let ((first_woken, first_wake), (second_woken, second_wake)) = (counter(), counter());
    let first = feed.subscribe(first_wake);
    let second = feed.subscribe(second_wake);

    feed.publish(&snapshot());
    first.take();
    feed.publish(&snapshot());

    assert_eq!((first_woken.load(Ordering::SeqCst), second_woken.load(Ordering::SeqCst)), (2, 1));
    assert!(first.take().is_some() && second.take().is_some());
}

#[test]
fn 視窗關閉之後不再收到通知() {
    let feed = feed();
    let ((closed_woken, closed_wake), (open_woken, open_wake)) = (counter(), counter());
    let closed = feed.subscribe(closed_wake);
    let open = feed.subscribe(open_wake);

    drop(closed);
    feed.publish(&snapshot());

    assert_eq!((closed_woken.load(Ordering::SeqCst), open_woken.load(Ordering::SeqCst)), (0, 1));
    assert!(open.take().is_some());
}

/// 引擎的執行緒正在通知時，UI 執行緒可能剛好開啟或關閉視窗：通知期間不可以拿著鎖。
#[test]
fn 通知的時候可以讀快照也可以訂閱與取消訂閱() {
    let feed = feed();
    let other = Arc::new(Mutex::new(Some(feed.subscribe(|| {}))));
    let (inner, taken, seen) = (feed.clone(), other.clone(), Arc::new(AtomicUsize::new(0)));
    let count = seen.clone();
    let _subscription = feed.subscribe(move || {
        assert!(inner.latest_snapshot().is_some());
        drop(taken.lock().take());
        drop(inner.subscribe(|| {}));
        count.fetch_add(1, Ordering::SeqCst);
    });

    feed.publish(&snapshot());

    assert_eq!(seen.load(Ordering::SeqCst), 1);
    assert!(other.lock().is_none());
}

#[test]
fn 指令與背景錯誤照原樣轉交() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (posted, reported) = (calls.clone(), calls.clone());
    let feed = EngineFeed::new(
        move |command| posted.lock().push(command.name().to_owned()),
        move |context, error| reported.lock().push(format!("{context}: {error}")),
    );

    feed.post(EngineCommand::RecheckAuth);
    feed.report_error("更新設定頁", &CoreError::Data("壞掉".to_owned()));

    assert_eq!(*calls.lock(), ["RecheckAuth", "更新設定頁: 壞掉"]);
}
