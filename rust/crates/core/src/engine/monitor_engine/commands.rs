//! App 的指令、全量刷新、鎖定與刷新模式、認證的重新檢查（MonitorEngine.Commands.cs）。

use super::{MonitorEngine, is_stopping};
use crate::auth::AuthStatus;
use crate::cancel::Cancel;
use crate::engine::state::{
    ClassifyCause, EngineSettings, OFFLINE_PROBE_TARGET, PROBE_A_TARGET, PROBE_B_TARGET, REPO_LIST_TARGET, StepState,
};
use crate::engine::{EngineCommand, PollTarget, TargetKind};
use crate::error::attempt_async;
use crate::models::{AppSettings, AuthMode, RefreshMode};
use crate::polling::{RequestPriority, periodic};
use crate::time::TimeSpan;
use crate::tracking::category_of;
use crate::{Result, hook_scope, tuning};

impl MonitorEngine {
    /// 先處理完所有排隊的指令，這些指令就不會排在網路請求後面（spec §3.1）。
    pub(super) async fn process_commands(&self, st: &mut StepState, cancel: &Cancel) -> Result<()> {
        loop {
            // 取出一個就放掉佇列的鎖再執行：執行途中可能有新的指令排進來。
            let next = self.shared.commands.lock().pop_front();
            let Some(command) = next else {
                return Ok(());
            };

            let name = command.name();
            match attempt_async(self.apply_command(st, command, cancel)).await {
                Ok(()) => {}
                Err(error) if is_stopping(&error, cancel) => return Err(error),
                Err(error) => self.report_unexpected(&format!("處理指令 {name}"), &error),
            }
        }
    }

    async fn apply_command(&self, st: &mut StepState, command: EngineCommand, cancel: &Cancel) -> Result<()> {
        match command {
            EngineCommand::RefreshAll => {
                self.full_refresh(st)?;
            }

            // 序號、被擋住時立即完成、刷新完成的判斷（第二階段 spec §10.5，status.rs）。
            EngineCommand::CliRefresh => self.on_cli_refresh(st)?,

            EngineCommand::SetLocked(locked) => self.set_locked(st, locked)?,

            EngineCommand::Suspend => st.suspended = true,

            EngineCommand::Resume => {
                // 喚醒：立即全量刷新；網路可能還沒起來，失敗就走離線流程（spec §6.5）。
                st.suspended = false;
                st.update_eval_requested = true;
                self.full_refresh(st)?;
            }

            EngineCommand::NetworkAvailable => {
                if self.offline.is_offline() {
                    st.scheduler.schedule_now(OFFLINE_PROBE_TARGET, RequestPriority::Probe);
                }
            }

            EngineCommand::SetRefreshMode(mode) => self.apply_refresh_mode(st, mode)?,

            EngineCommand::SetOverride { repo_id, value } => {
                self.cache.set_override(repo_id, value)?;

                // 寫入成功才算設過：失敗時這份檔裡沒有這一筆，留著只會佔名額，滿額時還會蓋掉 latest 裡真正的設定。
                // 其實寫進去了卻回報失敗的話，丟棄之前 is_discardable 讀得到資料列，一樣會留。
                st.database_may_hold_settings = true;
                st.overrides.insert(repo_id, value);
                if st.repos.contains_key(&repo_id) {
                    self.reclassify(st, repo_id, ClassifyCause::User, None)?;
                    if self.needs_collaborator_list(st) {
                        self.ensure_probe_b(st);
                    }
                }
            }

            EngineCommand::SetWatched { run_id, watched } => {
                if !watched || self.can_watch(st, run_id)? {
                    self.set_watched(st, run_id, watched)?;
                }
            }

            EngineCommand::SettingsChanged(settings) => {
                let settings = self.last_queued_settings().unwrap_or(settings);
                self.apply_settings(st, &settings, cancel).await?;
            }

            EngineCommand::RecheckAuth => self.recheck_auth_now(st, cancel).await?,

            // 時區只影響顯示；每次都重新問系統，這一步結束時照常發布新快照（spec §6.5）。
            EngineCommand::TimeZoneChanged => {}

            EngineCommand::ToastDismissed => st.toasts.dismissed(),

            EngineCommand::RepoManagerOpened => self.request_collaborator_list_once(st),
        }
        Ok(())
    }

