//! repo 管理頁、確認與錯誤與授權對話框、提示：接上真的畫面邏輯，沒有引擎在跑。
//!
//! 和 App 做一樣的事：按鍵先問邏輯，事件交給邏輯，然後重讀 `view()`。結果（送給引擎的指令、要 App 做的動作）記下來給測試看。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use iigy_app::app_window::Placement;
use iigy_app::events::{Event, Events};
use iigy_app::keys::KeyPress;
use iigy_app::ui;
use iigy_app::windows::{Confirm, ErrorWindow, Notices, NoticesEvent, RepoManager, ToastUi};
use iigy_core::engine::{EngineCommand, MonitorSnapshot};
use iigy_core::github::WriteAction;
use iigy_core::localization::write_text::{self, ConfirmTarget};
use iigy_core::localization::{self, AppLanguage};
use iigy_core::logging::ErrorLog;
use iigy_core::models::AppSettings;
use iigy_core::notifications::{ToastContent, ToastLine, ToastTone};
use iigy_core::time::TimeSpan;
use iigy_core::uri::Uri;
use iigy_core::{CoreError, Result};
use iigy_presenter::dialogs::{ConfirmDialogView, DialogEffect, ErrorDialogView, NoticesDialogView};
use iigy_presenter::keyboard::KeyOutcome;
use iigy_presenter::repo_manager_view_model::{RepoManagerEffect, RepoManagerWindow};
use iigy_presenter::toast::{ToastEffect, ToastWindow};
use iigy_presenter::window_host::WindowHost;
use slint::ComponentHandle;

use super::stage::HostStage;
use super::{data, headless};

/// 記下送給引擎的指令，其他的交給真的 `AppHost`。
pub struct RecordingHost {
    pub stage: HostStage,
    posted: RefCell<Vec<EngineCommand>>,
    snapshot: Option<Arc<MonitorSnapshot>>,
}

impl RecordingHost {
    pub fn new(language: AppLanguage) -> Self {
        Self { stage: HostStage::new(language, |_| {}), posted: RefCell::default(), snapshot: None }
    }

    pub fn events(&self) -> &Events {
        &self.stage.events
    }

    /// 到目前為止送給引擎的指令，之後從頭記。
    pub fn posted(&self) -> Vec<EngineCommand> {
        self.posted.take()
    }
}

impl WindowHost for RecordingHost {
    fn settings(&self) -> &AppSettings {
        self.stage.host.settings()
    }

    fn change_settings(&mut self, _: &mut dyn FnMut(&mut AppSettings)) {
        unimplemented!("這幾個視窗不改設定")
    }

    fn save_settings(&self) -> Result<()> {
        unimplemented!("這幾個視窗不改設定")
    }

    fn post(&self, command: EngineCommand) {
        self.posted.borrow_mut().push(command);
    }

    fn latest_snapshot(&self) -> Option<Arc<MonitorSnapshot>> {
        self.snapshot.clone()
    }

    fn error_log(&self) -> &ErrorLog {
        self.stage.host.error_log()
    }

    fn report_background_error(&self, context: &str, error: &CoreError) {
        panic!("{context}: {error}");
    }
}

// ── repo 管理頁 ─────────────────────────────────────────────────────────

/// 參考圖用的 repo，問題標示是目前語言的（引擎產生快照時就決定了語言）。
pub fn repos() -> MonitorSnapshot {
    let text = localization::of(localization::current());
    let mut snapshot = data::snapshot("repos");
    for row in Arc::make_mut(&mut snapshot.repos) {
        let note = match row.repo.full_name.as_str() {
            "octo-org/a-very-long-repository-name-for-layout-testing" => text.problem_actions_not_found,
            "octocat/api-server" => text.problem_pull_requests_unavailable,
            _ => continue,
        };
        row.problem_note = Some(note.to_owned());
    }
    snapshot
}

pub struct RepoStage {
    pub host: RecordingHost,
    pub ui: ui::RepoManagerDialog,
    manager: Rc<RefCell<RepoManager>>,
    /// 按了 ✕ 或 Esc：App 會關掉視窗。
    pub closed: bool,
}

