//! 設定頁：讀入、驗證與整筆儲存（SettingsViewModel.cs 與 SettingsWindow.xaml.cs 的規則；spec §11.2）。
//!
//! [`SettingsWindow`] 是一個開著的設定頁：UI 把操作轉給它的方法，做完回傳的 [`SettingsEffect`]，再用
//! [`SettingsWindow::view`] 重讀整頁的內容。[`SettingsViewModel`] 是裡面和視窗無關的規則。
//!
//! 按「儲存」才生效，「取消」、✕ 或 Esc 保持原樣（同 SAM）：所有變更（包含 PAT 的儲存與清除）都在儲存時才套用。
//! PAT 的明文只在儲存期間存在（[`PatText`]），用完就清掉（spec §13.3、§13.4）；平常只在 UI 套件的輸入框裡。
//!
//! 整頁的版面：[`SettingsSection`] 是由上到下的卡片，每張卡片裡的元件依 [`SettingsControl::TAB_ORDER`] 的順序排，
//! 元件的文字是 [`SettingsControl::label`]，其他文字都在 [`SettingsView`]。

use std::fmt;
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use iigy_core::auth::{AuthStatus, TokenSource};
use iigy_core::cancel::{Cancel, CancellationToken};
use iigy_core::display::web_links;
use iigy_core::engine::token_identity::TokenIdentity;
use iigy_core::engine::{ConnectionCheckResult, EngineCommand, MonitorSnapshot};
use iigy_core::error::attempt;
use iigy_core::github::{ApiOutcome, ApiResult};
use iigy_core::localization::{self, AppLanguage, TextTable};
use iigy_core::models::{AccountInfo, AppSettings, AuthMode, ConnectionIssue};
use iigy_core::uri::Uri;
use iigy_core::{CoreError, Result, tuning};

use crate::dialogs::NoticesDialogView;
use crate::keyboard::{Key, KeyOutcome, Modifiers};
use crate::window_host::SettingsHost;
use crate::window_navigator::OPEN_DATA_FOLDER_FAILED_CONTEXT;

// ── PAT 的明文 ──────────────────────────────────────────────────────

/// 輸入框裡的 PAT。丟掉時把內容清成 0；除錯輸出只標示有沒有內容（spec §13.4）。
pub struct PatText(String);

impl PatText {
    /// 接手 `text` 的緩衝區，不另外複製。
    pub fn new(text: String) -> Self {
        Self(text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// 去掉前後空白的一份；原本的那一份清掉。
    fn trimmed(self) -> Self {
        Self(self.0.trim().to_owned())
    }
}

impl Drop for PatText {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        wipe(&mut bytes);
    }
}

impl fmt::Debug for PatText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.is_empty() { "PatText()" } else { "PatText(***)" })
    }
}

/// 整個緩衝區清成 0，包括內容後面、之前可能用過的部分。
fn wipe(bytes: &mut Vec<u8>) {
    bytes.clear();
    bytes.resize(bytes.capacity(), 0);
    // 之後沒有人讀，編譯器可能省掉清 0；讓它以為還有人讀。
    black_box(bytes);
}

// ── 設定值 ──────────────────────────────────────────────────────────

/// 設定頁改得到的欄位。`Number` 是數字欄位的型別：畫面上是輸入框的文字，檢查過之後是整數。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsValues<Number> {
    pub auth_mode: AuthMode,
    pub ignore_gh_token_env: bool,
    pub include_forks: bool,
    pub include_collaborator_repos: bool,
    pub notify_tracked_failure: bool,
    pub notify_my_run_success: bool,
    pub notify_watched_run_done: bool,
    pub failure_toast_seconds: Number,
    pub success_toast_seconds: Number,
    pub log_tail_lines: Number,
    /// 允許在 App 內重跑與取消 run（第二階段 spec §9.5）。
    pub allow_write_actions: bool,
    pub always_on_top: bool,
    pub run_at_startup: bool,
    pub minimize_to_tray: bool,
    pub language: AppLanguage,
    /// 定期檢查新版本；關閉後完全不送檢查請求。
    pub check_for_updates: bool,
}

/// 畫面上還沒儲存的選擇。
pub type SettingsDraft = SettingsValues<String>;

impl<Number> SettingsValues<Number> {
    fn with_numbers<Other>(&self, failure: Other, success: Other, log_tail_lines: Other) -> SettingsValues<Other> {
        SettingsValues {
            auth_mode: self.auth_mode,
            ignore_gh_token_env: self.ignore_gh_token_env,
            include_forks: self.include_forks,
            include_collaborator_repos: self.include_collaborator_repos,
            notify_tracked_failure: self.notify_tracked_failure,
            notify_my_run_success: self.notify_my_run_success,
            notify_watched_run_done: self.notify_watched_run_done,
            failure_toast_seconds: failure,
            success_toast_seconds: success,
            log_tail_lines,
            allow_write_actions: self.allow_write_actions,
            always_on_top: self.always_on_top,
            run_at_startup: self.run_at_startup,
            minimize_to_tray: self.minimize_to_tray,
            language: self.language,
            check_for_updates: self.check_for_updates,
        }
    }
}

impl SettingsValues<i32> {
    fn of(settings: &AppSettings) -> Self {
        Self {
            auth_mode: settings.auth_mode,
            ignore_gh_token_env: settings.ignore_gh_token_env,
            include_forks: settings.include_forks,
            include_collaborator_repos: settings.include_collaborator_repos,
            notify_tracked_failure: settings.notify_tracked_failure,
            notify_my_run_success: settings.notify_my_run_success,
            notify_watched_run_done: settings.notify_watched_run_done,
            failure_toast_seconds: settings.failure_toast_seconds,
            success_toast_seconds: settings.success_toast_seconds,
            log_tail_lines: settings.log_tail_lines,
            allow_write_actions: settings.allow_write_actions,
            always_on_top: settings.always_on_top,
            run_at_startup: settings.run_at_startup,
            minimize_to_tray: settings.minimize_to_tray,
            language: settings.language,
            check_for_updates: settings.check_for_updates,
        }
    }

    /// 只改設定頁上的欄位，其他欄位維持 `settings` 原本的值。
    fn apply_to(&self, settings: &mut AppSettings) {
        settings.auth_mode = self.auth_mode;
        settings.ignore_gh_token_env = self.ignore_gh_token_env;
        settings.include_forks = self.include_forks;
        settings.include_collaborator_repos = self.include_collaborator_repos;
        settings.notify_tracked_failure = self.notify_tracked_failure;
        settings.notify_my_run_success = self.notify_my_run_success;
        settings.notify_watched_run_done = self.notify_watched_run_done;
        settings.failure_toast_seconds = self.failure_toast_seconds;
        settings.success_toast_seconds = self.success_toast_seconds;
        settings.log_tail_lines = self.log_tail_lines;
        settings.allow_write_actions = self.allow_write_actions;
        settings.always_on_top = self.always_on_top;
        settings.run_at_startup = self.run_at_startup;
        settings.minimize_to_tray = self.minimize_to_tray;
        settings.language = self.language;
        settings.check_for_updates = self.check_for_updates;
    }

    fn to_draft(&self) -> SettingsDraft {
        self.with_numbers(
            self.failure_toast_seconds.to_string(),
            self.success_toast_seconds.to_string(),
            self.log_tail_lines.to_string(),
        )
    }
}

// ── 要在引擎的執行緒上做的事 ──────────────────────────────────────────────

/// 哪一次請求。結果用它對回來：設定頁關掉又重新打開時，上一頁遲來的結果不會被當成這一頁的。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestId(u64);

impl RequestId {
    fn next() -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Self(LAST.fetch_add(1, Ordering::Relaxed) + 1)
    }
}

