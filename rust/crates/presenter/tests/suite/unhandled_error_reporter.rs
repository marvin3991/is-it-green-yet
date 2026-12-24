//! UnhandledErrorReporterTests.cs，以及 App.xaml.cs 的 `ShowError`（C# 版沒有測試）。
//!
//! 事件依發生順序記成字串：`log:訊息`、`dialog:訊息`、`unrecoverable`、`shutdown`。記錄從真的 error.log 讀回來，標題一起驗證。

use std::collections::VecDeque;
use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_presenter::app_lifetime::AppLifetime;
use iigy_presenter::dialogs::ErrorDialogView;
use iigy_presenter::unhandled_error_reporter::{
    AfterReport, AppErrors, ErrorBox, ErrorBoxKind, ErrorEffect, UnhandledErrorReporter,
};
use iigy_presenter::window_navigator::DialogPlacement;
use iigy_test_support::{FAKE_TOKEN, ManualClock, TempWorkspace};

fn error(message: &str) -> CoreError {
    CoreError::InvalidOperation(message.to_owned())
}

/// C# 測試用的 `OutOfMemoryException`。
fn out_of_memory(message: &str) -> CoreError {
    const ERROR_OUTOFMEMORY: i32 = 14;
    CoreError::Os { code: ERROR_OUTOFMEMORY, message: message.to_owned() }
}

struct Log {
    workspace: TempWorkspace,
    error_log: Arc<ErrorLog>,
    seen: usize,
}

impl Log {
    fn new() -> Self {
        let workspace = TempWorkspace::new();
        let clock = ManualClock::new(DateTimeOffset::new((2026, 10, 24), (2, 0, 0), TimeSpan::ZERO));
        let error_log = Arc::new(ErrorLog::new(workspace.root(), Arc::new(SecretRedactor::new()), clock));
        Self { workspace, error_log, seen: 0 }
    }

    /// 上次讀過之後新增的紀錄，每一筆是（標題、內容）。
    fn new_entries(&mut self) -> Vec<(String, String)> {
        let text = std::fs::read_to_string(self.workspace.paths().error_log_path()).unwrap_or_default();
        let entries: Vec<(String, String)> = text
            .trim_start_matches('\u{feff}')
            .split("\r\n\r\n")
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                let (head, body) = entry.split_once("\r\n").expect("two lines");
                (head.split_once("] ").expect("time").1.to_owned(), body.to_owned())
            })
            .collect();
        let new = entries[self.seen..].to_vec();
        self.seen = entries.len();
        new
    }
}

type WhileOpen = Box<dyn FnMut(&mut Harness) -> Result<(), CoreError>>;

struct Harness {
    reporter: UnhandledErrorReporter,
    lifetime: AppLifetime,
    log: Log,
    events: Vec<String>,
    queue: VecDeque<()>,
    /// 對話框「開著」的期間執行，模擬巢狀迴圈裡發生的事。
    while_dialog_open: Option<WhileOpen>,
}

impl Harness {
    fn new() -> Self {
        let log = Log::new();
        let mut reporter = UnhandledErrorReporter::default();
        reporter.set_error_log(log.error_log.clone());
        Self {
            reporter,
            lifetime: AppLifetime::new(),
            log,
            events: Vec::new(),
            queue: VecDeque::new(),
            while_dialog_open: None,
        }
    }

    fn report(&mut self, error: CoreError) {
        let after = self.reporter.report(error, &mut self.lifetime);
        self.follow(after);
    }

    fn request_shutdown(&mut self) {
        if self.lifetime.request_shutdown() {
            self.events.push("shutdown".to_owned());
        }
    }

    fn follow(&mut self, after: AfterReport) {
        for (context, body) in self.log.new_entries() {
            let message = body.split_once(": ").map_or(body.as_str(), |(_, message)| message);
            self.events.push(match context.as_str() {
                "未處理的例外" => format!("log:{message}"),
                "無法復原的錯誤" => "unrecoverable".to_owned(),
                other => panic!("unexpected log entry {other}"),
            });
        }
        match after {
            AfterReport::Logged => {}
            AfterReport::QueueDialog => self.queue.push_back(()),
            AfterReport::Quit => self.events.push("shutdown".to_owned()),
        }
    }