    /// 開啟 repo 管理頁時抓一次清單 B（spec §5.1）：進行中的那一輪還沒抓到清單 B 就接著抓；沒有進行中的就立即開一輪
    /// （帶 ETag，沒變時是 304）。抓完一輪完整的清單 B 才清掉要求；離線或這一輪中途失敗時留著，下一輪照樣帶上。
    fn request_collaborator_list_once(&self, st: &mut StepState) {
        st.collaborator_list_once = true;
        if let Some(round) = &mut st.round {
            if !round.on_collaborator_list {
                round.include_collaborators = true;
            }

            return;
        }

        if !self.offline.is_offline() && (!st.is_held(&REPO_LIST_TARGET) || self.retry_due(st, &REPO_LIST_TARGET)) {
            st.scheduler.schedule_now(REPO_LIST_TARGET, RequestPriority::User);
        }
    }

    /// 全量刷新（spec §6.6）：push 探測、所有監看中 repo 的 runs 與 PR 清單排成現在到期，照樣帶 ETag、受節流控制。
    /// 離線時改成立即探測一次連線；等錯誤重試的目標（404、權限錯誤）在重試間隔內不提前（[`Self::retry_due`]）。
    /// 暫停模式下這次執行還沒抓完過 repo 清單時，用一輪完整重抓代替探測（[`Self::refresh_repo_list_instead_of_probes`]）。
    /// 回傳這次排成現在到期的目標（離線時只有離線探測）：命令列刷新把它們當成這一批（第二階段 spec §10.5 第 3 點）。
    ///
    /// workflow 清單還沒查過的監看中 repo 要先有 E3 才排 E4（有 workflow 才 E4），所以改成立即補查 E3、回來後照常排 E4
    /// （暫停模式也一樣，見 `refresh_after_first_workflow_check`）；
    /// 這不是週期性的 workflow 清單刷新（那仍依 `WORKFLOWS_REFRESH`）。第一次 E3 遇到暫時性錯誤時，F5 不必再等一個間隔。
    pub(super) fn full_refresh(&self, st: &mut StepState) -> Result<Vec<PollTarget>> {
        hook_scope!("FullRefresh");
        let mut scheduled = Vec::new();
        if self.offline.is_offline() {
            schedule_now(st, &mut scheduled, OFFLINE_PROBE_TARGET, RequestPriority::Probe);
            return Ok(scheduled);
        }

        if self.refresh_repo_list_instead_of_probes(st) {
            scheduled.push(REPO_LIST_TARGET);
        } else {
            // 等錯誤重試的探測（非限流的 403／404）同樣在重試間隔內不提前。
            if !st.is_held(&PROBE_A_TARGET) || self.retry_due(st, &PROBE_A_TARGET) {
                schedule_now(st, &mut scheduled, PROBE_A_TARGET, RequestPriority::Probe);
            }

            if self.needs_collaborator_list(st) && (!st.is_held(&PROBE_B_TARGET) || self.retry_due(st, &PROBE_B_TARGET))
            {
                schedule_now(st, &mut scheduled, PROBE_B_TARGET, RequestPriority::Probe);
            }
        }

        let mut repos: Vec<_> = st.repos.values().filter(|repo| st.is_monitored(repo.id)).cloned().collect();
        repos.sort_by_key(|repo| repo.id);
        for repo in repos {
            if st.state_of(repo.id).workflows_total.is_none() {
                let workflows_target = PollTarget::repo(TargetKind::Workflows, repo.id);
                if st.current.as_ref() != Some(&workflows_target)
                    && (!st.is_held(&workflows_target) || self.retry_due(st, &workflows_target))
                {
                    schedule_now(st, &mut scheduled, workflows_target, RequestPriority::Maintenance);
                }

                continue;
            }

            let runs_target = PollTarget::repo(TargetKind::Runs, repo.id);
            if !st.is_held(&runs_target) || self.retry_due(st, &runs_target) {
                let priority = self.runs_priority(st, &repo)?;
                schedule_now(st, &mut scheduled, runs_target, priority);
            }

            let pulls_target = PollTarget::repo(TargetKind::PullRequests, repo.id);
            if (!st.pr_stopped.contains(&repo.id) && !st.is_held(&pulls_target)) || self.retry_due(st, &pulls_target) {
                schedule_now(st, &mut scheduled, pulls_target, RequestPriority::PullRequests);
            }
        }

        Ok(scheduled)
    }

