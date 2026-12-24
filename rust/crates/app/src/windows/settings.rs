//! 設定頁（ui/settings.slint）。

use iigy_core::Result;
use iigy_core::localization::{self, AppLanguage};
use iigy_core::models::AuthMode;
use iigy_presenter::keyboard::KeyOutcome;
use iigy_presenter::settings_view_model::{
    PatText, SettingsControl, SettingsDraft, SettingsEffect, SettingsSection, SettingsView, SettingsWindow,
};
use iigy_presenter::window_navigator::{DialogPlacement, DialogWindow};
use slint::Global;

use super::confirm::owner_of;
use super::{BORDER, resizable_frame};
use crate::app::App;
use crate::app_window::{AppWindow, FrameComponent, Placement, WindowId, WindowNotice, WindowSpec};
use crate::events::{Event, Events, Opener};
use crate::keys::KeyPress;
use crate::outside::Outside;
use crate::ui;

/// 使用者在設定頁做的事。
#[derive(Debug)]
pub enum SettingsEvent {
    /// 按了按鈕或連結。
    Pressed(SettingsControl),
    /// 點了核取方塊或選項。
    Toggled(SettingsControl),
    /// 改了數字欄位，附上整段文字。
    NumberEdited(SettingsControl, String),
    /// PAT 輸入框的內容變了；內容留在輸入框裡，事件會寫進除錯輸出，不可以帶著它。
    PatEdited { is_empty: bool },
    /// 按了方向鍵。
    Moved(ui::SettingsMove),
}

pub struct Settings {
    pub window: AppWindow<ui::SettingsDialog>,
    pub logic: SettingsWindow,
    /// 上一次畫的內容，以及那時的語言。
    shown: Option<(AppLanguage, SettingsView)>,
    /// 停用時正好有焦點的元件；焦點先放在視窗本身。
    suspended: Option<SettingsControl>,
}

impl Settings {
    pub fn new(events: &Events, placement: Placement, logic: SettingsWindow) -> Result<Self> {
        let spec = WindowSpec {
            id: WindowId::Settings,
            frame: resizable_frame(1),
            border: Some(BORDER),
            owner: owner_of(&placement),
            placement,
            modal: true,
        };
        let window = AppWindow::new(events, spec, ui::SettingsDialog::new)?;
        connect(window.ui(), events);
        let draft = logic.view().draft;
        let data = ui::SettingsData::get(window.ui());
        data.set_failure_toast_seconds(draft.failure_toast_seconds.into());
        data.set_success_toast_seconds(draft.success_toast_seconds.into());
        data.set_log_tail_lines(draft.log_tail_lines.into());
        Ok(Self { window, logic, shown: None, suspended: None })
    }

    pub fn refresh(&mut self) {
        let shown = (localization::current(), self.logic.view());
        if self.shown.as_ref() == Some(&shown) {
            return;
        }
        let (language, view) = &shown;
        let data = ui::SettingsData::get(self.window.ui());
        if self.shown.as_ref().is_none_or(|(before, _)| before != language) {
            data.set_texts(texts_of(view));
        }
        data.set_choices(choices_of(&view.draft));
        data.set_state(state_of(view));
        self.release_disabled_focus(view);
        self.shown = Some(shown);
    }

    /// 有焦點的元件停用了：焦點移到視窗本身（同 WPF），否則焦點框還畫在按不動的按鈕上。
    fn release_disabled_focus(&mut self, view: &SettingsView) {
        if let Some(control) = self.focused_control().filter(|control| !view.is_enabled(*control)) {
            self.suspended = Some(control);
            self.window.ui().take_focus();
        }
    }

    /// 切回這個視窗：停用時失去焦點的元件又能用了，而且使用者沒有自己移到別的地方，就還給它（同 WPF 的邏輯焦點）。
    fn restore_suspended_focus(&mut self) {
        if self.focused_control().is_some() {
            self.suspended = None;
        } else if let Some(control) = self.suspended.take_if(|control| self.logic.view().is_enabled(*control)) {
            self.give_focus_back(control);
        }
    }

    /// 焦點在哪個元件；不在任何一個上面時是 `None`。
    pub fn focused_control(&self) -> Option<SettingsControl> {
        control_of(self.window.ui().get_focused())
    }