    /// 處理完 UI 佇列裡的東西。
    fn drain(&mut self) {
        while self.queue.pop_front().is_some() {
            let Some(error) = self.reporter.next_dialog(&self.lifetime) else { continue };
            self.events.push(format!("dialog:{error}"));
            let result = match self.while_dialog_open.take() {
                Some(mut work) => work(self),
                None => Ok(()),
            };
            let after = self.reporter.dialog_closed(result, &mut self.lifetime);
            self.follow(after);
        }
    }

    #[track_caller]
    fn assert_events(&self, expected: &[&str]) {
        assert_eq!(self.events, expected);
    }
}

#[test]
fn 不在回報的同一個呼叫裡開錯誤框() {
    // 12-13：處理常式在出錯的那則視窗訊息裡直接開模態框，排著的結束程式就在巢狀迴圈裡提前執行。
    let mut h = Harness::new();

    h.report(error("壞了"));

    h.assert_events(&["log:壞了"]);
    h.drain();
    h.assert_events(&["log:壞了", "dialog:壞了"]);
}

#[test]
fn 錯誤框出現前接連出錯_只開一個框() {
    let mut h = Harness::new();

    h.report(error("第一個"));
    h.report(error("第二個"));
    h.drain();

    h.assert_events(&["log:第一個", "log:第二個", "dialog:第一個"]);
}

#[test]
fn 錯誤框開著時又出錯_只寫記錄不疊框() {
    let mut h = Harness::new();
    h.while_dialog_open = Some(Box::new(|h| {
        h.report(error("框開著時又壞"));
        Ok(())
    }));

    h.report(error("壞了"));
    h.drain();

    h.assert_events(&["log:壞了", "dialog:壞了", "log:框開著時又壞"]);
}

#[test]
fn 錯誤框關掉之後再出錯_會再開框() {
    let mut h = Harness::new();

    h.report(error("第一次"));
    h.drain();
    h.report(error("第二次"));
    h.drain();

    h.assert_events(&["log:第一次", "dialog:第一次", "log:第二次", "dialog:第二次"]);
}

#[test]
fn 錯誤框本身丟例外_只寫記錄_不再開框() {
    let mut h = Harness::new();
    h.while_dialog_open = Some(Box::new(|_| Err(error("框壞了"))));

    h.report(error("壞了"));
    h.drain();
    h.assert_events(&["log:壞了", "dialog:壞了", "log:框壞了"]);

    // C# 版沒有驗證的後半段：失敗的框也算關掉了，之後的錯誤照樣開框。
    h.report(error("之後"));
    h.drain();
    h.assert_events(&["log:壞了", "dialog:壞了", "log:框壞了", "log:之後", "dialog:之後"]);
}

#[test]
fn 要求結束之後出錯_只寫記錄() {
    let mut h = Harness::new();

    h.request_shutdown();
    h.report(error("結束中壞了"));
    h.drain();

    h.assert_events(&["shutdown", "log:結束中壞了"]);
}

#[test]
fn 要求結束之後遇到無法復原的錯誤_也只寫記錄() {
    // 使用者已經選了結束（例如主視窗關閉途中畫面引擎失效）：不必再通知。
    let mut h = Harness::new();

    h.request_shutdown();
    h.report(out_of_memory("結束中記憶體不足"));
    h.drain();

    h.assert_events(&["shutdown", "log:結束中記憶體不足"]);
    assert!(!h.reporter.unrecoverable_notice_pending());
}

#[test]
fn 排好的錯誤框輪到時已經要求結束_就不開() {
    let mut h = Harness::new();

    h.report(error("壞了"));
    h.request_shutdown();
    h.drain();

    h.assert_events(&["log:壞了", "shutdown"]);
}