    /// 暫停模式沒有週期性的完整重抓，也沒有啟動時的那一輪（spec §5.3）：這次執行還沒抓完過清單時，全量刷新補做一輪，代替探測（spec §6.6）。
    /// 探測只有最近 push 的第 1 頁，repo 超過一頁時看不到其他的，它們的失敗算不進總狀態。一輪完整重抓已經包含探測要看的內容，不必兩個都送；
    /// 這一輪也排進命令列刷新的這一批，最後一頁回來才算處理完（`run_target`）。
    /// 已經排好或進行中的那一輪（例如開啟 repo 管理頁開始的）就是這一輪：`schedule_now` 不改它的到期時間，優先序也不降低。
    /// 補做完整重抓、不必送探測時回 `true`；由呼叫端把完整重抓加進這一批。
    ///
    /// 這兩種情況照舊送探測，總狀態不會因此變成成功（`summarize`）：等錯誤重試的清單在重試間隔內不提前（spec §6.1）；
    /// 重建資料庫的退避期間，抓回來的清單會被下一次重建清掉，儲存層還壞時也寫不進去，每按一次就多送一輪是白花額度。
    fn refresh_repo_list_instead_of_probes(&self, st: &mut StepState) -> bool {
        if st.refresh_mode != RefreshMode::Paused
            || st.repo_list_fetched
            || self.recovery_waiting()
            || (st.round.is_none() && st.is_held(&REPO_LIST_TARGET) && !self.retry_due(st, &REPO_LIST_TARGET))
        {
            return false;
        }

        st.scheduler.schedule_now(REPO_LIST_TARGET, RequestPriority::Maintenance);
        true
    }

    /// 等錯誤重試（權限錯誤、補抓或 E7 停用等）而且不在排程裡的目標，已經到了重試的時間：從上一次送出起算該問題的重試間隔（spec §6.1）；
    /// 沒有送出紀錄（例如長時間暫停後被清理掉）時當成已到。暫停模式下沒有週期性輪詢會排它（`ensure_retry` 不排），
    /// F5 是唯一的刷新方式（spec §6.2、§6.6），所以全量刷新照這個規則送。還在排程裡的照它排定的時間；
    /// 404 等完整重抓確認的交給完整重抓（spec §5.4），都不算。
    fn retry_due(&self, st: &mut StepState, target: &PollTarget) -> bool {
        if target.repo_id.is_some_and(|repo_id| st.pending_404.contains(&(repo_id, target.kind))) {
            return false;
        }
        let Some(retry_interval) = st.retry_interval(target) else {
            return false;
        };
        if st.scheduler.contains(target) {
            return false;
        }

        // 重試間隔同 ensure_retry（乘上 k、受鎖定下限約束）；刷新模式在這裡只會讓暫停時回 None，所以固定用自動模式算間隔本身。
        let k = self.stretch(st);
        let interval = periodic(retry_interval, RefreshMode::Auto, k, st.locked, false).unwrap_or(retry_interval);
        st.last_sent.get(target).is_none_or(|sent| self.time.elapsed_since(*sent) >= interval)
    }

    /// 鎖定時所有間隔下限變 `LOCKED_MIN_INTERVAL`、通知改為暫存；解鎖時全量刷新、暫存的通知彙總成一則（spec §6.5、§9.5）。
    fn set_locked(&self, st: &mut StepState, locked: bool) -> Result<()> {
        if st.locked == locked {
            return Ok(());
        }

        st.locked = locked;
        st.toasts.set_locked(locked);
        if locked {
            self.apply_locked_floor(st);
        } else {
            st.update_eval_requested = true;
            self.full_refresh(st)?;
        }
        Ok(())
    }

