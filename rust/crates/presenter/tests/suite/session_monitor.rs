//! SessionMonitor.cs（C# 版沒有測試）；spec §6.4、§6.5。

use iigy_core::engine::EngineCommand;
use iigy_presenter::session_monitor::SystemEvent;

#[test]
fn 每一種系統事件對應的指令() {
    for (event, expected) in [
        (SystemEvent::Locked, EngineCommand::SetLocked(true)),
        (SystemEvent::Unlocked, EngineCommand::SetLocked(false)),
        (SystemEvent::Suspending, EngineCommand::Suspend),
        (SystemEvent::Resumed, EngineCommand::Resume),
        (SystemEvent::TimeChanged, EngineCommand::TimeZoneChanged),
        (SystemEvent::NetworkAvailable, EngineCommand::NetworkAvailable),
    ] {
        assert_eq!(event.command(), expected, "{event:?}");
    }
}
