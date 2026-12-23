use iigy_core::engine::CopyLogResult;
use iigy_core::time::TimeSpan;
use iigy_core::{CoreError, Result, tuning};
use iigy_presenter::main_window::run_menu::RunCommand;
use iigy_presenter::main_window::{ClipboardWrite, CopyFailedLogRequest, MainEffect};

use super::support::{World, failed, snapshot};

const BUSY: &str = "剪貼簿被其他程式佔用，沒有複製成功，請稍後再試。";
const UNEXPECTED: &str = "發生未預期的錯誤，已記錄到 error.log。";

/// CLIPBRD_E_CANT_OPEN：剪貼簿被其他程式佔用。
fn busy() -> Result<()> {
    Err(CoreError::Os { code: 0x800401D0_u32 as i32, message: "OpenClipboard failed".into() })
}

fn world() -> World {
    let mut world = World::showing(snapshot(vec![failed(1)]));
    assert!(world.main.open_run_menu(1));
    world.main.close_run_menu();
    world
}

fn write(effect: Option<MainEffect>) -> ClipboardWrite {
    match effect {
        Some(MainEffect::SetClipboard(write)) => write,
        other => panic!("{other:?}"),
    }
}

fn copy_run_url(world: &mut World) -> ClipboardWrite {
    write(world.main.run_command(&world.host, RunCommand::CopyRunUrl))
}

fn copy_failed_log(world: &mut World) -> CopyFailedLogRequest {
    match world.main.run_command(&world.host, RunCommand::CopyFailedLog) {
        Some(MainEffect::CopyFailedLog(request)) => request,
        other => panic!("{other:?}"),
    }
}

/// 等到下一次重試，拿到要再試一次的那一筆。
fn retry(world: &mut World) -> ClipboardWrite {
    assert!(world.main.tick().is_empty());
    world.clock.advance(tuning::CLIPBOARD_RETRY_DELAY - TimeSpan::from_ticks(1));
    assert!(world.main.tick().is_empty());
    assert_eq!(world.main.next_tick(), Some(TimeSpan::from_ticks(1)));
    world.clock.advance(TimeSpan::from_ticks(1));
    write(world.main.tick().pop())
}

#[test]
fn 複製run網址() {
    let mut world = world();
    let copy = copy_run_url(&mut world);
    assert_eq!(copy.text, "https://github.com/octo-org/sample-app/actions/runs/1");
    assert_eq!(world.snackbar(), None);
    world.main.finish_clipboard(&world.host, copy.id, Ok(()));
    assert_eq!(world.snackbar().as_deref(), Some("已複製 run 網址。"));
}

/// spec §10.9：重試 3 次，每次間隔 100 毫秒，仍失敗就顯示訊息。
#[test]
fn 剪貼簿被佔用時重試3次才放棄() {
    let mut world = world();
    let copy = copy_run_url(&mut world);
    for _ in 0..tuning::CLIPBOARD_RETRIES {
        world.main.finish_clipboard(&world.host, copy.id, busy());
        assert_eq!(world.snackbar(), None);
        assert_eq!(retry(&mut world), copy);
    }
    world.main.finish_clipboard(&world.host, copy.id, busy());
    assert_eq!(world.snackbar().as_deref(), Some(BUSY));
    assert!(world.host.error_log_text().contains("複製到剪貼簿失敗"));

    // 已經放棄：不再重試，晚到的結果也不算。
    world.clock.advance(TimeSpan::from_secs(1));
    assert!(world.main.tick().is_empty());
    world.main.finish_clipboard(&world.host, copy.id, Ok(()));
    assert_eq!(world.snackbar().as_deref(), Some(BUSY));
}

#[test]
fn 重試成功時照常顯示已複製() {
    let mut world = world();
    let copy = copy_run_url(&mut world);
    world.main.finish_clipboard(&world.host, copy.id, busy());
    retry(&mut world);
    world.main.finish_clipboard(&world.host, copy.id, Ok(()));
    assert_eq!(world.snackbar().as_deref(), Some("已複製 run 網址。"));
    assert_eq!(world.host.error_log_text(), "");
}

#[test]
fn 不是被佔用的錯誤不重試() {
    let mut world = world();
    let copy = copy_run_url(&mut world);
    world.main.finish_clipboard(&world.host, copy.id, Err(CoreError::Panic("boom".into())));
    assert_eq!(world.snackbar().as_deref(), Some(UNEXPECTED));
    assert!(world.host.error_log_text().contains("複製 run 網址"));
}

/// spec §10.9。
#[test]
fn 複製失敗log放進剪貼簿後顯示引擎的訊息() {
    let mut world = world();
    let request = copy_failed_log(&mut world);
    assert_eq!((request.repo_id, request.run_id), (100, 1));
    assert_eq!(world.snackbar().as_deref(), Some("正在取得失敗的 job log…"));

    let result = CopyLogResult { success: true, text: Some("log".into()), message: "copied 1 job".into() };
    let copy = write(world.main.finish_copy_failed_log(&world.host, Ok(result)));
    assert_eq!(copy.text, "log");
    world.main.finish_clipboard(&world.host, copy.id, Ok(()));
    assert_eq!(world.snackbar().as_deref(), Some("copied 1 job"));
}

#[test]
fn 沒有log可複製時只顯示訊息() {
    for success in [false, true] {
        let mut world = world();
        copy_failed_log(&mut world);
        let result = CopyLogResult { success, text: None, message: "nothing to copy".into() };
        assert!(world.main.finish_copy_failed_log(&world.host, Ok(result)).is_none());
        assert_eq!(world.snackbar().as_deref(), Some("nothing to copy"));
    }
}

/// 有文字但沒有成功（C# 版只看 Success）：不放進剪貼簿。
#[test]
fn 沒有成功時不碰剪貼簿() {
    let mut world = world();
    let result = CopyLogResult { success: false, text: Some("partial".into()), message: "failed".into() };
    assert!(world.main.finish_copy_failed_log(&world.host, Ok(result)).is_none());
}

#[test]
fn 程式正在結束時不顯示複製的結果() {
    for error in [CoreError::Cancelled, CoreError::Disposed] {
        let mut world = world();
        let request = copy_failed_log(&mut world);
        world.main.closed();
        assert!(request.cancel.is_cancelled());
        assert!(world.main.finish_copy_failed_log(&world.host, Err(error)).is_none());
        assert_eq!(world.snackbar(), None);
        assert_eq!(world.host.error_log_text(), "");
    }
}

#[test]
fn 複製失敗log的未預期錯誤寫記錄並提示() {
    let mut world = world();
    let error = CoreError::Panic("index out of bounds".into());
    assert!(world.main.finish_copy_failed_log(&world.host, Err(error)).is_none());
    assert_eq!(world.snackbar().as_deref(), Some(UNEXPECTED));
    let log = world.host.error_log_text();
    assert!(log.contains("複製失敗 log") && log.contains("index out of bounds"), "{log}");
}

/// job log 可能含機密。
#[test]
fn 除錯輸出不含要複製的內容() {
    let mut world = world();
    let result = CopyLogResult { success: true, text: Some("SECRET".into()), message: String::new() };
    let effect = world.main.finish_copy_failed_log(&world.host, Ok(result));
    assert!(!format!("{effect:?}").contains("SECRET"));
}