    /// 已經排好的目標也套用鎖定下限：離上一次送出（沒送過就是現在）不到 `LOCKED_MIN_INTERVAL` 的往後延。
    /// 重跑確認的 E6 不套用（第二階段 spec §6.2：最多 5 分鐘、額度可以忽略）。
    fn apply_locked_floor(&self, st: &mut StepState) {
        let now = self.time.timestamp();
        for target in st.scheduler.scheduled() {
            if target.kind == TargetKind::OfflineProbe || st.is_rerun_confirmation(&target) {
                continue;
            }
            let (Some(due), Some(priority)) = (st.scheduler.time_until_due(&target), st.scheduler.priority_of(&target))
            else {
                continue;
            };

            let since = st.last_sent.get(&target).map_or(TimeSpan::ZERO, |sent| self.time.elapsed_between(*sent, now));
            let floor = tuning::LOCKED_MIN_INTERVAL - since;
            if floor > due {
                st.scheduler.schedule(target, floor, priority);
            }
        }
    }

    /// 「自動更新」下拉（spec §6.2、§10.3）：暫停時不排任何週期性輪詢；恢復時全量刷新並排回週期性目標。
    fn apply_refresh_mode(&self, st: &mut StepState, mode: RefreshMode) -> Result<()> {
        if mode == st.refresh_mode {
            return Ok(());
        }

        let was_paused = st.refresh_mode == RefreshMode::Paused;
        st.refresh_mode = mode;

        if mode == RefreshMode::Paused {
            // 進行到一半的完整重抓也放棄（不完整的一輪本來就不算數），恢復時重新排。
            // 操作後追蹤的 E6 不是週期性輪詢，照常追到結束（第二階段 spec §6.2）。
            for target in st.scheduler.scheduled() {
                if target.kind != TargetKind::OfflineProbe && !st.is_post_action_target(&target) {
                    st.scheduler.remove(&target);
                }
            }
            st.round = None;
            return Ok(());
        }

        if was_paused {
            self.full_refresh(st)?;
            self.ensure_periodic_targets(st)?;
            return Ok(());
        }

        // 固定秒數只影響探測與 runs：依新的間隔、從上一次送出起算重排。
        // 等錯誤重試的 E4 與探測照原本的重試間隔（PERMISSION_RETRY_INTERVAL／NOT_FOUND_RETRY_INTERVAL 不跟著刷新模式，spec §6.1），不提前；
        // 正在 5xx 等錯誤退避中的不短於退避後的間隔，退避等級也不重設（spec §6.4）。
        for target in st.scheduler.scheduled() {
            if !matches!(target.kind, TargetKind::Probe | TargetKind::Runs) || st.is_held(&target) {
                continue;
            }
            let Some(sent) = st.last_sent.get(&target).copied() else {
                continue;
            };
            let Some(interval) = self.normal_interval(st, &target)? else {
                continue;
            };
            if self.reschedule_backoff(st, &target, interval)? {
                continue;
            }

            let remaining = interval - self.time.elapsed_since(sent);
            self.schedule(st, &target, remaining.max(TimeSpan::ZERO))?;
        }
        Ok(())
    }

    /// 排在後面的指令裡最後一份設定。C# 版和 App 共用同一個設定物件：引擎還沒處理就又存了一次時，每個指令看到的都是最後的值，
    /// 改掉又改回等於沒有改。這裡的指令各帶一份複本，所以先看後面有沒有更新的。
    fn last_queued_settings(&self) -> Option<Box<AppSettings>> {
        self.shared.commands.lock().iter().rev().find_map(|command| match command {
            EngineCommand::SettingsChanged(settings) => Some(settings.clone()),
            _ => None,
        })
    }