/// 用候選的 PAT 單獨送一次 E1（GET /user），不改變引擎正在用的 token：`AppHost::verify_token`。
/// 不論成功、失敗、取消或 panic（`error::attempt_async`），結果都要交給 `finish_save`。
#[derive(Debug)]
pub struct VerifyTokenRequest {
    pub id: RequestId,
    pub token: Arc<PatText>,
    pub cancel: Cancel,
}

impl VerifyTokenRequest {
    pub fn new(token: Arc<PatText>, cancel: Cancel) -> Self {
        Self { id: RequestId::next(), token, cancel }
    }
}

/// 用目前的 token 送 E1 與 repo 清單：`AppHost::check_connection`。
/// 不論成功、失敗、取消或 panic，結果都要交給 `finish_check_connection`。
#[derive(Debug)]
pub struct CheckConnectionRequest {
    pub id: RequestId,
    pub cancel: Cancel,
}

impl CheckConnectionRequest {
    pub fn new(cancel: Cancel) -> Self {
        Self { id: RequestId::next(), cancel }
    }
}

/// 按下「儲存」當下的結果。
#[derive(Debug)]
pub enum SaveStart {
    /// 沒有儲存；有原因的話在 `error_text`。
    NotSaved,
    /// 不必等網路，已經全部儲存成功。
    Saved,
    /// 要先驗證 PAT，通過之後才儲存。
    Verify(VerifyTokenRequest),
}

/// 等 PAT 驗證結果的那一次儲存。用的是按下「儲存」那一刻的值。
struct PendingSave {
    id: RequestId,
    values: SettingsValues<i32>,
    candidate: Arc<PatText>,
    clear_pat: bool,
    cancel: Cancel,
}

/// 套用開機自啟的結果。
enum StartupChange {
    Failed,
    /// 沒有改變啟用狀態（含只改寫舊格式）。
    None,
    /// 改變前的狀態，後面的步驟失敗時改回去。
    From(bool),
}

// ── 畫面內容 ─────────────────────────────────────────────────────────

/// 整頁的內容。說明文字是空字串時不顯示，也不佔位。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsView {
    /// 視窗與標題列的文字。
    pub title: &'static str,
    pub draft: SettingsDraft,

    // ── 帳號 ──
    /// 兩個認證方式上面的文字。
    pub auth_method_text: &'static str,
    /// 「目前登入：」，後面接 `account_text`，同一行。
    pub signed_in_as_text: &'static str,
    /// 目前登入的 login（spec §11.2）；未登入或還在驗證時寫狀態。
    pub account_text: String,
    /// 「token 來源：」，後面接 `token_source_text`，同一行。
    pub token_source_label: &'static str,
    /// token 來源：gh 儲存的憑證或環境變數（spec §11.2、§13.1），或 PAT。
    pub token_source_text: String,
    pub can_check_connection: bool,
    /// 「檢查連線」的結果：看得到幾個 repo、其中私有幾個（spec §11.2），或失敗原因。
    pub connection_text: String,
    /// X-OAuth-Scopes 判讀結果（spec §4.4、§11.2）；E1 沒有成功時留白。
    pub scopes_text: String,
    /// 按了「清除」：儲存時從 Windows 認證管理員刪除 PAT。
    pub clear_pat_requested: bool,
    /// PAT 輸入框下面的說明。
    pub pat_hint: &'static str,

    // ── 寫入操作、資料、最下方 ──
    /// 「允許在 App 內重跑與取消」下面的說明。
    pub allow_write_actions_hint: &'static str,
    /// 資料夾的路徑（spec §11.2：`%LOCALAPPDATA%\IsItGreenYet`）。
    pub data_folder: String,
    /// 目前版本，和「授權與第三方聲明」同一列。
    pub version_label: String,

    // ── 底部 ──
    /// 「儲存」可以按。
    pub can_save: bool,
    /// 內容整區可以改。驗證 PAT 期間（要等網路）停用：儲存用的是按下「儲存」那一刻的值，這段期間改的欄位不會生效。
    pub can_edit: bool,
    /// 儲存進行中的說明（正在驗證 PAT）。
    pub status_text: String,
    /// 紅字的錯誤說明，在進度說明上面。
    pub error_text: String,
}

impl SettingsView {
    /// 這個元件現在能不能用。停用的元件收到的操作一律忽略。
    pub fn is_enabled(&self, control: SettingsControl) -> bool {
        match control {
            SettingsControl::TitleClose | SettingsControl::Cancel => true,
            SettingsControl::Save => self.can_save,
            SettingsControl::PatBox => self.can_edit && self.draft.auth_mode == AuthMode::Pat,
            SettingsControl::CheckConnection => self.can_edit && self.can_check_connection,
            _ => self.can_edit,
        }
    }
}

// ── ViewModel ──────────────────────────────────────────────────────

/// 設定頁和視窗無關的規則。畫面文字用目前的語言；檢查連線、儲存進度與錯誤的訊息是當時的結果，換語言後維持原本的語言。
pub struct SettingsViewModel {
    draft: SettingsDraft,
    data_folder: String,
    display_version: String,

    /// 這個對話框裡被 GitHub 回 401 的 PAT（只留識別，不留原文）：同一把不再送，避免連續送出無效憑證（spec §13.2）。
    rejected_pats: Vec<TokenIdentity>,

    auth: AuthStatus,
    source: TokenSource,
    login: Option<String>,

    checking: Option<RequestId>,
    connection_text: String,
    scopes_text: String,

    clear_pat_requested: bool,
    pending_save: Option<PendingSave>,
    status_text: String,
    error_text: String,
}

impl SettingsViewModel {
    pub fn new(host: &dyn SettingsHost) -> Self {
        let mut draft = SettingsValues::of(host.settings()).to_draft();
        // 以登錄檔的實際狀態為準，使用者可能在外面手動改過（同 SAM）。
        draft.run_at_startup = host.startup_entry().is_enabled();

        let mut model = Self {
            draft,
            data_folder: host.data_folder().display().to_string(),
            display_version: host.display_version().to_owned(),
            rejected_pats: Vec::new(),
            auth: AuthStatus::Unknown,
            source: TokenSource::None,
            login: None,
            checking: None,
            connection_text: String::new(),
            scopes_text: String::new(),
            clear_pat_requested: false,
            pending_save: None,
            status_text: String::new(),
            error_text: String::new(),
        };
        model.reload_account(host);
        if let Some(snapshot) = host.latest_snapshot() {
            model.apply_snapshot(host, &snapshot);
        }
        model
    }

    pub fn view(&self) -> SettingsView {
        let text = texts();
        SettingsView {
            title: text.common_settings,
            draft: self.draft.clone(),
            auth_method_text: text.settings_auth_method,
            signed_in_as_text: text.settings_signed_in_as,
            account_text: match self.auth {
                AuthStatus::Ok => self.login.as_deref().unwrap_or(text.settings_signed_in),
                AuthStatus::Unauthorized => text.settings_not_signed_in,
                AuthStatus::Unknown => text.settings_verifying,
            }
            .to_owned(),
            token_source_label: text.settings_token_source,
            token_source_text: match self.source {
                TokenSource::GhStored => text.settings_source_gh_stored,
                TokenSource::GhEnvironment => text.settings_source_gh_environment,
                TokenSource::Pat => text.settings_source_pat,
                TokenSource::None => text.settings_source_none,
            }
            .to_owned(),
            can_check_connection: self.checking.is_none(),
            connection_text: self.connection_text.clone(),
            scopes_text: self.scopes_text.clone(),
            clear_pat_requested: self.clear_pat_requested,
            pat_hint: self.pat_hint(text),
            allow_write_actions_hint: text.settings_allow_write_actions_hint,
            data_folder: self.data_folder.clone(),
            version_label: localization::format(text.settings_version_label, &[&self.display_version]),
            can_save: self.pending_save.is_none(),
            can_edit: self.pending_save.is_none(),
            status_text: self.status_text.clone(),
            error_text: self.error_text.clone(),
        }
    }