#[test]
fn Windows工作階段結束中出錯_只寫記錄() {
    let mut h = Harness::new();

    h.lifetime.mark_session_ending();
    h.report(error("登出中壞了"));
    h.drain();

    h.assert_events(&["log:登出中壞了"]);
}

#[test]
fn 無法復原的錯誤_馬上要求結束_不開框() {
    // 通知框由 App 在結束時（系統匣等都收掉之後）才顯示，不擋住結束。
    let mut h = Harness::new();

    h.report(out_of_memory("記憶體不足"));

    h.assert_events(&["log:記憶體不足", "unrecoverable", "shutdown"]);
    assert!(h.reporter.unrecoverable_notice_pending());
    h.drain();
    h.assert_events(&["log:記憶體不足", "unrecoverable", "shutdown"]);
}

#[test]
fn 無法復原之後再出任何錯誤_都只寫記錄() {
    let mut h = Harness::new();

    h.report(out_of_memory("記憶體不足"));
    h.report(error("一般錯誤"));
    h.report(out_of_memory("又記憶體不足"));
    h.drain();

    h.assert_events(&["log:記憶體不足", "unrecoverable", "shutdown", "log:一般錯誤", "log:又記憶體不足"]);
}

#[test]
fn 錯誤框還沒出現就遇到無法復原的錯誤_不開框() {
    let mut h = Harness::new();

    h.report(error("壞了"));
    h.report(out_of_memory("記憶體不足"));
    h.drain();

    h.assert_events(&["log:壞了", "log:記憶體不足", "unrecoverable", "shutdown"]);
}

#[test]
fn 錯誤框開著時遇到無法復原的錯誤_要求結束() {
    // 12-13：錯誤框本身也畫不出來（畫面引擎已經失效），它自己的視窗訊息又出錯。
    let mut h = Harness::new();
    h.while_dialog_open = Some(Box::new(|h| {
        h.report(out_of_memory("框裡記憶體不足"));
        Ok(())
    }));

    h.report(error("壞了"));
    h.drain();

    h.assert_events(&["log:壞了", "dialog:壞了", "log:框裡記憶體不足", "unrecoverable", "shutdown"]);
}

#[test]
fn 錯誤框本身丟出無法復原的錯誤_要求結束() {
    let mut h = Harness::new();
    h.while_dialog_open = Some(Box::new(|_| Err(out_of_memory("框裡記憶體不足"))));

    h.report(error("壞了"));
    h.drain();

    h.assert_events(&["log:壞了", "dialog:壞了", "log:框裡記憶體不足", "unrecoverable", "shutdown"]);
}

#[test]
fn 錯誤框建立失敗是無法復原的錯誤_交給回報並要求結束() {
    // 建立或顯示對話框時的錯誤（例如記憶體不足）要交回來分類，不能只開退路框。
    let mut h = Harness::new();

    let after = h.reporter.try_report_unrecoverable(out_of_memory("建立對話框時記憶體不足"), &mut h.lifetime);

    h.follow(after.expect("handled"));
    h.assert_events(&["log:建立對話框時記憶體不足", "unrecoverable", "shutdown"]);
}

#[test]
fn 錯誤框建立失敗是一般錯誤_交還呼叫端改用退路框() {
    let mut h = Harness::new();

    let returned = h.reporter.try_report_unrecoverable(error("資源載入失敗"), &mut h.lifetime);

    assert_eq!(returned.expect_err("given back").to_string(), "資源載入失敗");
    h.follow(AfterReport::Logged);
    h.assert_events(&[]);
}

#[test]
fn 結束途中錯誤框建立失敗_只寫記錄_也不開退路框() {
    let mut h = Harness::new();

    h.request_shutdown();
    let after = h.reporter.try_report_unrecoverable(out_of_memory("結束中記憶體不足"), &mut h.lifetime);

    h.follow(after.expect("handled"));
    h.assert_events(&["shutdown", "log:結束中記憶體不足"]);
}