    async fn apply_settings(&self, st: &mut StepState, settings: &AppSettings, cancel: &Cancel) -> Result<()> {
        let old = self.settings();
        let updated = EngineSettings::from(settings);
        *self.shared.settings.lock() = updated;

        if old.language != updated.language {
            // 換語言：記住的橫幅與問題標示用新的語言重建；這一步結尾發布的快照、之後的提示與操作結果都是新的語言。
            self.apply_language(st)?;
        }

        if old.include_forks != updated.include_forks
            || old.include_collaborator_repos != updated.include_collaborator_repos
        {
            // 設定「包含協作／fork」改變：完整重抓（spec §5.3），並以操作時間為界線重新分類（spec §9.3）。
            let changed_at = self.time.utc_now();
            self.request_repo_list(st);

            // 進行中的那一輪開始時還沒打開：同一輪接著抓清單 B（同 request_collaborator_list_once），否則它抓完就算抓過，清單 B 還沒抓。
            if updated.include_collaborator_repos
                && let Some(round) = st.round.as_mut().filter(|round| !round.on_collaborator_list)
            {
                round.include_collaborators = true;
            }

            let repo_ids: Vec<_> = st.repos.keys().copied().collect();
            for repo_id in repo_ids {
                self.reclassify(st, repo_id, ClassifyCause::User, Some(changed_at))?;
            }

            // 剛打開「包含協作 repo」：之後才從清單 B 第一次看到的協作 repo 也以這個時間為界線（apply_listed_repo）。
            if updated.include_collaborator_repos && !old.include_collaborator_repos {
                st.collaborator_list_baseline.get_or_insert(changed_at);
            } else if !updated.include_collaborator_repos {
                st.collaborator_list_baseline = None;
            }

            if self.needs_collaborator_list(st) {
                self.ensure_probe_b(st);
            } else {
                st.scheduler.remove(&PROBE_B_TARGET);
            }
        }

        if old.refresh_mode != updated.refresh_mode {
            self.apply_refresh_mode(st, updated.refresh_mode)?;
        }

        if old.auth_mode != updated.auth_mode || old.ignore_gh_token_env != updated.ignore_gh_token_env {
            // token 的來源變了：和「重新檢查」一樣，重新取得 token 並用 E1 驗證一次。
            self.recheck_auth_now(st, cancel).await?;
        }
        Ok(())
    }

    /// 「完成時通知我」只標記本地還沒完成（未完成或等待）的 run：已經完成的不會再有完成觀察，
    /// 標記永遠不會自動取消（spec §9.1 N3）。例如畫面還是舊快照時，引擎已經先處理了完成。
    pub(super) fn can_watch(&self, st: &mut StepState, run_id: i64) -> Result<bool> {
        let repos: Vec<_> = st.repos.values().cloned().collect();
        for repo in repos {
            let data = self.data(st, &repo)?;
            if let Some(run) = data.runs().iter().find(|run| run.id == run_id) {
                return Ok(!category_of(run.status.as_deref(), run.conclusion.as_deref()).is_completed());
            }
        }
        Ok(false)
    }

    pub(super) fn set_watched(&self, st: &mut StepState, run_id: i64, watched: bool) -> Result<()> {
        self.cache.set_watched(run_id, watched)?;
        if watched {
            st.watched.insert(run_id);
        } else {
            st.watched.remove(&run_id);
        }

        // 標記改變 E6 的間隔：被標記的 run 用所屬 repo 的間隔（spec §6.1）。等權限重試的 E6 照重試間隔，不提前；
        // 正在 5xx 等錯誤退避中的不短於退避後的間隔，退避等級也不重設（spec §6.4）。
        let repos: Vec<_> = st.repos.values().cloned().collect();
        for repo in repos {
            if !st.is_monitored(repo.id) || !self.data(st, &repo)?.runs().iter().any(|run| run.id == run_id) {
                continue;
            }

            let target = PollTarget::item(TargetKind::RunDetail, repo.id, run_id);
            if st.scheduler.contains(&target)
                && !st.is_held(&target)
                && let Some(interval) = self.run_detail_interval(st, &repo, run_id)?
                && !self.reschedule_backoff(st, &target, interval)?
            {
                self.schedule(st, &target, interval)?;
            }

            self.ensure_run_details(st, &repo)?;
        }
        Ok(())
    }