    pub fn draft_mut(&mut self) -> &mut SettingsDraft {
        &mut self.draft
    }

    /// 引擎發布的新快照：更新登入狀態與 token 來源。
    pub fn apply_snapshot(&mut self, host: &dyn SettingsHost, snapshot: &MonitorSnapshot) {
        let became_ok = snapshot.auth == AuthStatus::Ok && self.auth != AuthStatus::Ok;
        self.auth = snapshot.auth;
        self.source = snapshot.token_source;
        if became_ok {
            // 剛驗證成功：引擎已經把帳號寫進 cache.db（可能換了帳號）。
            self.reload_account(host);
        }
    }

    pub fn show_error(&mut self, message: impl Into<String>) {
        self.error_text = message.into();
    }

    /// 瀏覽器開不起來（同主視窗）：寫 error.log，設定頁底部顯示錯誤。
    pub fn report_link_failed(&mut self, host: &dyn SettingsHost, error: &CoreError) {
        host.error_log().write("開啟連結失敗", error);
        self.show_error(texts().message_browser_failed);
    }

    /// 「清除」：儲存時才刪除（「取消」保持原樣，spec §11.2）。
    pub fn request_clear_pat(&mut self) {
        self.clear_pat_requested = true;
    }

    /// 「清除」之後又貼上新的 PAT：改成儲存新的 PAT（取代已存的），不再刪除。
    pub fn cancel_clear_pat(&mut self) {
        self.clear_pat_requested = false;
    }

    // ── 檢查連線 ──────────────────────────────────────────────────

    /// 「檢查連線」（spec §11.2）：用目前的 token 送 E1 與 repo 清單，回報看得到幾個 repo、其中私有幾個與 scopes 判讀。
    /// 檢查的是目前生效的認證方式；還沒儲存的變更不影響。已經在檢查時回 `None`。
    pub fn begin_check_connection(&mut self, cancel: &Cancel) -> Option<CheckConnectionRequest> {
        if self.checking.is_some() {
            return None;
        }

        let request = CheckConnectionRequest::new(cancel.clone());
        self.checking = Some(request.id);
        self.connection_text = texts().settings_checking.to_owned();
        self.scopes_text.clear();
        Some(request)
    }

    /// `id` 不是正在檢查的那一次時什麼都不做。
    pub fn finish_check_connection(
        &mut self,
        host: &dyn SettingsHost,
        id: RequestId,
        result: Result<ConnectionCheckResult>,
    ) {
        if self.checking.take_if(|checking| *checking == id).is_none() {
            return;
        }

        match result {
            Ok(result) => {
                self.connection_text = result.message;

                // 有 login 代表 E1 成功；repo 清單失敗時照樣顯示 scopes 判讀。
                // Core 在 X-OAuth-Scopes 含 repo、或沒有這個 header（fine-grained PAT）時都不給提示（spec §4.4）。
                if let Some(login) = result.login {
                    let text = texts();
                    let note = result.scopes_note.as_deref().unwrap_or(text.settings_no_scope_issue);
                    self.scopes_text = localization::format(text.settings_scopes, &[note]);
                    self.login = Some(login);
                }
            }
            // 視窗已經關閉，或程式正在結束（引擎已經停止）。
            Err(CoreError::Cancelled | CoreError::Disposed) => self.connection_text.clear(),
            Err(error) => {
                host.error_log().write("檢查連線", &error);
                self.connection_text = texts().common_unexpected_error.to_owned();
            }
        }
    }

    // ── 儲存 ─────────────────────────────────────────────────────

    /// 「儲存」（spec §11.2）。依序：檢查數值 → PAT（有貼上新的就先用 E1 驗證，失敗就不儲存）→ 開機自啟 →
    /// settings.json → Windows 認證管理員 → 通知引擎。任何一步失敗就停下並顯示錯誤，之後的步驟都不做，
    /// 已經套用的步驟改回原狀（見 [`Self::commit`]）。
    ///
    /// `pat_input` 是 PAT 輸入框的內容，呼叫端讀完就清空輸入框；gh CLI 模式下忽略。
    /// 回 `Err` 的是預期之外的錯誤，由呼叫端回報。
    pub fn begin_save(
        &mut self,
        host: &mut dyn SettingsHost,
        pat_input: PatText,
        cancel: &Cancel,
    ) -> Result<SaveStart> {
        if self.pending_save.is_some() {
            return Ok(SaveStart::NotSaved);
        }

        self.error_text.clear();
        let Some(values) = self.parse_draft() else { return Ok(SaveStart::NotSaved) };
        let clear_pat = self.clear_pat_requested;
        let uses_pat = values.auth_mode == AuthMode::Pat;
        let candidate = uses_pat.then(|| pat_input.trimmed()).filter(|candidate| !candidate.is_empty());

        let Some(candidate) = candidate else {
            // 選 PAT 卻沒有可用的 PAT（沒貼上新的，而且沒有存好的或要清除）：存下去只會變成未登入，先擋下來。
            if uses_pat && !self.keeps_stored_pat(host, clear_pat) {
                return Ok(SaveStart::NotSaved);
            }

            let saved = !cancel.is_cancelled() && self.commit(host, &values, None, clear_pat)?;
            return Ok(if saved { SaveStart::Saved } else { SaveStart::NotSaved });
        };

        if let Some(problem) = pat_problem(&candidate).or_else(|| self.verify_blocked_reason(host, &candidate)) {
            self.show_error(problem);
            return Ok(SaveStart::NotSaved);
        }

        self.status_text = texts().settings_verifying_pat.to_owned();
        let candidate = Arc::new(candidate);
        let request = VerifyTokenRequest::new(candidate.clone(), cancel.clone());
        self.pending_save = Some(PendingSave { id: request.id, values, candidate, clear_pat, cancel: cancel.clone() });
        Ok(SaveStart::Verify(request))
    }

    /// PAT 驗證完之後：通過就儲存，全部成功時回 `true`，視窗可以關閉。`id` 不是正在等的那一次時什麼都不做。
    pub fn finish_save(
        &mut self,
        host: &mut dyn SettingsHost,
        id: RequestId,
        result: Result<ApiResult<AccountInfo>>,
    ) -> Result<bool> {
        let Some(pending) = self.pending_save.take_if(|pending| pending.id == id) else { return Ok(false) };

        self.status_text.clear();
        if !self.accept_verification(host, &pending, result) {
            return Ok(false);
        }
        self.commit(host, &pending.values, Some(&pending.candidate), pending.clear_pat)
    }

    /// 儲存前先用 E1 驗證候選的 PAT（spec §11.2、§13.3）；失敗就不儲存。
    fn accept_verification(
        &mut self,
        host: &dyn SettingsHost,
        pending: &PendingSave,
        result: Result<ApiResult<AccountInfo>>,
    ) -> bool {
        let result = match result {
            Ok(result) => result,
            // 視窗已經關閉，或程式正在結束。
            Err(CoreError::Cancelled | CoreError::Disposed) => return false,
            Err(error) => {
                log_error(host, "驗證 PAT", &error, Some(&pending.candidate));
                self.show_error(texts().common_unexpected_error);
                return false;
            }
        };

        if pending.cancel.is_cancelled() {
            return false;
        }

        if result.outcome == ApiOutcome::Ok && result.value.is_some() {
            return true;
        }

        let text = texts();
        let message = match result.outcome {
            ApiOutcome::Unauthorized => {
                self.rejected_pats.extend(TokenIdentity::of(Some(pending.candidate.as_str())));
                text.settings_pat_unauthorized.to_owned()
            }
            ApiOutcome::RateLimited => text.settings_pat_rate_limited.to_owned(),
            _ => localization::format(text.settings_pat_verify_failed, &[&status_code_text(result.status_code)]),
        };
        self.show_error(message);
        false
    }

