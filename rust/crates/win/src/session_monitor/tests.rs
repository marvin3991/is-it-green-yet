//! 系統通知用送給自己視窗的訊息代替；真的鎖定、睡眠、登出要手動測。

use windows_sys::Win32::Networking::WinSock::{NetworkConnectivityLevelHintNone, NetworkConnectivityLevelHintUnknown};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    PBT_APMPOWERSTATUSCHANGE, PBT_APMQUERYSUSPEND, SendMessageW, WM_NULL,
};

use super::*;
use crate::test_desktop::{Recorder, TestHiddenWindow, hidden_window, pump_one, pump_until};

/// WM_WTSSESSION_CHANGE 裡不處理的原因。
const WTS_CONSOLE_CONNECT: u32 = 1;
const WTS_SESSION_LOGON: u32 = 5;

struct Fixture {
    window: TestHiddenWindow,
    events: Recorder,
    monitor: SessionMonitor,
}

fn start() -> Fixture {
    let (window, events) = (hidden_window(), Recorder::default());
    let recorded = events.clone();
    let monitor = SessionMonitor::start(&window, move |event| recorded.push(format!("{event:?}")));
    Fixture { window, events, monitor }
}

impl Fixture {
    /// 回傳給系統的值與觸發的事件。
    fn send(&self, id: u32, wparam: u32) -> (isize, Vec<String>) {
        // SAFETY: 視窗屬於這個執行緒，直接呼叫視窗程序。
        let reply = unsafe { SendMessageW(self.window.handle().hwnd(), id, wparam as usize, 0) };
        (reply, self.events.take())
    }

    fn events_of(&self, id: u32, wparam: u32) -> Vec<String> {
        self.send(id, wparam).1
    }
}

#[test]
fn 訂閱得到而且一開始沒有事件() {
    let fixture = start();
    assert!(fixture.monitor.inner.session_registered.get());
    assert!(fixture.monitor.network.is_some());
    // 記下開始時的狀態，程度沒變的通知才不會被當成變得可用。
    let (_again, reach) = NetworkNotification::subscribe(fixture.window.handle()).unwrap();
    assert_eq!(fixture.monitor.inner.network_reach.get(), reach);
    while pump_one() {}
    // 這段期間剛好鎖定或換網路的話會有別的事件，只看有沒有訂閱失敗。
    assert!(fixture.events.take().iter().all(|event| !event.starts_with("SubscriptionFailed")));
}

#[test]
fn 只轉送鎖定與解鎖() {
    let fixture = start();
    assert_eq!(fixture.events_of(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK), ["Locked"]);
    assert_eq!(fixture.events_of(WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK), ["Unlocked"]);
    for reason in [WTS_CONSOLE_CONNECT, WTS_SESSION_LOGON] {
        assert!(fixture.events_of(WM_WTSSESSION_CHANGE, reason).is_empty(), "{reason}");
    }
}

#[test]
fn 睡眠與兩種喚醒() {
    let fixture = start();
    let power = |kind| fixture.send(WM_POWERBROADCAST, kind);
    assert_eq!(power(PBT_APMSUSPEND), (1, vec!["Suspending".to_owned()]));
    // 有使用者在的喚醒會先後收到兩種。
    assert_eq!(power(PBT_APMRESUMEAUTOMATIC), (1, vec!["ResumedAutomatically".to_owned()]));
    assert_eq!(power(PBT_APMRESUMESUSPEND), (1, vec!["Resumed".to_owned()]));
    // 舊的種類，分法同 .NET。
    assert_eq!(power(PBT_APMSTANDBY).1, ["Suspending"]);
    assert_eq!(power(PBT_APMRESUMESTANDBY).1, ["Resumed"]);
    assert_eq!(power(PBT_APMRESUMECRITICAL).1, ["Resumed"]);
    // 一律回答同意，也不觸發事件。
    for kind in [PBT_APMPOWERSTATUSCHANGE, PBT_APMQUERYSUSPEND] {
        assert_eq!(power(kind), (1, Vec::new()), "{kind}");
    }
}

#[test]
fn 時間變更與登出() {
    let fixture = start();
    assert_eq!(fixture.events_of(WM_TIMECHANGE, 0), ["TimeChanged"]);
    assert_eq!(fixture.send(WM_QUERYENDSESSION, 0), (1, vec!["EndSessionRequested".to_owned()]));
    assert_eq!(fixture.send(WM_ENDSESSION, 0), (0, vec!["EndSessionCancelled".to_owned()]));
    assert_eq!(fixture.send(WM_ENDSESSION, 1), (0, vec!["SessionEnding".to_owned()]));
}