impl RepoStage {
    /// `snapshot` 在換好語言之後才呼叫。
    pub fn new(
        language: AppLanguage,
        snapshot: impl FnOnce() -> Option<MonitorSnapshot>,
        width: f32,
        height: f32,
    ) -> Self {
        let mut host = RecordingHost::new(language);
        host.snapshot = snapshot().map(Arc::new);
        let logic = RepoManagerWindow::new(&host);
        let manager = RepoManager::new(host.events(), Placement::CenterOfScreen, logic).expect("a window");
        let ui = manager.window.ui().clone_strong();
        let manager = Rc::new(RefCell::new(manager));
        let (keys, events) = (Rc::downgrade(&manager), host.events().clone());
        host.events().set_key_handler(move |_, press| {
            let manager = keys.upgrade().expect("still open");
            let KeyOutcome { handled, effect } = manager.borrow_mut().key_down(press);
            events.extend(effect.map(Event::RepoManagerEffect));
            handled
        });
        let mut stage = Self { host, ui, manager, closed: false };
        stage.refresh();
        stage.show(width, height);
        stage
    }

    /// 改成這個大小，並處理因此來的事件（量到的尺寸決定寬版或窄版）。
    pub fn show(&mut self, width: f32, height: f32) {
        headless::show(&self.ui, width, height);
        self.pump();
    }

    fn refresh(&self) {
        self.manager.borrow_mut().refresh();
        headless::settle();
    }

    /// 處理排著的事件，直到沒有為止。
    pub fn pump(&mut self) {
        self.refresh();
        loop {
            let events = self.host.events().take();
            if events.is_empty() {
                return;
            }
            for event in events {
                self.handle(event);
            }
        }
    }

    /// 處理一件事，然後重畫（同 `App::handle`）；後面的事件還排著。
    pub fn handle(&mut self, event: Event) {
        let effect = match event {
            Event::RepoManager(event) => self.manager.borrow_mut().on_event(&self.host, event),
            Event::RepoManagerEffect(effect) => Some(effect),
            _ => None,
        };
        match effect {
            Some(RepoManagerEffect::FocusSearch) => self.manager.borrow().focus_search(),
            Some(RepoManagerEffect::Close) => self.closed = true,
            None => {}
        }
        self.refresh();
    }

    /// 引擎發布了新的快照。
    pub fn apply(&mut self, snapshot: MonitorSnapshot) {
        self.manager.borrow_mut().logic.on_snapshot(&self.host, Arc::new(snapshot));
        self.pump();
    }

    pub fn change_language(&mut self, language: AppLanguage) {
        localization::set_current(language);
        self.manager.borrow_mut().logic.refresh_language();
        self.pump();
    }
}

// ── 確認、錯誤與授權 ─────────────────────────────────────────────────────

/// 三個對話框之一。
pub struct DialogStage<C: ComponentHandle> {
    pub ui: C,
    pub host: RecordingHost,
    scroll: Box<dyn Fn(&DialogEffect)>,
    /// 答案：確認對話框的 `true` 是執行，其他的關掉一律是 `true`。
    pub answers: Vec<bool>,
    /// 要放進剪貼簿的整段文字。
    pub copied: Vec<String>,
}

impl<C: ComponentHandle + 'static> DialogStage<C> {
    fn new<W: 'static>(
        host: RecordingHost,
        window: W,
        ui: impl Fn(&W) -> &C,
        key_down: impl Fn(&W, KeyPress) -> KeyOutcome<DialogEffect> + 'static,
        scroll: impl Fn(&W, &DialogEffect) + 'static,
    ) -> Self {
        let ui = ui(&window).clone_strong();
        let window = Rc::new(window);
        let (keys, events) = (window.clone(), host.events().clone());
        host.events().set_key_handler(move |id, press| {
            let KeyOutcome { handled, effect } = key_down(&keys, press);
            events.extend(effect.map(|effect| Event::DialogEffect(id, effect)));
            handled
        });
        Self {
            ui,
            host,
            scroll: Box::new(move |effect| scroll(&window, effect)),
            answers: Vec::new(),
            copied: Vec::new(),
        }
    }

    /// 處理排著的事件。
    pub fn pump(&mut self) {
        for event in self.host.events().take() {
            match event {
                Event::Confirm(confirmed) => self.answers.push(confirmed),
                Event::ErrorClosed | Event::Notices(NoticesEvent::CloseClicked) => self.answers.push(true),
                Event::DialogEffect(_, effect) => {
                    (self.scroll)(&effect);
                    match effect {
                        DialogEffect::Copy(text) => self.copied.push(text),
                        DialogEffect::Close(answer) => self.answers.push(answer),
                        DialogEffect::Scroll(_) => {}
                    }
                }
                _ => {}
            }
        }
        headless::settle();
    }

    /// 高度由內容決定的對話框：排好版之後的大小。
    fn show_fitting(&self, height: fn(&C) -> f32) {
        const WIDTH: f32 = 480.0;
        // 第一次量的時候寬度還沒定，再量一次才是換行之後的高度。
        for _ in 0..2 {
            headless::show(&self.ui, WIDTH, height(&self.ui));
        }
        self.host.events().take();
    }
}