    /// 驗證通過之後套用：開機自啟 → settings.json → Windows 認證管理員 → 通知引擎。
    /// 任何一步失敗就把前面已經套用的改回去，畫面顯示錯誤，「取消」關閉時一切維持原樣（spec §11.2）。
    /// 認證管理員排在設定檔之後：刪除 PAT 無法復原，所以設定檔存好了才刪；寫入或刪除失敗時設定檔改回原值，
    /// 不改變目前的認證方式（spec §15）。
    fn commit(
        &mut self,
        host: &mut dyn SettingsHost,
        updated: &SettingsValues<i32>,
        candidate: Option<&PatText>,
        clear_pat: bool,
    ) -> Result<bool> {
        let startup = self.apply_startup(host, updated.run_at_startup)?;
        if matches!(startup, StartupChange::Failed) {
            return Ok(false);
        }

        // 只改設定頁上的欄位：設定頁開著的期間，自動更新模式、上次檢查新版本的時間等欄位可能已經改過。
        let previous = SettingsValues::of(host.settings());
        host.change_settings(&mut |settings| updated.apply_to(settings));
        match host.save_settings() {
            Ok(()) => {}
            Err(error @ CoreError::Io(_)) => {
                // 沒存進去就改回原值：引擎取 token 時讀的也是這一份。
                host.change_settings(&mut |settings| previous.apply_to(settings));
                revert_startup(host, &startup)?;
                host.error_log().write("儲存設定失敗", &error);
                self.show_error(localization::format(texts().settings_save_failed, &[&error.to_string()]));
                return Ok(false);
            }
            Err(error) => return Err(error),
        }

        if !self.apply_credential(host, candidate, clear_pat)? {
            host.change_settings(&mut |settings| previous.apply_to(settings));
            restore_settings_file(host)?;
            revert_startup(host, &startup)?;
            return Ok(false);
        }

        // 認證方式或「忽略環境變數」改變時，SettingsChanged 會讓引擎重新取得 token 並用 E1 驗證；
        // 只換了 PAT（認證方式本來就是 PAT）時另外送「重新檢查」，引擎才會改用新的 PAT。
        // 換了語言時，SettingsChanged 讓引擎用新的語言重建橫幅與問題標示；App 這邊在視窗關閉後套用。
        let pat_changed = candidate.is_some() || clear_pat;
        let auth_changed =
            previous.auth_mode != updated.auth_mode || previous.ignore_gh_token_env != updated.ignore_gh_token_env;
        host.post(EngineCommand::SettingsChanged(Box::new(host.settings().clone())));
        if pat_changed && !auth_changed && updated.auth_mode == AuthMode::Pat {
            host.post(EngineCommand::RecheckAuth);
        }
        Ok(true)
    }

    /// 三個數字依畫面的順序檢查，第一個不合格的顯示錯誤。
    fn parse_draft(&mut self) -> Option<SettingsValues<i32>> {
        let text = texts();
        let draft = &self.draft;
        let numbers = [
            (
                &draft.failure_toast_seconds,
                text.settings_failure_toast_name,
                tuning::FAILURE_TOAST_MIN_SECONDS,
                tuning::FAILURE_TOAST_MAX_SECONDS,
            ),
            (
                &draft.success_toast_seconds,
                text.settings_success_toast_name,
                tuning::SUCCESS_TOAST_MIN_SECONDS,
                tuning::SUCCESS_TOAST_MAX_SECONDS,
            ),
            (
                &draft.log_tail_lines,
                text.settings_log_tail_lines_name,
                tuning::LOG_TAIL_LINES_MIN,
                tuning::LOG_TAIL_LINES_MAX,
            ),
        ];
        let mut parsed = [0; 3];
        for ((input, name, min, max), number) in numbers.into_iter().zip(&mut parsed) {
            match parse_number(input).filter(|value| (min..=max).contains(value)) {
                Some(value) => *number = value,
                None => {
                    self.error_text = range_text(text.settings_range_error, name, min, max);
                    return None;
                }
            }
        }
        let [failure, success, log_tail_lines] = parsed;
        Some(draft.with_numbers(failure, success, log_tail_lines))
    }

    /// PAT 模式、沒有貼上新的：已經存好的那一個可以繼續用。不行時顯示原因。
    fn keeps_stored_pat(&mut self, host: &dyn SettingsHost, clear_pat: bool) -> bool {
        let text = texts();
        if clear_pat {
            self.show_error(text.settings_pat_clear_needs_gh_cli);
            return false;
        }

        // 引擎正在用 PAT 就一定有；否則讀一次認證管理員（讀到的值不保留）。
        if self.source == TokenSource::Pat {
            return true;
        }

        let stored = attempt(|| Ok(host.credentials().read(host.credential_target())?.map(PatText::new)));
        match stored {
            Ok(Some(stored)) if !stored.as_str().trim().is_empty() => true,
            Ok(_) => {
                self.show_error(text.settings_pat_required);
                false
            }
            Err(error) => {
                log_error(host, "讀取已存的 PAT 失敗", &error, None);
                self.show_error(localization::format(text.auth_credential_read_failed, &[&describe(&error)]));
                false
            }
        }
    }

    /// 被回 401 的 PAT 在這個對話框裡不再送第二次。
    ///
    /// 驗證 PAT 的 E1 不經過引擎的節流器，所以要自己遵守引擎的停止條件：全域暫停（限流）期間所有請求都不送（spec §6.4），
    /// API 版本錯誤時也停止送出（spec §15）。依據是最新快照的角標：引擎在暫停結束時會醒來發布新的快照。
    /// 未登入不擋：PAT 模式未登入時，就是等你在這裡貼上新的 PAT（spec §13.2）。
    fn verify_blocked_reason(&self, host: &dyn SettingsHost, candidate: &PatText) -> Option<&'static str> {
        let text = texts();
        if TokenIdentity::of(Some(candidate.as_str())).is_some_and(|identity| self.rejected_pats.contains(&identity)) {
            return Some(text.settings_pat_rejected_again);
        }

