//! 未預期錯誤的處理：寫記錄、只跳一個對話框（UnhandledErrorReporter.cs，以及 App.xaml.cs 的 `ShowError` 與 `UnhandledErrorUi`；spec §15）。
//!
//! App 用 `iigy_core::error::attempt` 包住每一個 UI 事件，攔到的錯誤（含 panic）交給 [`AppErrors::report`]。
//! C# 版在這裡直接操作 Dispatcher 與視窗；這裡只回傳接下來要做的事（[`ErrorEffect`]），由 App 執行。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::localization;
use iigy_core::logging::{ErrorLog, SecretRedactor};

use crate::app_lifetime::AppLifetime;
use crate::app_startup::APP_TITLE;
use crate::dialogs::ErrorDialogView;
use crate::ui_failure_classifier;
use crate::window_navigator::{DialogPlacement, OPEN_DATA_FOLDER_FAILED_CONTEXT};

/// [`UnhandledErrorReporter`] 記下錯誤之後，App 還要做什麼。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum AfterReport {
    /// 已經寫進 error.log，沒有別的事。
    Logged,
    /// 把「顯示錯誤對話框」排到 UI 佇列的最後面，輪到時呼叫 [`UnhandledErrorReporter::next_dialog`]。
    QueueDialog,
    /// 結束訊息迴圈。
    Quit,
}

/// UI 執行緒的未預期錯誤：一律寫 error.log，要跳的對話框排進 UI 佇列、等出錯的那則訊息處理完才開。只在 UI 執行緒使用。
///
/// 在出錯的訊息裡直接開模態框，等於在任意的呼叫堆疊中間跑巢狀訊息迴圈：已經排好的結束程式等操作會在裡面提前執行，
/// 碰到外層還沒做完的事（例如還在關閉中的視窗）就再出錯（C# 版 2026-12-13 的錯誤框）。
///
/// - 已經要求結束（[`AppLifetime::is_shutdown_requested`]）：只寫記錄，結束途中不再開對話框。
/// - 對話框排好或開著時又出錯：只寫記錄，不疊第二個框（對話框已經指出 error.log 的位置）。
/// - 無法復原（[`ui_failure_classifier`]）：馬上要求結束，之後的錯誤因此一律只寫記錄；通知等結束收尾之後才顯示
///   （[`Self::unrecoverable_notice_pending`]），不擋住結束。
#[derive(Default)]
pub struct UnhandledErrorReporter {
    /// 資料夾還沒建立之前沒有 error.log；那時的錯誤只有對話框。
    error_log: Option<Arc<ErrorLog>>,
    /// 排好、還沒輪到顯示的錯誤。
    queued: Option<CoreError>,
    /// 對話框已經排好或正開著。
    dialog_pending: bool,
    unrecoverable_notice_pending: bool,
}

impl UnhandledErrorReporter {
    pub fn set_error_log(&mut self, error_log: Arc<ErrorLog>) {
        self.error_log = Some(error_log);
    }

    pub fn report(&mut self, error: CoreError, lifetime: &mut AppLifetime) -> AfterReport {
        self.log(&error);
        if lifetime.is_shutdown_requested() {
            return AfterReport::Logged;
        }

        if ui_failure_classifier::is_unrecoverable(&error) {
            return self.give_up(lifetime);
        }

        if self.dialog_pending {
            return AfterReport::Logged;
        }

        self.dialog_pending = true;
        self.queued = Some(error);
        AfterReport::QueueDialog
    }

    /// UI 層自己判定畫面引擎已經不能用：不看錯誤的種類，照無法復原處理。
    pub fn report_unrecoverable(&mut self, error: &CoreError, lifetime: &mut AppLifetime) -> AfterReport {
        self.log(error);
        if lifetime.is_shutdown_requested() { AfterReport::Logged } else { self.give_up(lifetime) }
    }

    /// 開錯誤對話框失敗時：無法復原就照 [`Self::report`] 處理，呼叫端不要再開退路的系統訊息框；
    /// 其他錯誤把它還給呼叫端、不做任何事，由呼叫端照原本的方式記錄並改用退路。
    pub fn try_report_unrecoverable(
        &mut self,
        error: CoreError,
        lifetime: &mut AppLifetime,
    ) -> Result<AfterReport, CoreError> {
        if ui_failure_classifier::is_unrecoverable(&error) { Ok(self.report(error, lifetime)) } else { Err(error) }
    }

    /// 輪到排好的對話框：回傳要顯示的錯誤，顯示完一定要呼叫 [`Self::dialog_closed`]。
    /// 排好之後才要求結束（包括判定無法復原）時回 `None`，不開。
    pub fn next_dialog(&mut self, lifetime: &AppLifetime) -> Option<CoreError> {
        let error = self.queued.take()?;
        if lifetime.is_shutdown_requested() {
            self.dialog_pending = false;
            return None;
        }
        Some(error)
    }