#[test]
fn 沒有監看時預設也同意登出() {
    let window = hidden_window();
    // SAFETY: 視窗屬於這個執行緒。
    assert_eq!(unsafe { SendMessageW(window.handle().hwnd(), WM_QUERYENDSESSION, 0, 0) }, 1);
}

#[test]
#[allow(non_upper_case_globals)]
fn 網路只在連得更遠時通知() {
    let fixture = start();
    fixture.monitor.inner.network_reach.set(NetworkReach::None);
    let steps = [
        (NetworkConnectivityLevelHintUnknown, false),
        (NetworkConnectivityLevelHintLocalAccess, true),
        // 只有費用之類的改變，程度沒變。
        (NetworkConnectivityLevelHintLocalAccess, false),
        (NetworkConnectivityLevelHintHidden, false),
        (NetworkConnectivityLevelHintInternetAccess, true),
        (NetworkConnectivityLevelHintConstrainedInternetAccess, false),
        (NetworkConnectivityLevelHintLocalAccess, false),
        (NetworkConnectivityLevelHintNone, false),
        (NetworkConnectivityLevelHintInternetAccess, true),
    ];
    for (index, (level, notified)) in steps.into_iter().enumerate() {
        let events = fixture.events_of(NETWORK_MESSAGE, level as u32);
        let expected: &[&str] = if notified { &["NetworkAvailable"] } else { &[] };
        assert_eq!(events, expected, "第 {index} 步");
    }
}

/// 系統從自己的執行緒通知；事件仍在 UI 執行緒上觸發（`Recorder` 不能跨執行緒，編譯器就擋住了）。
#[test]
fn 別的執行緒來的網路通知排進佇列() {
    let fixture = start();
    fixture.monitor.inner.network_reach.set(NetworkReach::None);
    let window = fixture.window.handle();
    let hint = NL_NETWORK_CONNECTIVITY_HINT {
        ConnectivityLevel: NetworkConnectivityLevelHintInternetAccess,
        ..Default::default()
    };
    // SAFETY: 和系統呼叫時一樣，視窗的控制代碼有效。
    std::thread::spawn(move || unsafe { on_network_change(window.raw() as *const c_void, hint) }).join().unwrap();
    assert_eq!(fixture.events.len(), 0);
    pump_until("網路通知", || !fixture.events.is_empty());
    assert_eq!(fixture.events.take(), ["NetworkAvailable"]);
}

#[test]
fn 鎖定通知訂閱失敗時重試到次數用完才回報() {
    let fixture = start();
    let inner = &fixture.monitor.inner;
    // 重試成功：停止計時，不觸發事件。
    inner.retries_left.set(RETRIES);
    assert!(fixture.events_of(WM_TIMER, SESSION_TIMER as u32).is_empty());
    assert_eq!(inner.retries_left.get(), RETRIES - 1);

    // 換成已經摧毀的視窗，系統一定拒絕。
    let gone = Inner {
        window: hidden_window().clone(),
        session_registered: Cell::new(false),
        retries_left: Cell::new(2),
        network_reach: Cell::new(NetworkReach::None),
        on_event: {
            let events = fixture.events.clone();
            Box::new(move |event| {
                let SessionEvent::SubscriptionFailed { kind, .. } = event else { panic!("{event:?}") };
                events.push(format!("{kind:?}"));
            })
        },
    };
    // SAFETY: 視窗屬於這個執行緒；之後對它的呼叫都只會失敗。
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(gone.window.handle().hwnd()) };
    gone.retry();
    assert_eq!(fixture.events.len(), 0);
    gone.retry();
    assert_eq!(fixture.events.take(), ["Session"]);
    assert!(!gone.session_registered.get());
}

#[test]
fn 丟掉之後不再收事件() {
    let Fixture { window, events, monitor } = start();
    drop(monitor);
    // SAFETY: 視窗屬於這個執行緒。
    unsafe {
        SendMessageW(window.handle().hwnd(), WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK as usize, 0);
        SendMessageW(window.handle().hwnd(), WM_NULL, 0, 0);
    }
    while pump_one() {}
    assert!(events.take().is_empty());
}