        let issues = host.latest_snapshot()?.summary.issues;
        if issues.contains(ConnectionIssue::VERSION_ERROR) {
            return Some(text.settings_pat_version_error);
        }
        issues.contains(ConnectionIssue::RATE_LIMITED).then_some(text.settings_pat_rate_limited)
    }

    /// 開機自啟（同 SAM，spec §11.2）：和登錄檔的實際狀態不同，或已啟用但還是沒有 --tray 的舊格式時才寫入。
    /// 寫入失敗時顯示錯誤，勾選回到登錄檔的實際狀態（spec §15）。
    fn apply_startup(&mut self, host: &dyn SettingsHost, run_at_startup: bool) -> Result<StartupChange> {
        let entry = host.startup_entry();
        let enabled = entry.is_enabled();
        if run_at_startup == enabled && !(run_at_startup && entry.needs_rewrite()) {
            return Ok(StartupChange::None);
        }

        match entry.set_enabled(run_at_startup) {
            Ok(()) if run_at_startup == enabled => Ok(StartupChange::None),
            Ok(()) => Ok(StartupChange::From(enabled)),
            Err(error) if is_invalid_operation(&error) => {
                host.error_log().write("設定開機自動啟動失敗", &error);
                self.draft.run_at_startup = entry.is_enabled();
                self.show_error(error.to_string());
                Ok(StartupChange::Failed)
            }
            Err(error) => Err(error),
        }
    }

    /// 新的 PAT 寫進認證管理員；按了「清除」就刪除。失敗時顯示錯誤（由呼叫端改回設定，不改變目前的認證方式，spec §15）。
    fn apply_credential(
        &mut self,
        host: &dyn SettingsHost,
        candidate: Option<&PatText>,
        clear_pat: bool,
    ) -> Result<bool> {
        let (credentials, target) = (host.credentials(), host.credential_target());
        let result = attempt(|| match candidate {
            Some(candidate) => credentials.write(target, candidate.as_str()),
            None if clear_pat => credentials.delete(target),
            None => Ok(()),
        });
        let error = match result {
            Ok(()) => return Ok(true),
            Err(error) if error.is_cancelled() => return Err(error),
            Err(error) => error,
        };

        let text = texts();
        let (context, message) = match candidate {
            Some(_) => ("儲存 PAT 失敗", text.settings_credential_write_failed),
            None => ("刪除已存的 PAT 失敗", text.settings_credential_delete_failed),
        };
        log_error(host, context, &error, candidate);
        self.show_error(localization::format(message, &[&describe(&error)]));
        Ok(false)
    }

    fn reload_account(&mut self, host: &dyn SettingsHost) {
        match attempt(|| host.read_account()) {
            Ok(Some(account)) => self.login = Some(account.login),
            Ok(None) => {}
            // 讀不到帳號只影響顯示，不擋設定頁。
            Err(error) => {
                host.error_log().write("讀取帳號", &error);
            }
        }
    }

    /// PAT 模式下刪掉 PAT 就沒有 token 可用，所以要先改回 gh CLI 才刪。
    fn pat_hint(&self, text: &'static TextTable) -> &'static str {
        match (self.clear_pat_requested, self.draft.auth_mode) {
            (false, _) => text.settings_pat_hint_default,
            (true, AuthMode::Pat) => text.settings_pat_hint_clear_needs_gh_cli,
            (true, AuthMode::GhCli) => text.settings_pat_hint_clear,
        }
    }
}

/// 後面的步驟失敗：開機自啟改回儲存前的狀態。勾選維持你的選擇，再按一次「儲存」就重試。
/// 改不回去時只寫 error.log：登錄檔停在新的狀態，正好和勾選一致。
fn revert_startup(host: &dyn SettingsHost, change: &StartupChange) -> Result<()> {
    let StartupChange::From(before) = change else { return Ok(()) };
    match host.startup_entry().set_enabled(*before) {
        Err(error) if is_invalid_operation(&error) => {
            host.error_log().write("還原開機自動啟動失敗", &error);
            Ok(())
        }
        result => result,
    }
}

/// settings.json 已經存了新值、後面的步驟失敗：記憶體裡的設定已改回原值，再存一次。
/// 這次也失敗時只寫 error.log（畫面已經顯示後面那一步的錯誤）。
fn restore_settings_file(host: &dyn SettingsHost) -> Result<()> {
    match host.save_settings() {
        Err(error @ CoreError::Io(_)) => {
            host.error_log().write("還原設定檔失敗", &error);
            Ok(())
        }
        result => result,
    }
}

/// 寫 error.log。error.log 的遮罩只認得 GitHub token 的樣式，不認得還沒存的 PAT：
/// 錯誤訊息裡夾著它時只寫種類名稱（spec §13.4）。
fn log_error(host: &dyn SettingsHost, context: &str, error: &CoreError, secret: Option<&PatText>) {
    let leaks = |error: &CoreError| {
        secret.is_some_and(|secret| PatText::new(error.to_string()).as_str().contains(secret.as_str()))
    };
    if std::iter::successors(Some(error), |error| error.inner()).any(leaks) {
        host.error_log().write_message(context, error.type_name());
    } else {
        host.error_log().write(context, error);
    }
}

// ── 元件 ────────────────────────────────────────────────────────────

/// 內容區由上到下的卡片。沒有列在任何一張卡片裡的元件：`TitleClose` 在標題列，`ProjectLink` 與 `Notices` 在卡片下面，
/// `Cancel` 與 `Save` 在固定的底部。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsSection {
    /// 帳號：認證方式、目前登入與 token 來源、檢查連線與它的結果、PAT 輸入框（標籤在上面）與清除、說明、忽略環境變數。
    Account,
    /// 監看範圍：包含 fork、包含協作 repo。
    Scope,
    /// 通知（spec §9.1 的 N1、N2、N3 與停留秒數）：三個核取方塊、兩個數字欄位（標籤在上面）。
    Notifications,
    /// 失敗 log：保留的行數。
    FailedLog,
    /// 寫入操作（第二階段 spec §9.5）：允許在 App 內重跑與取消，下面是說明。
    WriteActions,
    /// 一般：開機自動啟動、關閉時收到系統匣、視窗置頂、定期檢查新版本。
    General,
    /// 語言：兩個選項一律用自己的語言顯示，標題附上另一種語言，切錯語言時也找得到。
    Language,
    /// 資料：資料夾的路徑與「開啟資料夾」。
    Data,
}

impl SettingsSection {
    pub const ALL: [Self; 8] = [
        Self::Account,
        Self::Scope,
        Self::Notifications,
        Self::FailedLog,
        Self::WriteActions,
        Self::General,
        Self::Language,
        Self::Data,
    ];

    /// 卡片的標題，用目前的語言。
    pub fn title(self) -> &'static str {
        let text = texts();
        match self {
            Self::Account => text.settings_account,
            Self::Scope => text.settings_scope,
            Self::Notifications => text.settings_notifications,
            Self::FailedLog => text.settings_failed_log,
            Self::WriteActions => text.settings_write,
            Self::General => text.settings_general,
            Self::Language => text.settings_language,
            Self::Data => text.settings_data,
        }
    }
}

/// 設定頁上拿得到鍵盤焦點的元件，依 Tab 的順序。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsControl {
    /// 標題列的 ✕，等於「取消」。
    TitleClose,
    GhCli,
    Pat,
    CheckConnection,
    PatBox,
    ClearPat,
    IgnoreGhTokenEnv,
    IncludeForks,
    IncludeCollaboratorRepos,
    NotifyTrackedFailure,
    NotifyMyRunSuccess,
    NotifyWatchedRunDone,
    FailureToastSeconds,
    SuccessToastSeconds,
    LogTailLines,
    AllowWriteActions,
    RunAtStartup,
    MinimizeToTray,
    AlwaysOnTop,
    CheckForUpdates,
    English,
    TraditionalChinese,
    OpenDataFolder,
    ProjectLink,
    Notices,
    Cancel,
    /// 預設按鈕。
    Save,
}

impl SettingsControl {
    pub const TAB_ORDER: [Self; 27] = [
        Self::TitleClose,
        Self::GhCli,
        Self::Pat,
        Self::CheckConnection,
        Self::PatBox,
        Self::ClearPat,
        Self::IgnoreGhTokenEnv,
        Self::IncludeForks,
        Self::IncludeCollaboratorRepos,
        Self::NotifyTrackedFailure,
        Self::NotifyMyRunSuccess,
        Self::NotifyWatchedRunDone,
        Self::FailureToastSeconds,
        Self::SuccessToastSeconds,
        Self::LogTailLines,
        Self::AllowWriteActions,
        Self::RunAtStartup,
        Self::MinimizeToTray,
        Self::AlwaysOnTop,
        Self::CheckForUpdates,
        Self::English,
        Self::TraditionalChinese,
        Self::OpenDataFolder,
        Self::ProjectLink,
        Self::Notices,
        Self::Cancel,
        Self::Save,
    ];