/// 參考圖用的那一筆。
pub fn target() -> ConfirmTarget {
    ConfirmTarget {
        repo_full_name: "octo-org/sample-app".to_owned(),
        workflow: "CI".to_owned(),
        run_number: 128,
        attempt: 2,
        branch: Some("feature/login".to_owned()),
    }
}

pub fn confirm(language: AppLanguage, action: WriteAction, target: &ConfirmTarget) -> DialogStage<ui::ConfirmDialog> {
    let host = RecordingHost::new(language);
    let view = ConfirmDialogView::new(&write_text::confirm(action, target, localization::current()));
    let dialog = Confirm::new(host.events(), Placement::CenterOfScreen, view).expect("a dialog");
    let stage = DialogStage::new(host, dialog, |dialog| dialog.window.ui(), Confirm::key_down, Confirm::scroll);
    stage.show_fitting(ui::ConfirmDialog::get_wanted);
    stage
}

pub fn error(language: AppLanguage, message: impl FnOnce() -> String) -> DialogStage<ui::ErrorDialog> {
    let host = RecordingHost::new(language);
    let view = ErrorDialogView::new("IsItGreenYet", message());
    let dialog = ErrorWindow::new(host.events(), Placement::CenterOfScreen, view).expect("a dialog");
    let stage = DialogStage::new(host, dialog, |dialog| dialog.window.ui(), ErrorWindow::key_down, ErrorWindow::scroll);
    stage.show_fitting(ui::ErrorDialog::get_wanted);
    stage
}

pub fn notices(language: AppLanguage, width: f32, height: f32) -> DialogStage<ui::NoticesDialog> {
    let host = RecordingHost::new(language);
    let dialog = Notices::new(host.events(), Placement::CenterOfScreen, NoticesDialogView::new()).expect("a dialog");
    let stage = DialogStage::new(host, dialog, |dialog| dialog.window.ui(), Notices::key_down, Notices::scroll);
    headless::show(&stage.ui, width, height);
    stage.host.events().take();
    stage
}

// ── 提示 ────────────────────────────────────────────────────────────────

pub struct ToastStage {
    pub host: RecordingHost,
    pub logic: ToastWindow,
    pub toast: ToastUi,
    /// 要 App 做的事：開連結、開主視窗。
    pub effects: Vec<ToastEffect>,
}

impl ToastStage {
    /// `content` 在換好語言之後才呼叫。
    pub fn new(language: AppLanguage, content: impl FnOnce() -> ToastContent) -> Self {
        let host = RecordingHost::new(language);
        let mut logic = ToastWindow::new(host.stage.clock.clone());
        logic.present(content());
        let mut toast = ToastUi::new(host.events()).expect("a window");
        toast.refresh_icon().expect("the icon");
        toast.refresh(&logic.view().expect("something to show")).expect("a measured title");
        let stage = Self { host, logic, toast, effects: Vec::new() };
        stage.fit();
        stage
    }

    pub fn ui(&self) -> &ui::ToastWindow {
        self.toast.window.ui()
    }

    /// 真的視窗跟著內容改大小，這裡自己來。
    fn fit(&self) {
        let ui = self.ui();
        // 每一行要排過版才建立，第一次量的時候還沒有。
        for _ in 0..2 {
            headless::show(ui, ui.get_wanted_width(), ui.get_wanted_height());
        }
    }

    /// 換上新的內容。
    pub fn present(&mut self, content: ToastContent) {
        self.logic.present(content);
        self.refresh();
    }

    /// 重畫；內容沒了（已經關掉）時不動。
    fn refresh(&mut self) {
        if let Some(view) = self.logic.view() {
            self.toast.refresh(&view).expect("a measured title");
            self.fit();
        }
    }