    /// 把焦點移到這個元件；`by_key` 是使用者用鍵盤移過來的。
    fn focus(&self, control: SettingsControl, by_key: bool) {
        self.window.ui().invoke_focus_item(item_of(control), by_key);
    }

    /// 停用過的元件又能用了，把焦點還給它：使用者最近用的是鍵盤時也畫焦點框（同 WPF，2026-12-24 量過「儲存」）。
    fn give_focus_back(&self, control: SettingsControl) {
        self.focus(control, self.window.events().is_keyboard_used_last());
    }

    /// 方向鍵：移到畫面上那個方向的下一個元件，跳過停用的；沒有就不動。
    fn move_focus(&self, direction: ui::SettingsMove) {
        let view = self.logic.view();
        let target = self
            .focused_control()
            .filter(|control| !is_text_field(*control))
            .and_then(|control| neighbor(control, direction, |control| view.is_enabled(control)));
        if let Some(target) = target {
            self.focus(target, true);
        }
    }

    /// 讀出 PAT 輸入框的內容並立刻清空。
    fn take_pat(&self) -> PatText {
        let data = ui::SettingsData::get(self.window.ui());
        let text = data.get_pat();
        self.clear_pat();
        PatText::new(text.into())
    }

    fn clear_pat(&self) {
        ui::SettingsData::get(self.window.ui()).set_pat(slint::SharedString::new());
    }
}

fn connect(ui: &ui::SettingsDialog, events: &Events) {
    let data = ui::SettingsData::get(ui);
    let sender = || {
        let events = events.clone();
        move |event: Option<SettingsEvent>| events.extend(event.map(Event::Settings))
    };
    let send = sender();
    data.on_pressed(move |item| send(control_of(item).map(SettingsEvent::Pressed)));
    let send = sender();
    data.on_toggled(move |item| send(control_of(item).map(SettingsEvent::Toggled)));
    let send = sender();
    data.on_number_edited(move |item, text| {
        send(control_of(item).map(|control| SettingsEvent::NumberEdited(control, text.into())))
    });
    let send = sender();
    data.on_pat_edited(move |is_empty| send(Some(SettingsEvent::PatEdited { is_empty })));
    let send = sender();
    data.on_moved(move |direction| send(Some(SettingsEvent::Moved(direction))));
}

// ── 畫面邏輯與 .slint 檔的對照 ──────────────────────────────────────────

const fn item_of(control: SettingsControl) -> ui::SettingsItem {
    match control {
        SettingsControl::TitleClose => ui::SettingsItem::TitleClose,
        SettingsControl::GhCli => ui::SettingsItem::GhCli,
        SettingsControl::Pat => ui::SettingsItem::Pat,
        SettingsControl::CheckConnection => ui::SettingsItem::CheckConnection,
        SettingsControl::PatBox => ui::SettingsItem::PatBox,
        SettingsControl::ClearPat => ui::SettingsItem::ClearPat,
        SettingsControl::IgnoreGhTokenEnv => ui::SettingsItem::IgnoreGhTokenEnv,
        SettingsControl::IncludeForks => ui::SettingsItem::IncludeForks,
        SettingsControl::IncludeCollaboratorRepos => ui::SettingsItem::IncludeCollaboratorRepos,
        SettingsControl::NotifyTrackedFailure => ui::SettingsItem::NotifyTrackedFailure,
        SettingsControl::NotifyMyRunSuccess => ui::SettingsItem::NotifyMyRunSuccess,
        SettingsControl::NotifyWatchedRunDone => ui::SettingsItem::NotifyWatchedRunDone,
        SettingsControl::FailureToastSeconds => ui::SettingsItem::FailureToastSeconds,
        SettingsControl::SuccessToastSeconds => ui::SettingsItem::SuccessToastSeconds,
        SettingsControl::LogTailLines => ui::SettingsItem::LogTailLines,
        SettingsControl::AllowWriteActions => ui::SettingsItem::AllowWriteActions,
        SettingsControl::RunAtStartup => ui::SettingsItem::RunAtStartup,
        SettingsControl::MinimizeToTray => ui::SettingsItem::MinimizeToTray,
        SettingsControl::AlwaysOnTop => ui::SettingsItem::AlwaysOnTop,
        SettingsControl::CheckForUpdates => ui::SettingsItem::CheckForUpdates,
        SettingsControl::English => ui::SettingsItem::English,
        SettingsControl::TraditionalChinese => ui::SettingsItem::TraditionalChinese,
        SettingsControl::OpenDataFolder => ui::SettingsItem::OpenDataFolder,
        SettingsControl::ProjectLink => ui::SettingsItem::ProjectLink,
        SettingsControl::Notices => ui::SettingsItem::Notices,
        SettingsControl::Cancel => ui::SettingsItem::Cancel,
        SettingsControl::Save => ui::SettingsItem::Save,
    }
}