    /// 元件的文字，也是報讀名稱（用目前的語言）；✕ 的是 tooltip 與報讀名稱，輸入框的是上面的標籤與報讀名稱。
    /// 原文照寫，不可以把底線當成快速鍵吃掉（`GH_TOKEN`）。
    pub fn label(self) -> String {
        let text = texts();
        let label = match self {
            Self::TitleClose => text.common_close,
            Self::GhCli => "gh CLI",
            Self::Pat => "PAT",
            Self::CheckConnection => text.settings_check_connection,
            Self::PatBox => text.settings_pat,
            Self::ClearPat => text.settings_clear,
            Self::IgnoreGhTokenEnv => text.settings_ignore_env,
            Self::IncludeForks => text.settings_include_forks,
            Self::IncludeCollaboratorRepos => text.settings_include_collaborators,
            Self::NotifyTrackedFailure => text.settings_notify_failure,
            Self::NotifyMyRunSuccess => text.settings_notify_success,
            Self::NotifyWatchedRunDone => text.settings_notify_watched,
            Self::FailureToastSeconds => {
                let (min, max) = (tuning::FAILURE_TOAST_MIN_SECONDS, tuning::FAILURE_TOAST_MAX_SECONDS);
                return range_label(text.settings_failure_toast_name, min, max);
            }
            Self::SuccessToastSeconds => {
                let (min, max) = (tuning::SUCCESS_TOAST_MIN_SECONDS, tuning::SUCCESS_TOAST_MAX_SECONDS);
                return range_label(text.settings_success_toast_name, min, max);
            }
            // spec §11.2 原文「每個 job 保留的行數（20–5000）」，範圍取自 `tuning`。
            Self::LogTailLines => {
                let (min, max) = (tuning::LOG_TAIL_LINES_MIN, tuning::LOG_TAIL_LINES_MAX);
                return range_label(text.settings_log_tail_lines_name, min, max);
            }
            Self::AllowWriteActions => text.settings_allow_write_actions,
            Self::RunAtStartup => text.settings_run_at_startup,
            Self::MinimizeToTray => text.settings_minimize_to_tray,
            Self::AlwaysOnTop => text.settings_always_on_top,
            Self::CheckForUpdates => {
                let days = tuning::UPDATE_CHECK_INTERVAL_DAYS.to_string();
                return localization::format(text.settings_check_for_updates, &[&days]);
            }
            Self::English => text.settings_language_english,
            Self::TraditionalChinese => text.settings_language_traditional_chinese,
            Self::OpenDataFolder => text.common_open_folder,
            // 連結文字用完整網址：不寫任何會暗示 GitHub 背書的字眼。
            Self::ProjectLink => return web_links::project_repo().to_string(),
            Self::Notices => text.settings_notices,
            Self::Cancel => text.common_cancel,
            Self::Save => text.common_save,
        };
        label.to_owned()
    }

    /// 按鈕與連結：焦點在上面時，Enter 按的是它自己，不是預設按鈕。選項、核取方塊與輸入框不是。
    const fn takes_enter(self) -> bool {
        matches!(
            self,
            Self::TitleClose
                | Self::CheckConnection
                | Self::ClearPat
                | Self::OpenDataFolder
                | Self::ProjectLink
                | Self::Notices
                | Self::Cancel
                | Self::Save
        )
    }
}

// ── 視窗 ────────────────────────────────────────────────────────────

/// 要 UI 做的事。
#[derive(Debug)]
#[must_use]
pub enum SettingsEffect {
    /// 清空 PAT 輸入框（連同它的復原紀錄）。
    ClearPatBox,
    /// 讀出 PAT 輸入框的內容、立刻清空輸入框（連同它的復原紀錄），再呼叫 [`SettingsWindow::save`]。
    /// 之後不論成功或失敗，輸入框裡都不再留著 PAT，驗證失敗也一樣要重新貼上（spec §13.3、§13.4）。
    Save,
    /// `AppHost::verify_token`，結果交給 [`SettingsWindow::finish_save`]。
    VerifyToken(VerifyTokenRequest),
    /// `AppHost::check_connection`，結果交給 [`SettingsWindow::finish_check_connection`]。
    CheckConnection(CheckConnectionRequest),
    /// 用檔案總管開啟資料夾（`AppPaths::root_directory`），結果交給 [`SettingsWindow::finish_open_data_folder`]。
    OpenDataFolder,
    /// 用預設瀏覽器開啟，結果交給 [`SettingsWindow::finish_open_link`]。
    OpenLink(Uri),
    /// 以設定頁為 owner 開啟對話框，關掉（或開不起來）之後把結果交給 [`SettingsWindow::finish_show_notices`]。
    ShowNotices(NoticesDialogView),
    /// 把鍵盤焦點移到這個元件。
    Focus(SettingsControl),
    /// 關閉視窗：清空 PAT 輸入框，再呼叫 [`SettingsWindow::close`]。
    Close,
}

/// 一個開著的設定頁。同時只有一個（`WindowNavigator`）。
///
/// PAT 的明文留在 UI 的輸入框裡，這裡只說什麼時候清空它：[`SettingsEffect::ClearPatBox`]、[`SettingsEffect::Save`]，
/// 以及視窗關閉時。
pub struct SettingsWindow {
    view_model: SettingsViewModel,

    /// 視窗關閉時取消進行中的檢查連線與 PAT 驗證。
    lifetime: CancellationToken,

    /// 按下「儲存」前焦點所在的元件。
    focused_before: Option<SettingsControl>,
    saved: bool,
}

impl SettingsWindow {
    pub fn new(host: &dyn SettingsHost) -> Self {
        Self {
            view_model: SettingsViewModel::new(host),
            lifetime: CancellationToken::new(),
            focused_before: None,
            saved: false,
        }
    }

    pub fn view(&self) -> SettingsView {
        self.view_model.view()
    }

    fn is_enabled(&self, control: SettingsControl) -> bool {
        self.view().is_enabled(control)
    }

    /// 引擎發布的新快照（`HostEvent::Snapshot`）：登入狀態與 token 來源跟著更新，例如「檢查連線」或儲存後引擎重新驗證。
    pub fn on_snapshot(&mut self, host: &dyn SettingsHost, snapshot: &MonitorSnapshot) {
        let applied = attempt(|| {
            self.view_model.apply_snapshot(host, snapshot);
            Ok(())
        });
        if let Err(error) = applied {
            host.report_background_error("更新設定頁", &error);
        }
    }

    /// 改了選項、核取方塊或數字欄位。只留在這一頁，按「儲存」才生效；內容停用的期間不做事。
    /// 改回 gh CLI 時 PAT 輸入框停用，裡面還沒存的 PAT 也一併清掉。
    #[must_use]
    pub fn edit(&mut self, change: impl FnOnce(&mut SettingsDraft)) -> Option<SettingsEffect> {
        if self.view_model.pending_save.is_some() {
            return None;
        }

        let before = self.view_model.draft.auth_mode;
        change(&mut self.view_model.draft);
        let back_to_gh = before != AuthMode::GhCli && self.view_model.draft.auth_mode == AuthMode::GhCli;
        back_to_gh.then_some(SettingsEffect::ClearPatBox)
    }