#[test]
fn UI層判定畫面引擎失效_不看錯誤種類就結束() {
    let mut h = Harness::new();

    let after = h.reporter.report_unrecoverable(&error("裝置不見了"), &mut h.lifetime);
    h.follow(after);
    let after = h.reporter.report_unrecoverable(&error("又一次"), &mut h.lifetime);
    h.follow(after);

    h.assert_events(&["log:裝置不見了", "unrecoverable", "shutdown", "log:又一次"]);
    assert!(h.reporter.unrecoverable_notice_pending());
}

#[test]
fn 還沒有記錄檔時照樣開框() {
    // 資料夾建立之前出錯：沒有 error.log 可以寫。
    let mut reporter = UnhandledErrorReporter::default();
    let mut lifetime = AppLifetime::new();

    assert_eq!(reporter.report(error("很早就壞了"), &mut lifetime), AfterReport::QueueDialog);
    assert_eq!(reporter.next_dialog(&lifetime).unwrap().to_string(), "很早就壞了");
}

// ── App.ShowError ─────────────────────────────────────────────────

const DIALOG_ON_SCREEN: ErrorBoxKind = ErrorBoxKind::Dialog(DialogPlacement::CenterOfScreenInTaskbar);
const DIALOG_ON_WINDOW: ErrorBoxKind = ErrorBoxKind::Dialog(DialogPlacement::OverMainWindow);

fn app_errors(log: &Log) -> AppErrors {
    let mut errors = AppErrors::new(log.workspace.paths().error_log_path(), Arc::new(SecretRedactor::new()));
    errors.set_error_log(log.error_log.clone());
    errors
}

#[track_caller]
fn shown(effect: Option<ErrorEffect>) -> ErrorBox {
    match effect {
        Some(ErrorEffect::Show(error_box)) => error_box,
        other => panic!("{other:?}"),
    }
}

#[test]
fn 未預期錯誤的訊息指出記錄的位置並遮罩原因() {
    let log = Log::new();
    let mut errors = app_errors(&log);

    assert_eq!(errors.report(error(&format!("token {FAKE_TOKEN} 壞了"))), Some(ErrorEffect::QueueDialog));
    let error_box = shown(errors.run_queued(true));

    let path = log.workspace.paths().error_log_path();
    assert!(error_box.message.contains(&path.display().to_string()), "{}", error_box.message);
    assert!(error_box.message.contains("壞了"));
    assert!(!error_box.message.contains(FAKE_TOKEN));
    assert_eq!(error_box.kind, DIALOG_ON_WINDOW);
}

#[test]
fn 主視窗看不到時錯誤對話框在螢幕置中() {
    let log = Log::new();
    let error_box = app_errors(&log).show("無法開啟資料夾", false);

    assert_eq!((error_box.message.as_str(), error_box.kind), ("無法開啟資料夾", DIALOG_ON_SCREEN));
}

#[test]
fn 對話框還開著時又要顯示一個錯誤_改用系統訊息框() {
    let log = Log::new();
    let mut errors = app_errors(&log);

    let first = errors.show("第一個", true);
    let second = errors.show("第二個", true);
    assert_eq!((first.kind, second.kind), (DIALOG_ON_WINDOW, ErrorBoxKind::SystemMessageBox));

    // 系統訊息框關掉，對話框還開著。
    errors.closed(second);
    let third = errors.show("第三個", true);
    assert_eq!(third.kind, ErrorBoxKind::SystemMessageBox);

    errors.closed(first);
    assert_eq!(errors.show("第四個", true).kind, DIALOG_ON_WINDOW);
}

#[test]
fn 別的錯誤對話框開著時輪到未預期錯誤_用系統訊息框而且只有一個() {
    let mut log = Log::new();
    let mut errors = app_errors(&log);
    let rejected = errors.show("寫入被拒", true);

    assert_eq!(errors.report(error("壞了")), Some(ErrorEffect::QueueDialog));
    let error_box = shown(errors.run_queued(true));
    assert_eq!(error_box.kind, ErrorBoxKind::SystemMessageBox);

    // 系統訊息框還沒關掉。
    assert_eq!(errors.report(error("又壞了")), None);
    errors.closed(error_box);
    assert_eq!(errors.report(error("關掉之後")), Some(ErrorEffect::QueueDialog));
    errors.closed(rejected);
    assert_eq!(log.new_entries().len(), 3);
}