fn control_of(item: ui::SettingsItem) -> Option<SettingsControl> {
    SettingsControl::TAB_ORDER.into_iter().find(|control| item_of(*control) == item)
}

fn texts_of(view: &SettingsView) -> ui::SettingsTexts {
    let label = |control: SettingsControl| control.label().into();
    let title = |section: SettingsSection| section.title().into();
    ui::SettingsTexts {
        title: view.title.into(),
        title_close: label(SettingsControl::TitleClose),
        account_title: title(SettingsSection::Account),
        auth_method: view.auth_method_text.into(),
        gh_cli: label(SettingsControl::GhCli),
        pat: label(SettingsControl::Pat),
        check_connection: label(SettingsControl::CheckConnection),
        pat_box: label(SettingsControl::PatBox),
        clear_pat: label(SettingsControl::ClearPat),
        ignore_gh_token_env: label(SettingsControl::IgnoreGhTokenEnv),
        scope_title: title(SettingsSection::Scope),
        include_forks: label(SettingsControl::IncludeForks),
        include_collaborator_repos: label(SettingsControl::IncludeCollaboratorRepos),
        notifications_title: title(SettingsSection::Notifications),
        notify_tracked_failure: label(SettingsControl::NotifyTrackedFailure),
        notify_my_run_success: label(SettingsControl::NotifyMyRunSuccess),
        notify_watched_run_done: label(SettingsControl::NotifyWatchedRunDone),
        failure_toast_seconds: label(SettingsControl::FailureToastSeconds),
        success_toast_seconds: label(SettingsControl::SuccessToastSeconds),
        failed_log_title: title(SettingsSection::FailedLog),
        log_tail_lines: label(SettingsControl::LogTailLines),
        write_actions_title: title(SettingsSection::WriteActions),
        allow_write_actions: label(SettingsControl::AllowWriteActions),
        allow_write_actions_hint: view.allow_write_actions_hint.into(),
        general_title: title(SettingsSection::General),
        run_at_startup: label(SettingsControl::RunAtStartup),
        minimize_to_tray: label(SettingsControl::MinimizeToTray),
        always_on_top: label(SettingsControl::AlwaysOnTop),
        check_for_updates: label(SettingsControl::CheckForUpdates),
        language_title: title(SettingsSection::Language),
        english: label(SettingsControl::English),
        traditional_chinese: label(SettingsControl::TraditionalChinese),
        data_title: title(SettingsSection::Data),
        data_folder: (&view.data_folder).into(),
        open_data_folder: label(SettingsControl::OpenDataFolder),
        project_link: label(SettingsControl::ProjectLink),
        version: (&view.version_label).into(),
        notices: label(SettingsControl::Notices),
        cancel: label(SettingsControl::Cancel),
        save: label(SettingsControl::Save),
    }
}

fn choices_of(draft: &SettingsDraft) -> ui::SettingsChoices {
    ui::SettingsChoices {
        gh_cli: draft.auth_mode == AuthMode::GhCli,
        pat: draft.auth_mode == AuthMode::Pat,
        ignore_gh_token_env: draft.ignore_gh_token_env,
        include_forks: draft.include_forks,
        include_collaborator_repos: draft.include_collaborator_repos,
        notify_tracked_failure: draft.notify_tracked_failure,
        notify_my_run_success: draft.notify_my_run_success,
        notify_watched_run_done: draft.notify_watched_run_done,
        allow_write_actions: draft.allow_write_actions,
        run_at_startup: draft.run_at_startup,
        minimize_to_tray: draft.minimize_to_tray,
        always_on_top: draft.always_on_top,
        check_for_updates: draft.check_for_updates,
        english: draft.language == AppLanguage::English,
        traditional_chinese: draft.language == AppLanguage::TraditionalChinese,
    }
}

