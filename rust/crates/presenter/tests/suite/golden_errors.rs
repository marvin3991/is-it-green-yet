//! 未預期錯誤與結束程式和 C# 版逐步比對：回報、對話框開著時又出錯、對話框失敗、關閉主視窗、登出，依序發生的事要相同。

use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::logging::{ErrorLog, SecretRedactor};
use iigy_presenter::app_lifetime::AppLifetime;
use iigy_presenter::unhandled_error_reporter::{AfterReport, UnhandledErrorReporter};
use iigy_test_support::{ManualClock, TempWorkspace};
use serde_json::{Value, json};

use crate::shell_support::{LogReader, assert_no_differences, golden_lines, read, start};

fn ordinary(message: &str) -> CoreError {
    CoreError::InvalidOperation(message.to_owned())
}

fn out_of_memory(message: &str) -> CoreError {
    CoreError::Os { code: 14, message: message.to_owned() }
}

struct Script {
    reporter: UnhandledErrorReporter,
    lifetime: AppLifetime,
    workspace: TempWorkspace,
    log: LogReader,
    events: Vec<String>,
    /// 排進 UI 佇列的「顯示錯誤對話框」。
    queued: usize,
}

impl Script {
    fn new(workspace: TempWorkspace) -> Self {
        let error_log =
            Arc::new(ErrorLog::new(workspace.root(), Arc::new(SecretRedactor::new()), ManualClock::new(start())));
        let mut reporter = UnhandledErrorReporter::default();
        reporter.set_error_log(error_log);
        Self {
            reporter,
            lifetime: AppLifetime::new(),
            workspace,
            log: LogReader::default(),
            events: Vec::new(),
            queued: 0,
        }
    }

    fn report(&mut self, error: CoreError) {
        let message = error.to_string();
        let after = self.reporter.report(error, &mut self.lifetime);
        self.follow(after, &message);
    }

    /// `message` 是剛剛回報的錯誤：記錄裡只比標題，訊息從這裡來。
    fn follow(&mut self, after: AfterReport, message: &str) {
        for context in self.log.new_entries(&read(&self.workspace.paths().error_log_path())) {
            self.events.push(match context.as_str() {
                "未處理的例外" => format!("log:{message}"),
                "無法復原的錯誤" => "unrecoverable".to_owned(),
                other => panic!("{other}"),
            });
        }
        match after {
            AfterReport::Logged => {}
            AfterReport::QueueDialog => self.queued += 1,
            AfterReport::Quit => self.quit(true),
        }
    }

    fn quit(&mut self, quit: bool) {
        if quit {
            self.events.push("quit".to_owned());
        }
    }

    fn try_report(&mut self, error: CoreError) {
        let message = error.to_string();
        let handled = match self.reporter.try_report_unrecoverable(error, &mut self.lifetime) {
            Ok(after) => {
                self.follow(after, &message);
                "handled:True"
            }
            Err(_) => "handled:False",
        };
        self.events.push(handled.to_owned());
    }

    fn apply(&mut self, op: &str, inner: &[&str]) {
        match op {
            "ordinary" => self.report(ordinary("ordinary")),
            "memory" => self.report(out_of_memory("memory")),
            "try_ordinary" => self.try_report(ordinary("ordinary")),
            "try_memory" => self.try_report(out_of_memory("memory")),
            "run" => self.run_queued(inner),
            "quit" => {
                let quit = self.lifetime.request_shutdown();
                self.quit(quit);
            }
            "session_ending" => self.lifetime.mark_session_ending(),
            "closing" => self.lifetime.main_window_closing(false),
            "closing_cancelled" => self.lifetime.main_window_closing(true),
            "closed" => {
                self.lifetime.main_window_closing(false);
                let quit = self.lifetime.main_window_closed();
                self.quit(quit);
            }
            other => panic!("{other}"),
        }
    }

    fn run_queued(&mut self, inner: &[&str]) {
        if self.queued == 0 {
            return;
        }
        self.queued -= 1;
        let Some(error) = self.reporter.next_dialog(&self.lifetime) else { return };
        self.events.push(format!("dialog:{error}"));

        let mut result = Ok(());
        for op in inner {
            match *op {
                "throw_ordinary" => result = Err(ordinary("dialog")),
                "throw_memory" => result = Err(out_of_memory("dialog")),
                op => self.apply(op, &[]),
            }
        }
        let after = self.reporter.dialog_closed(result, &mut self.lifetime);
        self.follow(after, "dialog");
    }
}

#[test]
fn 依序發生的事相同() {
    let mut differences = Vec::new();
    let mut dialogs = 0;
    for (index, line) in golden_lines("error_scripts").iter().enumerate() {
        let mut script = Script::new(TempWorkspace::new());
        for (at, step) in line["steps"].as_array().unwrap().iter().enumerate() {
            let inner: Vec<&str> = step["inner"].as_array().unwrap().iter().map(|op| op.as_str().unwrap()).collect();
            script.apply(step["op"].as_str().unwrap(), &inner);

            let actual = json!(std::mem::take(&mut script.events));
            dialogs += usize::from(actual.to_string().contains("dialog:"));
            let requested = Value::from(script.lifetime.is_shutdown_requested());
            if (&step["events"], &step["requested"]) != (&actual, &requested) {
                differences.push(format!("第 {index} 段第 {at} 步：{step} / Rust {actual} {requested}"));
                break;
            }
        }
    }
    assert!(dialogs > 50, "只有 {dialogs} 步真的開了對話框");
    assert_no_differences(&differences);
}