    /// 對話框關掉了；`Err` 是對話框本身失敗。照樣分類，但這時還算「開著」，一般錯誤只寫記錄，不會一直重開失敗的對話框。
    pub fn dialog_closed(&mut self, result: Result<(), CoreError>, lifetime: &mut AppLifetime) -> AfterReport {
        let after = match result {
            Ok(()) => AfterReport::Logged,
            Err(error) => self.report(error, lifetime),
        };
        self.dialog_pending = false;
        after
    }

    /// 判定過無法復原：結束收尾之後要通知使用者。
    pub fn unrecoverable_notice_pending(&self) -> bool {
        self.unrecoverable_notice_pending
    }

    fn give_up(&mut self, lifetime: &mut AppLifetime) -> AfterReport {
        if let Some(error_log) = &self.error_log {
            error_log.write_message("無法復原的錯誤", "畫面無法再顯示或記憶體不足，結束程式，收尾後通知使用者。");
        }
        self.unrecoverable_notice_pending = true;
        if lifetime.request_shutdown() { AfterReport::Quit } else { AfterReport::Logged }
    }

    fn log(&self, error: &CoreError) {
        if let Some(error_log) = &self.error_log {
            error_log.write("未處理的例外", error);
        }
    }
}

/// 要顯示的錯誤。顯示期間由 App 保管，關掉後交回 [`AppErrors::closed`]，顯示不出來時交給 [`AppErrors::failed`]。
#[derive(Debug, PartialEq, Eq)]
pub struct ErrorBox {
    pub message: String,
    pub kind: ErrorBoxKind,
    /// 未預期錯誤的框：關掉之前再來的未預期錯誤只寫記錄。
    unexpected: bool,
}