fn state_of(view: &SettingsView) -> ui::SettingsState {
    ui::SettingsState {
        account: format!("{}{}", view.signed_in_as_text, view.account_text).into(),
        token_source: format!("{}{}", view.token_source_label, view.token_source_text).into(),
        connection: (&view.connection_text).into(),
        scopes: (&view.scopes_text).into(),
        pat_hint: view.pat_hint.into(),
        error: (&view.error_text).into(),
        status: (&view.status_text).into(),
        can_edit: view.can_edit,
        can_check_connection: view.is_enabled(SettingsControl::CheckConnection),
        can_enter_pat: view.is_enabled(SettingsControl::PatBox),
        can_save: view.is_enabled(SettingsControl::Save),
    }
}

/// 點了核取方塊或選項之後的樣子；選項只能選上，不能取消。
fn toggle(draft: &mut SettingsDraft, control: SettingsControl) {
    let flag = match control {
        SettingsControl::GhCli => return draft.auth_mode = AuthMode::GhCli,
        SettingsControl::Pat => return draft.auth_mode = AuthMode::Pat,
        SettingsControl::English => return draft.language = AppLanguage::English,
        SettingsControl::TraditionalChinese => return draft.language = AppLanguage::TraditionalChinese,
        SettingsControl::IgnoreGhTokenEnv => &mut draft.ignore_gh_token_env,
        SettingsControl::IncludeForks => &mut draft.include_forks,
        SettingsControl::IncludeCollaboratorRepos => &mut draft.include_collaborator_repos,
        SettingsControl::NotifyTrackedFailure => &mut draft.notify_tracked_failure,
        SettingsControl::NotifyMyRunSuccess => &mut draft.notify_my_run_success,
        SettingsControl::NotifyWatchedRunDone => &mut draft.notify_watched_run_done,
        SettingsControl::AllowWriteActions => &mut draft.allow_write_actions,
        SettingsControl::RunAtStartup => &mut draft.run_at_startup,
        SettingsControl::MinimizeToTray => &mut draft.minimize_to_tray,
        SettingsControl::AlwaysOnTop => &mut draft.always_on_top,
        SettingsControl::CheckForUpdates => &mut draft.check_for_updates,
        _ => return,
    };
    *flag = !*flag;
}

fn set_number(draft: &mut SettingsDraft, control: SettingsControl, text: String) {
    match control {
        SettingsControl::FailureToastSeconds => draft.failure_toast_seconds = text,
        SettingsControl::SuccessToastSeconds => draft.success_toast_seconds = text,
        SettingsControl::LogTailLines => draft.log_tail_lines = text,
        _ => {}
    }
}

// ── 方向鍵 ───────────────────────────────────────────────────────────

/// 方向鍵留給插入點的元件（WPF 的輸入框每個方向都自己收下）。
const fn is_text_field(control: SettingsControl) -> bool {
    matches!(
        control,
        SettingsControl::PatBox
            | SettingsControl::FailureToastSeconds
            | SettingsControl::SuccessToastSeconds
            | SettingsControl::LogTailLines
    )
}

/// 不是一個元件一排的地方，由左到右；其他的都自己一排。上下的順序同 [`SettingsControl::TAB_ORDER`]。
const SHARED_ROWS: [[SettingsControl; 2]; 4] = [
    [SettingsControl::GhCli, SettingsControl::Pat],
    [SettingsControl::PatBox, SettingsControl::ClearPat],
    [SettingsControl::English, SettingsControl::TraditionalChinese],
    [SettingsControl::Cancel, SettingsControl::Save],
];

/// WPF 的方向鍵找那個方向最近的元件。這一頁由上到下只有一欄，所以左右是同一排的另一個，上下是上一排或下一排
/// 第一個能用的。
fn neighbor(
    from: SettingsControl,
    direction: ui::SettingsMove,
    is_enabled: impl Fn(SettingsControl) -> bool,
) -> Option<SettingsControl> {
    let row_of = |control: SettingsControl| {
        let shared = SHARED_ROWS.iter().find(|row| row.contains(&control));
        shared.map_or_else(|| vec![control], |row| row.to_vec())
    };
    let usable = |row: Vec<SettingsControl>| row.into_iter().find(|control| is_enabled(*control));
    let row = row_of(from);
    let order = SettingsControl::TAB_ORDER;
    let position = |control: SettingsControl| order.iter().position(|other| *other == control).expect("every control");
    match direction {
        ui::SettingsMove::Left => usable(row.into_iter().take_while(|control| *control != from).collect()),
        ui::SettingsMove::Right => usable(row.into_iter().skip_while(|control| *control != from).skip(1).collect()),
        ui::SettingsMove::Up => order[..position(row[0])].iter().rev().find_map(|above| usable(row_of(*above))),
        ui::SettingsMove::Down => {
            order[position(row[row.len() - 1]) + 1..].iter().find_map(|below| usable(row_of(*below)))
        }
    }
}