#[test]
fn 錯誤對話框失敗_記錄並改用系統訊息框() {
    let mut log = Log::new();
    let mut errors = app_errors(&log);
    assert_eq!(errors.report(error("壞了")), Some(ErrorEffect::QueueDialog));
    let error_box = shown(errors.run_queued(true));
    let message = error_box.message.clone();

    let fallback = shown(errors.failed(error_box, error("對話框載入失敗")));

    assert_eq!((fallback.message.clone(), fallback.kind), (message, ErrorBoxKind::SystemMessageBox));
    let entries = log.new_entries();
    assert_eq!(entries[1].0, "顯示錯誤對話框失敗，改用系統訊息框");
    assert!(entries[1].1.contains("對話框載入失敗"));

    // 退路框還沒關掉：未預期錯誤只寫記錄；一般的錯誤可以再用自己的對話框。
    assert_eq!(errors.report(error("又壞了")), None);
    assert_eq!(errors.show("寫入被拒", true).kind, DIALOG_ON_WINDOW);
    errors.closed(fallback);
    assert_eq!(errors.report(error("之後")), Some(ErrorEffect::QueueDialog));
}

#[test]
fn 錯誤對話框因為記憶體不足失敗_結束程式不開退路框() {
    let log = Log::new();
    let mut errors = app_errors(&log);
    let error_box = errors.show("寫入被拒", true);

    assert_eq!(errors.failed(error_box, out_of_memory("記憶體不足")), Some(ErrorEffect::Quit));

    assert!(errors.lifetime.is_shutdown_requested());
    let notice = errors.exit_notice().expect("notice");
    assert!(notice.contains(&log.workspace.paths().error_log_path().display().to_string()), "{notice}");
}

#[test]
fn 系統訊息框也失敗_當成未預期的錯誤() {
    let mut log = Log::new();
    let mut errors = app_errors(&log);
    let dialog = errors.show("第一個", true);
    let system = errors.show("第二個", true);

    assert_eq!(errors.failed(system, error("訊息框開不起來")), Some(ErrorEffect::QueueDialog));
    let unexpected = shown(errors.run_queued(true));
    // 未預期錯誤的系統訊息框失敗：只寫記錄，不會一直重開。
    assert_eq!(errors.failed(unexpected, error("還是開不起來")), None);
    errors.closed(dialog);

    let contexts: Vec<String> = log.new_entries().into_iter().map(|(context, _)| context).collect();
    assert_eq!(contexts, ["未處理的例外", "未處理的例外"]);
}

#[test]
fn 沒有無法復原的錯誤時結束不通知() {
    let log = Log::new();
    let mut errors = app_errors(&log);
    assert_eq!(errors.report(error("壞了")), Some(ErrorEffect::QueueDialog));
    let _ = errors.lifetime.request_shutdown();

    assert_eq!(errors.run_queued(true), None);
    assert_eq!(errors.exit_notice(), None);
}

#[test]
fn 系統匣的開啟資料夾失敗時寫記錄並用錯誤對話框() {
    let mut log = Log::new();
    let mut errors = app_errors(&log);

    assert_eq!(errors.finish_open_data_folder(Ok(()), false), None);
    let shown = errors.finish_open_data_folder(Err(error("存取被拒")), false).expect("a box");

    assert_eq!(shown.message, "無法開啟資料夾，詳細內容已記錄到 error.log。");
    assert_eq!(shown.kind, ErrorBoxKind::Dialog(DialogPlacement::CenterOfScreenInTaskbar));
    assert_eq!(shown.dialog_view(), ErrorDialogView::new("IsItGreenYet", shown.message.clone()));
    let contexts: Vec<String> = log.new_entries().into_iter().map(|(context, _)| context).collect();
    assert_eq!(contexts, ["開啟資料夾失敗"]);
}