impl ErrorBox {
    /// [`ErrorBoxKind::Dialog`] 的內容；標題一律是 [`APP_TITLE`]。
    pub fn dialog_view(&self) -> ErrorDialogView {
        ErrorDialogView::new(APP_TITLE, self.message.clone())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorBoxKind {
    /// 自己的錯誤對話框，內容是 [`ErrorBox::dialog_view`]。
    Dialog(DialogPlacement),
    /// 系統訊息框（標題 [`APP_TITLE`]、只有「確定」、錯誤圖示、沒有 owner），對話框不能用時的退路。
    SystemMessageBox,
}

/// 錯誤處理之後 App 要做的事。
#[derive(Debug, PartialEq, Eq)]
pub enum ErrorEffect {
    /// 排到 UI 佇列的最後面，輪到時呼叫 [`AppErrors::run_queued`]。不可以在目前的呼叫裡直接做。
    QueueDialog,
    Show(ErrorBox),
    /// 結束訊息迴圈。
    Quit,
}

/// App 的錯誤出口：未預期錯誤、一般的錯誤訊息，以及結束時的通知。
///
/// 這是錯誤路徑，對話框本身不能讓訊息消失：顯示不出來，或對話框還開著時又要顯示一個錯誤，都改用系統訊息框。
/// 例外是無法復原的失敗，交給 [`UnhandledErrorReporter`] 結束程式。
pub struct AppErrors {
    pub lifetime: AppLifetime,
    reporter: UnhandledErrorReporter,
    redactor: Arc<SecretRedactor>,
    error_log: Option<Arc<ErrorLog>>,
    error_log_path: PathBuf,
    dialog_open: bool,
}

impl AppErrors {
    /// `redactor` 要和 error.log、引擎用同一個。
    pub fn new(error_log_path: PathBuf, redactor: Arc<SecretRedactor>) -> Self {
        Self {
            lifetime: AppLifetime::new(),
            reporter: UnhandledErrorReporter::default(),
            redactor,
            error_log: None,
            error_log_path,
            dialog_open: false,
        }
    }

    /// 資料夾建立之後才有 error.log（[`crate::app_startup::launch`] 會呼叫）。
    pub fn set_error_log(&mut self, error_log: Arc<ErrorLog>) {
        self.reporter.set_error_log(error_log.clone());
        self.error_log = Some(error_log);
    }

    pub fn redactor(&self) -> &Arc<SecretRedactor> {
        &self.redactor
    }

    /// UI 執行緒攔到的未預期錯誤。
    #[must_use]
    pub fn report(&mut self, error: CoreError) -> Option<ErrorEffect> {
        effect_of(self.reporter.report(error, &mut self.lifetime))
    }

    /// UI 層判定畫面引擎已經不能用。
    #[must_use]
    pub fn report_unrecoverable(&mut self, error: &CoreError) -> Option<ErrorEffect> {
        effect_of(self.reporter.report_unrecoverable(error, &mut self.lifetime))
    }

    /// [`ErrorEffect::QueueDialog`] 輪到了。
    #[must_use]
    pub fn run_queued(&mut self, main_window_visible: bool) -> Option<ErrorEffect> {
        let error = self.reporter.next_dialog(&self.lifetime)?;
        let message = self.unexpected_message(&error);
        Some(ErrorEffect::Show(self.open(message, main_window_visible, true)))
    }

    /// 顯示一則錯誤訊息（啟動失敗、寫入被拒等）。主視窗看得到時擺在它上面，看不到時在螢幕置中並出現在工作列。
    pub fn show(&mut self, message: impl Into<String>, main_window_visible: bool) -> ErrorBox {
        self.open(message.into(), main_window_visible, false)
    }

    /// 系統匣選單的「開啟資料夾」的結果：開不起來時寫 error.log，用錯誤對話框提示（這時主視窗通常收在系統匣，看不到訊息條）。
    #[must_use]
    pub fn finish_open_data_folder(
        &mut self,
        result: Result<(), CoreError>,
        main_window_visible: bool,
    ) -> Option<ErrorBox> {
        let error = result.err()?;
        if let Some(error_log) = &self.error_log {
            error_log.write(OPEN_DATA_FOLDER_FAILED_CONTEXT, &error);
        }
        let message = localization::of(localization::current()).common_folder_failed;
        Some(self.show(message, main_window_visible))
    }

    pub fn closed(&mut self, error_box: ErrorBox) {
        self.release(&error_box);
        if error_box.unexpected {
            // 正常關掉時沒有別的事。
            let _ = self.reporter.dialog_closed(Ok(()), &mut self.lifetime);
        }
    }

    /// 顯示不出來。自己的對話框失敗時改用系統訊息框；系統訊息框也失敗就當成未預期的錯誤。
    #[must_use]
    pub fn failed(&mut self, error_box: ErrorBox, error: CoreError) -> Option<ErrorEffect> {
        self.release(&error_box);
        if error_box.kind == ErrorBoxKind::SystemMessageBox {
            return effect_of(if error_box.unexpected {
                self.reporter.dialog_closed(Err(error), &mut self.lifetime)
            } else {
                self.reporter.report(error, &mut self.lifetime)
            });
        }

        match self.reporter.try_report_unrecoverable(error, &mut self.lifetime) {
            Ok(after) => {
                if error_box.unexpected {
                    let _ = self.reporter.dialog_closed(Ok(()), &mut self.lifetime);
                }
                effect_of(after)
            }
            Err(error) => {
                if let Some(error_log) = &self.error_log {
                    error_log.write("顯示錯誤對話框失敗，改用系統訊息框", &error);
                }
                Some(ErrorEffect::Show(ErrorBox { kind: ErrorBoxKind::SystemMessageBox, ..error_box }))
            }
        }
    }

    /// 結束收尾之後要用系統訊息框顯示的通知：視窗、系統匣都收掉、單一實例也放開之後才顯示，使用者看完就能重新開啟。
    pub fn exit_notice(&self) -> Option<String> {
        self.reporter.unrecoverable_notice_pending().then(|| {
            let text = localization::of(localization::current());
            localization::format(text.error_unrecoverable_with_log, &[&self.error_log_path.display().to_string()])
        })
    }

    /// 未預期錯誤的訊息：error.log 的位置加上原因（遮罩過）。
    pub fn unexpected_message(&self, error: &CoreError) -> String {
        let text = localization::of(localization::current());
        self.message_about(text.error_unexpected_with_log, &self.error_log_path, error)
    }

    /// `template` 的 `{0}` 是檔案的位置，`{1}` 是原因（遮罩過）。
    pub(crate) fn message_about(&self, template: &str, path: &Path, error: &CoreError) -> String {
        let reason = self.redactor.redact(&error.to_string());
        localization::format(template, &[&path.display().to_string(), &reason])
    }

    pub(crate) fn error_log(&self) -> Option<&ErrorLog> {
        self.error_log.as_deref()
    }

    fn open(&mut self, message: String, main_window_visible: bool, unexpected: bool) -> ErrorBox {
        let kind = if std::mem::replace(&mut self.dialog_open, true) {
            ErrorBoxKind::SystemMessageBox
        } else {
            ErrorBoxKind::Dialog(DialogPlacement::for_main_window(main_window_visible))
        };
        ErrorBox { message, kind, unexpected }
    }

    fn release(&mut self, error_box: &ErrorBox) {
        // 系統訊息框不佔用自己的對話框：它是對話框還開著時的退路。
        if matches!(error_box.kind, ErrorBoxKind::Dialog(_)) {
            self.dialog_open = false;
        }
    }
}

fn effect_of(after: AfterReport) -> Option<ErrorEffect> {
    match after {
        AfterReport::Logged => None,
        AfterReport::QueueDialog => Some(ErrorEffect::QueueDialog),
        AfterReport::Quit => Some(ErrorEffect::Quit),
    }
}