    /// 按下按鈕或連結（滑鼠、鍵盤、UI Automation 都走這裡）。停用的不做事；選項、核取方塊與輸入框的改變用 [`Self::edit`]。
    #[must_use]
    pub fn press(&mut self, control: SettingsControl) -> Option<SettingsEffect> {
        if !self.is_enabled(control) {
            return None;
        }

        match control {
            SettingsControl::TitleClose | SettingsControl::Cancel => Some(SettingsEffect::Close),
            SettingsControl::Save => Some(SettingsEffect::Save),
            SettingsControl::CheckConnection => {
                let request = self.view_model.begin_check_connection(&Cancel::from(self.lifetime.clone()))?;
                Some(SettingsEffect::CheckConnection(request))
            }
            // 清空輸入框，儲存時再從 Windows 認證管理員刪除（「取消」保持原樣）。
            SettingsControl::ClearPat => {
                self.view_model.request_clear_pat();
                Some(SettingsEffect::ClearPatBox)
            }
            SettingsControl::OpenDataFolder => Some(SettingsEffect::OpenDataFolder),
            SettingsControl::ProjectLink => Some(SettingsEffect::OpenLink(web_links::project_repo())),
            // 關閉後回到設定頁，不影響尚未儲存的變更。
            SettingsControl::Notices => Some(SettingsEffect::ShowNotices(NoticesDialogView::new())),
            _ => None,
        }
    }

    /// PAT 輸入框的內容變了。「清除」之後又貼上新的 PAT：以新的為準，不再刪除。只看有沒有內容，不要把內容讀成字串。
    pub fn pat_changed(&mut self, is_empty: bool) {
        if !is_empty {
            self.view_model.cancel_clear_pat();
        }
    }

    /// [`SettingsEffect::Save`] 之後呼叫。`focused` 是按下「儲存」之前焦點所在的元件，沒有（焦點在視窗本身）時是 `None`；
    /// `pat_input` 是 PAT 輸入框剛才的內容，gh CLI 模式下忽略。
    #[must_use]
    pub fn save(
        &mut self,
        host: &mut dyn SettingsHost,
        focused: Option<SettingsControl>,
        pat_input: PatText,
    ) -> Option<SettingsEffect> {
        if self.view_model.pending_save.is_some() {
            return None;
        }

        // 驗證 PAT 期間內容整區停用，鍵盤焦點會離開原本的欄位；沒存成功時要還給它
        // （例如在 PAT 輸入框按 Enter 收到 401 之後，可以直接貼上下一把）。
        self.focused_before = focused;
        let cancel = Cancel::from(self.lifetime.clone());
        match attempt(|| self.view_model.begin_save(host, pat_input, &cancel)) {
            Ok(SaveStart::Verify(request)) => Some(SettingsEffect::VerifyToken(request)),
            Ok(SaveStart::Saved) => Some(self.saved()),
            // 沒有停用過任何元件，焦點還在原處。
            Ok(SaveStart::NotSaved) => None,
            Err(error) => {
                self.save_failed(host, &error);
                None
            }
        }
    }

    /// PAT 驗證完之後呼叫，不論結果是成功、失敗、取消或 panic。
    /// `focused` 是現在焦點所在的元件，`is_active` 是設定頁在不在前景。
    #[must_use]
    pub fn finish_save(
        &mut self,
        host: &mut dyn SettingsHost,
        id: RequestId,
        result: Result<ApiResult<AccountInfo>>,
        focused: Option<SettingsControl>,
        is_active: bool,
    ) -> Option<SettingsEffect> {
        let was_waiting = self.view_model.pending_save.is_some();
        match attempt(|| self.view_model.finish_save(host, id, result)) {
            Ok(true) => return Some(self.saved()),
            Ok(false) => {}
            Err(error) => self.save_failed(host, &error),
        }

        // 上一頁遲來的結果，或還在等另一次：焦點不動。
        let finished = was_waiting && self.view_model.pending_save.is_none();
        let target = finished.then(|| self.focus_to_restore(focused, is_active)).flatten()?;
        Some(SettingsEffect::Focus(target))
    }

    /// 檢查連線完成之後呼叫，不論結果是成功、失敗、取消或 panic。
    pub fn finish_check_connection(
        &mut self,
        host: &dyn SettingsHost,
        id: RequestId,
        result: Result<ConnectionCheckResult>,
    ) {
        self.view_model.finish_check_connection(host, id, result);
    }

    /// 資料夾開不起來時寫 error.log，底部顯示錯誤。
    pub fn finish_open_data_folder(&mut self, host: &dyn SettingsHost, result: Result<()>) {
        if let Err(error) = result {
            host.error_log().write(OPEN_DATA_FOLDER_FAILED_CONTEXT, &error);
            self.view_model.show_error(texts().common_folder_failed);
        }
    }

    /// 瀏覽器開不起來時寫 error.log，底部顯示錯誤，視窗留著。
    pub fn finish_open_link(&mut self, host: &dyn SettingsHost, result: Result<()>) {
        if let Err(error) = result {
            self.view_model.report_link_failed(host, &error);
        }
    }

    /// 授權對話框開不起來時回報，底部顯示錯誤。
    pub fn finish_show_notices(&mut self, host: &dyn SettingsHost, result: Result<()>) {
        if let Err(error) = result {
            host.report_background_error("顯示授權與第三方聲明", &error);
            self.view_model.show_error(texts().settings_notices_failed);
        }
    }

    /// 在交給焦點所在的元件之前呼叫：
    /// - Esc 等於「取消」（spec §11.2），不論焦點在哪個欄位，驗證 PAT 期間也一樣。
    /// - Enter 按下焦點所在的按鈕或連結；焦點在其他地方時按下預設按鈕「儲存」。那一顆停用時不處理。
    pub fn key_down(
        &mut self,
        key: Key,
        modifiers: Modifiers,
        focused: Option<SettingsControl>,
    ) -> KeyOutcome<SettingsEffect> {
        match key {
            Key::Escape if modifiers == Modifiers::NONE => KeyOutcome::handled(SettingsEffect::Close),
            Key::Enter => {
                let control = focused.filter(|control| control.takes_enter()).unwrap_or(SettingsControl::Save);
                let effect = self.press(control);
                KeyOutcome { handled: effect.is_some(), effect }
            }
            _ => KeyOutcome::IGNORED,
        }
    }

    /// 視窗關閉（「儲存」成功、「取消」、✕ 或 Esc）：取消進行中的檢查連線與 PAT 驗證。
    ///
    /// 回傳「儲存」有沒有全部成功。是 `true` 時要呼叫 `MainWindow::apply_saved_settings`：「視窗置頂」、
    /// ✕ 的說明（「關閉時收到系統匣」）與語言即時套用；引擎已經由 `SettingsChanged` 通知。
    #[must_use]
    pub fn close(self) -> bool {
        self.saved
    }

    fn saved(&mut self) -> SettingsEffect {
        self.saved = true;
        SettingsEffect::Close
    }

    /// 儲存途中預期之外的錯誤（spec 沒有給文字，同主視窗的訊息）。
    fn save_failed(&mut self, host: &dyn SettingsHost, error: &CoreError) {
        host.report_background_error("儲存設定", error);
        self.view_model.show_error(texts().common_unexpected_error);
    }

    /// 把焦點還給按下「儲存」前的元件：只限目前可用的。
    /// 視窗不在前景時不動，免得搶走使用者正在用的視窗。
    /// 使用者在驗證期間自己移到「取消」或 ✕ 等可用的元件，就不搶回來，免得按 Enter 時觸發的是預設的「儲存」
    /// 而不是使用者想按的那一個。
    fn focus_to_restore(&self, focused: Option<SettingsControl>, is_active: bool) -> Option<SettingsControl> {
        let before = self.focused_before.filter(|control| self.is_enabled(*control))?;
        let moved_by_user = focused.is_some_and(|control| control != before && self.is_enabled(control));
        (is_active && !moved_by_user).then_some(before)
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        self.lifetime.cancel();
    }
}

// ── 小工具 ───────────────────────────────────────────────────────────

/// 目前語言的字串表（C# 的 `Loc.Texts`）。
fn texts() -> &'static TextTable {
    localization::of(localization::current())
}

