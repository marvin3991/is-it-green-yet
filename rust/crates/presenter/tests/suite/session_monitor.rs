//! SessionMonitor.cs（C# 版沒有測試）；spec §6.4、§6.5。

use iigy_core::engine::EngineCommand;
use iigy_presenter::session_monitor::{SessionMonitor, SystemEvent};

fn started(network_available: bool) -> SessionMonitor {
    let mut monitor = SessionMonitor::new();
    monitor.start(network_available);
    monitor
}

#[test]
fn 每一種系統事件對應的指令() {
    let mut monitor = started(true);
    for (event, expected) in [
        (SystemEvent::Locked, EngineCommand::SetLocked(true)),
        (SystemEvent::Unlocked, EngineCommand::SetLocked(false)),
        (SystemEvent::Suspending, EngineCommand::Suspend),
        (SystemEvent::Resumed, EngineCommand::Resume),
        (SystemEvent::TimeChanged, EngineCommand::TimeZoneChanged),
    ] {
        assert_eq!(monitor.on_event(event), Some(expected), "{event:?}");
    }
}

#[test]
fn 網路從沒有變成有才探測_重複的通知不算() {
    let mut monitor = started(true);
    let mut on = |available| monitor.on_event(SystemEvent::NetworkAvailability(available));

    assert_eq!(on(true), None);
    assert_eq!(on(false), None);
    assert_eq!(on(false), None);
    assert_eq!(on(true), Some(EngineCommand::NetworkAvailable));
    assert_eq!(on(true), None);
}

#[test]
fn 啟動時沒有網路_第一次恢復就探測() {
    let mut monitor = started(false);

    assert_eq!(monitor.on_event(SystemEvent::NetworkAvailability(true)), Some(EngineCommand::NetworkAvailable));
}

#[test]
fn 還沒開始與停止之後都不轉送() {
    let mut monitor = SessionMonitor::new();
    assert_eq!(monitor.on_event(SystemEvent::Locked), None);

    monitor.start(false);
    // 只有第一次有作用：不會把記住的網路狀態蓋掉。
    monitor.start(true);
    assert_eq!(monitor.on_event(SystemEvent::NetworkAvailability(true)), Some(EngineCommand::NetworkAvailable));

    monitor.stop();
    monitor.start(true);
    assert_eq!(monitor.on_event(SystemEvent::Resumed), None);
}

#[test]
fn Windows訊息的代碼分法同dotnet() {
    // 2026-12-23 用反射呼叫 .NET 的 SystemEvents.OnPowerModeChanged（0–20）與 OnSessionSwitch（1–11）得到的結果。
    for event in 0..=20 {
        let expected = match event {
            4 | 5 => Some(SystemEvent::Suspending),
            6..=8 => Some(SystemEvent::Resumed),
            _ => None,
        };
        assert_eq!(SystemEvent::from_power_broadcast(event), expected, "{event}");
    }
    for reason in 0..=11 {
        let expected = match reason {
            7 => Some(SystemEvent::Locked),
            8 => Some(SystemEvent::Unlocked),
            _ => None,
        };
        assert_eq!(SystemEvent::from_session_change(reason), expected, "{reason}");
    }
}