impl App {
    pub(crate) fn open_settings(&mut self, placement: DialogPlacement) -> Result<()> {
        let placement = self.dialog_placement(placement);
        let logic = SettingsWindow::new(&self.host);
        self.ui.settings = Some(Settings::new(&self.ui.events, placement, logic)?);
        Ok(())
    }

    /// 任何原因關閉都走這裡：清空 PAT，存過設定的話套用到其他視窗。
    pub(crate) fn close_settings(&mut self) {
        self.ui.notices = None;
        let Some(settings) = self.ui.settings.take() else { return };
        settings.clear_pat();
        self.ui.navigator.closed(DialogWindow::Settings);
        let Settings { window, logic, .. } = settings;
        drop(window);
        if logic.close()
            && self.ui.main.as_mut().is_some_and(|main| main.logic.apply_saved_settings(self.host.settings()))
        {
            self.refresh_language();
        }
    }

    pub(crate) fn on_settings(&mut self, event: SettingsEvent) {
        let Some(settings) = &mut self.ui.settings else { return };
        let effect = match event {
            SettingsEvent::Pressed(control) => settings.logic.press(control),
            SettingsEvent::Toggled(control) => settings.logic.edit(|draft| toggle(draft, control)),
            SettingsEvent::NumberEdited(control, text) => settings.logic.edit(|draft| set_number(draft, control, text)),
            SettingsEvent::PatEdited { is_empty } => {
                settings.logic.pat_changed(is_empty);
                None
            }
            SettingsEvent::Moved(direction) => {
                settings.move_focus(direction);
                None
            }
        };
        self.run_settings(effect);
    }

    pub(crate) fn on_settings_notice(&mut self, serial: u32, notice: &WindowNotice) -> Result<()> {
        let Some(settings) = self.ui.settings.as_mut().filter(|settings| settings.window.is(serial)) else {
            return Ok(());
        };
        if matches!(notice, WindowNotice::CloseRequested) {
            self.close_settings();
            return Ok(());
        }
        let shown = settings.window.on_notice(notice);
        if matches!(notice, WindowNotice::ActiveChanged(true)) {
            settings.restore_suspended_focus();
        }
        if shown.is_err() {
            self.close_settings();
        }
        shown
    }

    pub(crate) fn settings_key_down(&mut self, press: KeyPress) -> bool {
        let Some(settings) = &mut self.ui.settings else { return false };
        let focused = settings.focused_control();
        let KeyOutcome { handled, effect } = settings.logic.key_down(press.key, press.modifiers, focused);
        self.ui.events.extend(effect.map(Event::SettingsEffect));
        handled
    }

    /// 設定頁的畫面邏輯要的動作。`finish_…` 可能再給下一個動作。
    pub(crate) fn run_settings(&mut self, effect: impl Into<Option<SettingsEffect>>) {
        let (Some(effect), Some(settings)) = (effect.into(), &mut self.ui.settings) else { return };
        match effect {
            SettingsEffect::ClearPatBox => settings.clear_pat(),
            SettingsEffect::Save => {
                let focused = settings.focused_control();
                let pat = settings.take_pat();
                let effect = settings.logic.save(&mut self.host, focused, pat);
                self.run_settings(effect);
            }
            SettingsEffect::VerifyToken(request) => self.host.verify_token(request),
            SettingsEffect::CheckConnection(request) => self.host.check_connection(request),
            SettingsEffect::OpenDataFolder => self.ui.outside.push(Outside::OpenDataFolder(Opener::Settings)),
            SettingsEffect::OpenLink(uri) => self.ui.outside.push(Outside::OpenLink(Opener::Settings, uri)),
            SettingsEffect::ShowNotices(view) => self.open_notices(view),
            SettingsEffect::Focus(control) => {
                // 先畫好：停用中的元件收不到焦點，而它可能剛剛才恢復。
                settings.refresh();
                settings.give_focus_back(control);
            }
            SettingsEffect::Close => self.close_settings(),
        }
    }
}