fn range_text(template: &str, name: &str, min: i32, max: i32) -> String {
    localization::format(template, &[name, &min.to_string(), &max.to_string()])
}

fn range_label(name: &str, min: i32, max: i32) -> String {
    range_text(texts().settings_range_label, name, min, max)
}

fn status_code_text(status_code: i32) -> String {
    /// 連線層錯誤沒有狀態碼（`GitHubClient` 記 0）。
    const NO_RESPONSE: i32 = 0;
    let text = texts();
    if status_code == NO_RESPONSE {
        text.common_connection_failed.to_owned()
    } else {
        localization::format(text.common_status_code, &[&status_code.to_string()])
    }
}

/// C# 的 `catch (InvalidOperationException)`。
fn is_invalid_operation(error: &CoreError) -> bool {
    matches!(error, CoreError::InvalidOperation(_) | CoreError::Context { .. })
}

/// 系統錯誤用 Windows 的錯誤說明加錯誤碼（同 Core 的 `PatTokenProvider`）；長度超過上限有自己的說明；
/// 其他錯誤的訊息內容無法保證不夾帶 secret，只寫種類名稱。
fn describe(error: &CoreError) -> String {
    let text = texts();
    match error {
        CoreError::Os { code, message } => localization::format(text.common_error_code, &[message, &code.to_string()]),
        CoreError::Argument(_) => text.settings_pat_too_long.to_owned(),
        _ => error.type_name().to_owned(),
    }
}

/// 只接受可以放進 Authorization 標頭（RFC 9110 §5.5 的可見字元 VCHAR，%x21–7E）、也存得進認證管理員的值；
/// 送出前先擋下來。錯誤訊息不帶任何內容。
fn pat_problem(candidate: &PatText) -> Option<&'static str> {
    /// Windows 認證管理員 blob 的上限 CRED_MAX_CREDENTIAL_BLOB_SIZE（wincred.h，2,560 bytes）。
    const CREDENTIAL_BLOB_MAX_BYTES: usize = 5 * 512;
    let text = texts();
    let bytes = candidate.as_str().as_bytes();
    if !bytes.iter().all(u8::is_ascii_graphic) {
        return Some(text.settings_pat_format);
    }
    // blob 用 UTF-16LE 存；上面已經確定全是 ASCII，一個字元一個單位。
    (bytes.len() * size_of::<u16>() > CREDENTIAL_BLOB_MAX_BYTES).then_some(text.settings_pat_too_long)
}

/// 數字欄位的內容。全形數字（中文輸入法）先轉成半形，前後的空白不算；看不懂或超出 `i32` 時是 `None`。
fn parse_number(text: &str) -> Option<i32> {
    /// `int.TryParse` 當成空白的字元。
    const PARSER_WHITE_SPACE: [char; 6] = ['\t', '\n', '\u{0B}', '\u{0C}', '\r', ' '];
    let normalized = normalize_digits(text);
    // .NET 的 `int.TryParse` 也接受結尾的 NUL，以及它前面的空白。
    normalized.trim().trim_end_matches('\0').trim_end_matches(PARSER_WHITE_SPACE).parse().ok()
}

/// C# 版用 NFKC 正規化（`string.Normalize`）。這裡只換會變成數字或正號的字元，其他字元怎麼正規化都不是合格的數字；
/// 負號也不必換，每個範圍都大於 0。對照表由比對檔 settings_digit_normalization 逐字核對。
fn normalize_digits(text: &str) -> String {
    /// 連續的編號，每個字元的值依序加 1：第一個、最後一個、第一個的值。
    const NUMBERS: [(char, char, u32); 16] = [
        ('²', '³', 2),
        ('¹', '¹', 1),
        ('⁰', '⁰', 0),
        ('⁴', '⁹', 4),
        ('₀', '₉', 0),
        ('①', '⑳', 1),
        ('⓪', '⓪', 0),
        ('㉑', '㉟', 21),
        ('㊱', '㊿', 36),
        ('０', '９', 0),
        // 數學用的粗體、雙線、無襯線、無襯線粗體、等寬數字。
        ('\u{1D7CE}', '\u{1D7D7}', 0),
        ('\u{1D7D8}', '\u{1D7E1}', 0),
        ('\u{1D7E2}', '\u{1D7EB}', 0),
        ('\u{1D7EC}', '\u{1D7F5}', 0),
        ('\u{1D7F6}', '\u{1D7FF}', 0),
        // 七段顯示的數字。
        ('\u{1FBF0}', '\u{1FBF9}', 0),
    ];
    let mut normalized = String::with_capacity(text.len());
    for c in text.chars() {
        if let Some((first, _, value)) = NUMBERS.iter().find(|(first, last, _)| (*first..=*last).contains(&c)) {
            normalized.push_str(&(value + (u32::from(c) - u32::from(*first))).to_string());
        } else {
            normalized.push(if matches!(c, '⁺' | '₊' | '﬩' | '﹢' | '＋') { '+' } else { c });
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::Value;

    use super::*;

    /// C# 版 NFKC 之後只剩數字、正負號與空白的每一個字元（由 `rust/tools/golden` 產生）。
    const NORMALIZED: &str = include_str!("../tests/golden/settings_digit_normalization.jsonl");

    /// .NET 的 `Normalize` 對它丟例外（C# 版顯示「未預期的錯誤」），輸入框打不出來；這裡當成一般的錯字。
    const NOT_NORMALIZABLE: char = '\u{FFFE}';

    /// 每一個 Unicode 字元接上「7」之後的結果都和 C# 版相同：會變成數字、正號或空白的照樣解析，其他的一律看不懂。
    #[test]
    fn 每一個字元當成數字的結果和csharp版相同() {
        let line = |line| {
            let line: Value = serde_json::from_str(line).expect("json");
            let code = line["code"].as_u64().expect("code") as u32;
            (char::from_u32(code).expect("scalar"), line["text"].as_str().expect("text").to_owned())
        };
        let normalized: HashMap<char, String> = NORMALIZED.lines().map(line).collect();

        let mut differences = Vec::new();
        for c in ('\0'..=char::MAX).filter(|c| *c != NOT_NORMALIZABLE) {
            // 正規化之後是空的：前後的空白不算。負數一律超出範圍，兩邊都不接受。
            let expected = normalized.get(&c).and_then(|text| format!("{text}7").parse::<i32>().ok());
            let actual = parse_number(&format!("{c}7"));
            if expected.filter(|value| *value > 0) != actual.filter(|value| *value > 0) {
                differences.push(format!("U+{:04X}：{expected:?} → {actual:?}", u32::from(c)));
            }
        }
        assert!(differences.is_empty(), "{}", differences.join("\n"));
    }

    #[test]
    fn 結尾的nul與它前面的空白不算_同csharp版() {
        assert_eq!(parse_number("45\0\0"), Some(45));
        assert_eq!(parse_number("45 \0"), Some(45));
        assert_eq!(parse_number("45\0 5"), None);
        assert_eq!(parse_number("\u{0}45"), None);
        assert_eq!(parse_number("2147483647"), Some(i32::MAX));
        assert_eq!(parse_number("2147483648"), None);
        assert_eq!(parse_number(""), None);
    }

    #[test]
    fn 清掉整個緩衝區() {
        const CAPACITY: usize = 64;
        let mut bytes = Vec::with_capacity(CAPACITY);
        bytes.extend_from_slice(b"pat-one");
        let address = bytes.as_ptr();

        wipe(&mut bytes);

        // 同一塊記憶體，沒有換到新的緩衝區。
        assert_eq!(bytes.as_ptr(), address);
        assert!(bytes.len() >= CAPACITY && bytes.iter().all(|byte| *byte == 0));
    }
}