    pub fn pump(&mut self) {
        for event in self.host.events().take() {
            let Event::Toast(event) = event else { continue };
            self.effects.extend(event.apply(&mut self.logic, &self.host));
        }
        self.refresh();
    }
}

/// 參考圖用的提示（`toast-<name>`）；中文的，除非名稱結尾是 `-en`。
pub fn toast(name: &str) -> ToastContent {
    const FIX: &str = "Fix login flow for SSO users · feature/login · by alice";
    let (title, lines, more, tone): (&str, &[&str], Option<&str>, ToastTone) = match name {
        "failure" => ("失敗：octo-org/sample-app · Integration tests #101", &[FIX], None, ToastTone::Failure),
        "success" => (
            "成功：octo-org/sample-app · CI #102",
            &["Update dependencies · main · by alice"],
            None,
            ToastTone::Success,
        ),
        "neutral" => ("取消：octo-org/sample-app · Docs #103", &["Docs · main · by alice"], None, ToastTone::Neutral),
        "short" => ("短", &["一行"], None, ToastTone::Neutral),
        "long" => (
            "失敗（啟動失敗）：octo-org/a-very-long-repository-name-for-layout-testing · \
             Build and publish container images #104",
            &["Refactor the authentication middleware to support multiple identity providers · \
               feature/very-long-branch-name-for-testing · by alice"],
            None,
            ToastTone::Failure,
        ),
        "two" => (
            "2 筆執行有變化（1 失敗、1 成功）",
            &["失敗：octo-org/sample-app · CI #201", "成功：octo-org/sample-app · CI #202"],
            None,
            ToastTone::Failure,
        ),
        "many" => (
            "7 筆執行有變化（2 失敗、2 成功、3 其他）",
            &[
                "失敗：octo-org/sample-app · CI #201",
                "成功：octo-org/sample-app · CI #202",
                "失敗（逾時）：octo-org/sample-app · Nightly #203",
                "取消：octo-org/sample-app · Docs #204",
                "成功：octo-org/sample-app · Docs #205",
            ],
            Some("還有 2 筆"),
            ToastTone::Failure,
        ),
        "many-success" => (
            "3 筆執行有變化（3 成功）",
            &[
                "成功：octo-org/sample-app · CI #301",
                "成功：octo-org/sample-app · Docs #302",
                "成功：octo-org/sample-app · Lint #303",
            ],
            None,
            ToastTone::Success,
        ),
        "locked" => ("鎖定期間的變化（1 失敗）", &["失敗：octo-org/sample-app · CI #401"], None, ToastTone::Failure),
        "update" => ("有新版本：0.5.0", &["點這裡開啟 release 頁面"], None, ToastTone::Neutral),
        "update-and-run" => {
            ("失敗：octo-org/sample-app · CI #501", &[FIX, "有新版本：0.5.0（點這裡開啟）"], None, ToastTone::Failure)
        }
        "failure-en" => ("Failed: octo-org/sample-app · Integration tests #101", &[FIX], None, ToastTone::Failure),
        "many-en" => (
            "7 runs changed (2 failed, 2 succeeded, 3 other)",
            &[
                "Failed: octo-org/sample-app · CI #201",
                "Succeeded: octo-org/sample-app · CI #202",
                "Failed (timed out): octo-org/sample-app · Nightly #203",
                "Cancelled: octo-org/sample-app · Docs #204",
                "Succeeded: octo-org/sample-app · Docs #205",
            ],
            Some("2 more"),
            ToastTone::Failure,
        ),
        "locked-en" => {
            ("Changes while locked (1 failed)", &["Failed: octo-org/sample-app · CI #401"], None, ToastTone::Failure)
        }
        other => panic!("no toast is called {other}"),
    };
    let link = |number: usize| Uri::parse(&format!("https://github.com/octo-org/sample-app/actions/runs/{number}"));
    let line = |(index, text): (usize, &&str)| ToastLine { text: (*text).to_owned(), url: link(index), tone };
    ToastContent {
        title: title.to_owned(),
        lines: lines.iter().enumerate().map(line).collect(),
        more_text: more.map(str::to_owned),
        tone,
        duration: TimeSpan::from_secs(5),
        // 單筆點空白處開那一筆；彙總開主視窗。
        open_url: (lines.len() == 1).then(|| link(0)).flatten(),
    }
}