    /// 「重新檢查」：立即重新取得 token，不論有沒有變都用 E1 驗證一次（spec §13.2 第 3 點）。
    ///
    /// 已經是 Ok、token 也沒變時，這個 E1 是手動按才送的單一請求：不擋其他輪詢，非 401 的失敗也不連續重試（`recheck_account`）。
    /// 其他情況（未登入、換到還沒驗證的新 token）照舊：E1 驗證成功之前不輪詢。其中未登入時拿回的仍是被拒的那一把 token，
    /// 這個 E1 同樣只送一次，非 401 的失敗不退避重送（`on_verify_failed`）；換到的新 token 則驗證到成功為止（handoff Task 10）。
    async fn recheck_auth_now(&self, st: &mut StepState, cancel: &Cancel) -> Result<()> {
        let verified = self.auth.status() == AuthStatus::Ok && !st.needs_verify;
        let verified_token = if verified { self.auth.token() } else { None };
        let verifying_new_token = st.needs_verify && !st.verify_once;
        let changed = self.recheck_token(st, cancel).await?;
        let Some(token) = self.auth.token() else {
            // 拿不到任何 token（gh 已登出、改成 PAT 但還沒貼上）：原本在等的驗證由 send_next 放棄（abandon_verify）。
            return Ok(());
        };

        if self.auth.status() == AuthStatus::Ok && verified_token.as_ref() == Some(&token) {
            st.recheck_pending = true;
            return Ok(());
        }

        // 未登入、token 沒變，而且不是正在驗證換到的新 token：拿回的就是被拒的那一把。
        st.needs_verify = true;
        st.verify_once = !changed && self.auth.status() == AuthStatus::Unauthorized && !verifying_new_token;
        st.verify_at = None;
        st.recheck_pending = false;
        Ok(())
    }

    /// 沒有 token 時不再等驗證：沒有東西可以驗證，未登入期間也不送任何請求（spec §13.2 第 2 點），否則等退避的 E1 會不帶憑證送出。
    /// 恢復交給定期重新檢查（gh 模式）、設定與「重新檢查」按鈕。
    pub(super) fn abandon_verify(&self, st: &mut StepState) {
        st.needs_verify = false;
        st.verify_once = false;
        st.verify_at = None;
        st.recheck_pending = false;
        st.last_auth_recheck_at = self.time.timestamp();
    }

    /// 未登入期間（gh 模式）每 `AUTH_RECHECK_INTERVAL` 在本機重新取得 token，不打 API；值改變才用 E1 驗證（spec §13.2）。
    pub(super) async fn maintain_auth(&self, st: &mut StepState, cancel: &Cancel) -> Result<()> {
        if self.auth.status() != AuthStatus::Unauthorized
            || st.needs_verify
            || self.settings().auth_mode != AuthMode::GhCli
            || self.time.elapsed_since(st.last_auth_recheck_at) < tuning::AUTH_RECHECK_INTERVAL
        {
            return Ok(());
        }

        if self.recheck_token(st, cancel).await? {
            st.needs_verify = true;
            st.verify_at = None;
        }
        Ok(())
    }

    /// token 改變時回 `true`。
    async fn recheck_token(&self, st: &mut StepState, cancel: &Cancel) -> Result<bool> {
        st.last_auth_recheck_at = self.time.timestamp();
        match attempt_async(self.auth.recheck(cancel)).await {
            Err(error) if !is_stopping(&error, cancel) => {
                self.report_unexpected("重新取得 token", &error);
                Ok(false)
            }
            result => result,
        }
    }

    fn ensure_probe_b(&self, st: &mut StepState) {
        if !st.scheduler.contains(&PROBE_B_TARGET) && st.current != Some(PROBE_B_TARGET) {
            st.scheduler.schedule_now(PROBE_B_TARGET, RequestPriority::Probe);
        }
    }
}

/// 排成現在到期，並記進全量刷新的這一批。
fn schedule_now(st: &mut StepState, scheduled: &mut Vec<PollTarget>, target: PollTarget, priority: RequestPriority) {
    st.scheduler.schedule_now(target.clone(), priority);
    scheduled.push(target);
}
