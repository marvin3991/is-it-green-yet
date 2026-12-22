//! 每種輪詢目標的處理：呼叫哪個端點、成功後寫哪些資料表、重新評估與重排哪些目標（MonitorEngine.Targets.cs）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use indexmap::IndexMap;
use indexmap::map::Entry;

use super::MonitorEngine;
use super::requests::with_poll_interval;
use super::state::repo_cache_prefixes;
use crate::auth::AuthStatus;
use crate::cancel::Cancel;
use crate::data::{RepoPermissionsUpdate, RepoState};
use crate::discovery::{self, SkipReason};
use crate::engine::state::{
    COLLABORATOR_LIST_ITEM, ClassifyCause, LanguageText, OFFLINE_PROBE_TARGET, Outcome, PendingCompletion,
    REPO_LIST_TARGET, RepoData, RepoListRound, StepState, Token,
};
use crate::engine::{PollTarget, TargetKind, engine_text};
use crate::error::attempt;
use crate::github::{ApiOutcome, GitHubApi, HttpCacheEntry, RepoPage};
use crate::localization::AppLanguage;
use crate::models::{
    AccountInfo, DisplayState, RefreshMode, RepoCategory, RepoInfo, RunAttemptRecord, RunCategory, RunInfo, RunState,
    WorkflowInfo,
};
use crate::notifications::notification_queue::file_name;
use crate::notifications::{CompletionObservation, NotificationOptions, NotificationPlanner};
use crate::polling::{self, RequestPriority};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tracking::{
    KeyEvaluation, classify, completed_duration, evaluate, is_pull_request_event, map_run_in,
    pull_request_seed_candidates, unknown_workflow_ids,
};
use crate::{Result, is_blank, tuning};

/// 離線探測每次失敗間隔加倍（spec §6.4「從 30 秒起倍增到 300 秒」）。
const OFFLINE_PROBE_BACKOFF_FACTOR: f64 = 2.0;

/// 還不知道自己的 user id 時（不會發生：完整重抓一定在 E1 之後）用這個值，不會等於任何 owner.id。
const UNKNOWN_USER_ID: i64 = 0;

/// 第 1 次執行的 run_attempt：只有它的成功存 ETA 樣本（第二階段 spec §8.2）。
const FIRST_ATTEMPT: i32 = 1;

impl MonitorEngine {
    pub(super) async fn process_target(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        match target.kind {
            TargetKind::Probe => self.process_probe(st, target, cancel).await,
            TargetKind::RepoList => self.process_repo_list(st, cancel).await,
            TargetKind::Workflows | TargetKind::StaleCheck => self.process_workflows(st, target, cancel).await,
            TargetKind::Runs => self.process_runs(st, target, cancel).await,
            TargetKind::RunDetail => self.process_run_detail(st, target, cancel).await,
            TargetKind::PullRequests => self.process_pull_requests(st, target, cancel).await,
            TargetKind::DefaultBranchSeed => self.process_default_branch_seed(st, target, cancel).await,
            TargetKind::PullRequestSeed => self.process_pull_request_seed(st, target, cancel).await,
            TargetKind::OfflineProbe => self.process_offline_probe(st, cancel).await,
        }
    }

    /// repo 已經被移除（例如連續兩輪不見）時是 `None`，它殘留的目標直接丟掉。
    fn try_get_repo(&self, st: &StepState, target: &PollTarget) -> Option<Arc<RepoInfo>> {
        st.repos.get(&target.repo_id?).cloned()
    }

    // ── E1、E10 ───────────────────────────────────────────────────

    /// E1：取得 token 後、重新檢查時、換 token 時驗證一次（spec §4.2 E1、§13.2）。
    pub(super) async fn verify_account(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        let (result, requests) =
            self.call(st, async |token: Token| self.api.get_user(token.as_deref(), cancel).await, None, cancel).await?;
        match result.outcome {
            // try_mark_verified 有副作用：只在 200 時呼叫一次。
            ApiOutcome::Ok if self.try_mark_verified(&st.last_call_sent) => {
                self.on_account_verified(st, content(result.value))?;
            }

            // 送出之後使用者操作用同一把 token 收到 401（因此可能換了 token）：這次成功不算驗證了目前的 token（spec §13.2）。
            // 進入未登入時同下面的 401；換到還沒驗證的新 token 時下一步再用它驗證。別的 token 的 401 不會走到這裡（try_mark_verified）。
            ApiOutcome::Ok => {
                if self.auth.status() == AuthStatus::Unauthorized {
                    self.stop_verifying_rejected(st);
                } else {
                    st.verify_at = None;
                }
            }

            // 401 流程已經走完；仍是未登入時改由定期重新檢查恢復。
            ApiOutcome::Unauthorized => {
                if self.auth.status() == AuthStatus::Unauthorized {
                    self.stop_verifying_rejected(st);
                }
            }

            // 暫停或停止由 observe 處理；驗證留到恢復後。
            ApiOutcome::RateLimited | ApiOutcome::VersionError => {}

            _ => self.on_verify_failed(st),
        }

        Ok(requests)
    }

    /// 等驗證的 token 已經被拒、進入未登入：不再等驗證，改由定期重新檢查恢復（spec §13.2 第 3 點）。
    fn stop_verifying_rejected(&self, st: &mut StepState) {
        st.needs_verify = false;
        st.verify_once = false;
        st.last_auth_recheck_at = self.time.timestamp();
    }

    /// E1 遇到 401 以外的失敗（連線失敗、伺服器錯誤、處理時失敗）。
    ///
    /// 未登入時「重新檢查」拿回的仍是被拒的那一把 token：這次 E1 是手動按才送的單一請求（spec §13.2 第 3 點），
    /// 不退避重送，回到定期重新檢查（值改變才再用 E1 驗證）。其他情況（啟動時、換到的新 token）記住「還沒驗證」，
    /// 退避後再送，網路恢復時立即再送（handoff Task 10）。
    pub(super) fn on_verify_failed(&self, st: &mut StepState) {
        if st.verify_once {
            st.verify_once = false;
            st.needs_verify = false;
            st.verify_at = None;
            st.last_auth_recheck_at = self.time.timestamp();
            return;
        }

        let k = self.stretch(st);
        st.verify_delay = polling::error_backoff(tuning::OFFLINE_PROBE_INITIAL, st.verify_delay, k);
        st.verify_at = Some(self.future_timestamp(st.verify_delay));
    }

    /// 驗證的狀態先改好再寫 DB：帳號寫不進 DB（例如磁碟滿、唯讀）時留在記憶體、照常開始輪詢，只寫 error.log，
    /// 不會因為還在等驗證而一直重送 E1（spec §15）。DB 損毀時由 `report_unexpected` 記下，步驟結尾改名重建時帳號會寫回新 DB。
    pub(super) fn on_account_verified(&self, st: &mut StepState, account: AccountInfo) -> Result<()> {
        st.update_eval_requested = true;

        // 這次執行中改用另一個帳號（設定換成另一把 PAT、gh 換了登入帳號）：之後第一次看到的 repo 是因為你的操作才看得到，
        // 界線是驗證的時間（spec §9.3「改設定」），到下一輪完整重抓結束為止。進行到一半的完整重抓混了舊帳號的分頁，放棄重來。
        // 這次執行第一次驗證不算：那時看到的 repo 屬於「第一次完整重抓就看到」，界線是程式啟動時間。
        let previous_user = self.shared.account.lock().as_ref().map(|previous| previous.user_id);
        if st.schedule_seeded && previous_user.is_some_and(|previous| previous != account.user_id) {
            st.account_switch_baseline = Some(self.time.utc_now());
            st.round = None;
        }

        let account = Arc::new(account);
        *self.shared.account.lock() = Some(Arc::clone(&account));
        st.needs_verify = false;
        st.verify_once = false;
        st.recheck_pending = false;
        st.verify_at = None;
        st.verify_delay = TimeSpan::ZERO;

        // 換到另一個帳號：舊帳號讀到的 push 不適用（第二階段 spec §4.1），改讀新帳號存過的值。
        let permissions_user = self.shared.push_permissions.lock().as_ref().map(|permissions| permissions.user_id);
        if permissions_user != Some(account.user_id) {
            self.reload_push_permissions(account.user_id);
        }

        if let Err(error) = attempt(|| self.cache.save_account(&account)) {
            self.report_unexpected("寫入帳號", &error);
        }

        if !st.schedule_seeded {
            // 啟動時一次 E10（spec §4.2 E10），之後開始輪詢。
            st.startup_rate_limit_pending = true;
            self.seed_initial_schedule(st)
        } else {
            // 從未登入恢復：照「恢復輪詢」做一次全量刷新。
            self.full_refresh(st)?;
            self.ensure_periodic_targets(st)
        }
    }

    /// 已登入、token 沒變時「重新檢查」的 E1（spec §13.2 第 3 點）：手動按才送的單一請求，不擋其他輪詢。
    /// 401 照 §13.2 處理（`call`）；限流時等暫停結束再送這一次；其他失敗不自動重送（spec §6.4 只影響這個請求）。
    pub(super) async fn recheck_account(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        let (result, requests) =
            self.call(st, async |token: Token| self.api.get_user(token.as_deref(), cancel).await, None, cancel).await?;
        match result.outcome {
            // 送出之後使用者操作收到 401 時不算數（同 verify_account），狀態由那次 401 的流程決定。
            ApiOutcome::Ok if self.try_mark_verified(&st.last_call_sent) => {
                let account = Arc::new(content(result.value));
                *self.shared.account.lock() = Some(Arc::clone(&account));
                self.cache.save_account(&account)?;
            }

            // 進入未登入之後改由定期重新檢查恢復（同 verify_account）。
            ApiOutcome::Unauthorized if self.auth.status() == AuthStatus::Unauthorized => {
                st.last_auth_recheck_at = self.time.timestamp();
            }

            ApiOutcome::RateLimited => st.recheck_pending = true,

            _ => {}
        }

        Ok(requests)
    }

    pub(super) async fn startup_rate_limit(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        let (result, requests) = self
            .call(st, async |token: Token| self.api.get_rate_limit(token.as_deref(), cancel).await, None, cancel)
            .await?;
        if result.outcome == ApiOutcome::Ok {
            self.record_rate_limit(st, result.value.as_ref());
        }

        Ok(requests)
    }

    /// 離線時的 E10 探測：有任何回應就恢復（`observe` 會全量刷新），連線仍失敗就倍增間隔。
    async fn process_offline_probe(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        let (result, requests) = self
            .call(st, async |token: Token| self.api.get_rate_limit(token.as_deref(), cancel).await, None, cancel)
            .await?;
        if result.outcome == ApiOutcome::NetworkError {
            let doubled = st.offline_probe_delay * OFFLINE_PROBE_BACKOFF_FACTOR;
            st.offline_probe_delay = doubled.min(tuning::OFFLINE_PROBE_MAX);
            st.scheduler.schedule(OFFLINE_PROBE_TARGET, st.offline_probe_delay, RequestPriority::Probe);
        } else if result.outcome == ApiOutcome::Ok {
            self.record_rate_limit(st, result.value.as_ref());
        }

        Ok(requests)
    }

    // ── E2 ────────────────────────────────────────────────────────

    /// push 探測（探測 A；需要時另有探測 B）：pushed_at 變動的 repo 立即輪詢（spec §5.3）。
    async fn process_probe(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        let collaborator = target.item_id == Some(COLLABORATOR_LIST_ITEM);
        if collaborator && !self.needs_collaborator_list(st) {
            return Ok(0);
        }

        let url = GitHubApi::repo_list_url(collaborator, true);
        let (result, requests) = self
            .call(st, async |token: Token| self.api.get_repo_page(token.as_deref(), &url, cancel).await, None, cancel)
            .await?;
        match result.outcome {
            ApiOutcome::Ok => self.apply_probe_page(st, content(result.value), collaborator, result.cache_entry)?,
            ApiOutcome::NotModified => {}
            _ => {
                self.handle_failure(st, target, &Outcome::from(&result))?;
                return Ok(requests);
            }
        }

        st.target_retries.remove(target);
        let interval = with_poll_interval(self.normal_interval(st, target)?, result.poll_interval);
        self.reschedule(st, target, interval)?;
        Ok(requests)
    }

    /// 探測只看第 1 頁：新的 repo id 立即分類、pushed_at 變動的重新分類並立即輪詢、名稱變了當成改名。
    /// 不在這一頁的 repo 不算消失（spec §5.4，消失只看完整重抓）。
    fn apply_probe_page(
        &self,
        st: &mut StepState,
        page: RepoPage,
        collaborator: bool,
        cache_entry: Option<HttpCacheEntry>,
    ) -> Result<()> {
        let me = my_user_id(self);
        let repos: Vec<RepoInfo> = page
            .repos
            .into_iter()
            .map(|repo| RepoInfo { category: self.category_for(st, &repo, collaborator, me), ..repo })
            .collect();
        let permissions = self.permissions_update(page.can_push);
        self.cache.upsert_repos(&repos, cache_entry.as_slice(), permissions.as_ref())?;
        self.remember_push_permissions(permissions.as_ref());

        for repo in repos {
            self.apply_listed_repo(st, repo)?;
        }

        self.publish_repo_lookup(st);
        Ok(())
    }

    /// repo 清單回應的 permissions.push，交給 `upsert_repos` 和 repo、ETag 同一個交易寫入（第二階段 spec §4.1）。
    /// 還不知道帳號時不寫：權限的鍵是 (repo_id, user_id)。
    fn permissions_update(&self, can_push: HashMap<i64, Option<bool>>) -> Option<RepoPermissionsUpdate> {
        my_user_id(self).map(|user_id| RepoPermissionsUpdate { user_id, can_push })
    }

    /// 清單 A 依 owner.id 分自己的／組織的；清單 B 已知是清單 A 的維持原類別，其他是協作（spec §5.1）。
    fn category_for(&self, st: &StepState, repo: &RepoInfo, collaborator: bool, me: Option<i64>) -> RepoCategory {
        if !collaborator {
            return if me == Some(repo.owner_id) { RepoCategory::Own } else { RepoCategory::Organization };
        }

        // 已知是協作的，沿用原類別也一樣是協作。
        st.repos.get(&repo.id).map_or(RepoCategory::Collaborator, |known| known.category)
    }

    /// 清單或探測裡看到的一個 repo（已寫入 DB）：新增、改名、push、其他欄位變動。
    fn apply_listed_repo(&self, st: &mut StepState, repo: RepoInfo) -> Result<()> {
        let repo = Arc::new(repo);
        let Some(old) = st.repos.insert(repo.id, Arc::clone(&repo)) else {
            // 執行中第一次出現的 repo：時間界線是程式啟動時間（spec §9.3）。剛打開「包含協作 repo」之後才抓到的協作 repo、
            // 剛換了帳號之後才看到的 repo 原本就存在，是因為你的操作才開始監看，界線是操作的時間（同表「因為你的操作才開始監看」）。
            return match self.operation_baseline_for(st, &repo) {
                Some(changed_at) => self.reclassify(st, repo.id, ClassifyCause::User, Some(changed_at)),
                None => self.reclassify(st, repo.id, ClassifyCause::Discovery, None),
            };
        };

        if old.full_name != repo.full_name {
            self.handle_rename(st, repo.id, &old.full_name)?;
        }

        let switched_at = self.account_switch_for(st, &old, &repo);
        if old.pushed_at != repo.pushed_at {
            self.on_pushed(st, repo.id, switched_at)
        } else if switched_at.is_some() {
            self.reclassify(st, repo.id, ClassifyCause::User, switched_at)
        } else if old != repo {
            // 整份內容的比較，category 也算。
            self.reclassify(st, repo.id, ClassifyCause::Discovery, None)
        } else {
            Ok(())
        }
    }

    /// 換了帳號之後類別變了（例如原本略過的協作 repo 變成自己的）：轉成監看是因為你的操作，回傳換帳號的時間當界線（spec §9.3「改設定」）。
    /// 類別只影響第 5 條（協作 repo），所以只算原本因為第 5 條略過的 repo；略過期間有 push（pushed_at 也變了）也一樣，
    /// 協作 repo 的略過不會因為 push 解除。其他略過原因（例如 push 解除的第 6 條）照原本的原因決定界線。
    ///
    /// 要在重新分類之前呼叫：看的是 `classes` 裡原本的分類。
    fn account_switch_for(&self, st: &StepState, old: &RepoInfo, repo: &RepoInfo) -> Option<DateTimeOffset> {
        let switched_at = st.account_switch_baseline?;
        let previous = st.classes.get(&repo.id)?;
        (old.category != repo.category && previous.reason == SkipReason::Collaborator).then_some(switched_at)
    }

    /// 執行中第一次出現的 repo 是因為你的哪個操作才看得到：打開「包含協作 repo」（協作 repo）、換了帳號；
    /// 執行中重建資料庫之後重新看到的 repo 沿用重建前的界線（`recovery_baselines`）。有多個時取最晚的。
    fn operation_baseline_for(&self, st: &StepState, repo: &RepoInfo) -> Option<DateTimeOffset> {
        let collaborator =
            if repo.category == RepoCategory::Collaborator { st.collaborator_list_baseline } else { None };
        let rebuilt = st.recovery_baselines.get(&repo.id).copied();
        // None 比任何時間都小，所以就是有值的裡面最晚的。
        collaborator.max(st.account_switch_baseline).max(rebuilt)
    }

    /// pushed_at 變動（spec §5.3）：重新分類；監看中的 repo 立即排 E4，並排入 E3 與 E7。
    /// 被第 7、8 條略過的 repo（沒有 workflow、workflow 都已停用）也立即重查 E3：新推上的 workflow 不必等每小時一次的重查。
    ///
    /// `switched_at`：同時因為換帳號而轉換（[`Self::account_switch_for`]）時是換帳號的時間：以你的操作重新分類、界線是那個時間
    /// （spec §9.3「改設定」），不是這次 push 的 pushed_at；push 該立即重查的目標照排。
    fn on_pushed(&self, st: &mut StepState, repo_id: i64, switched_at: Option<DateTimeOffset>) -> Result<()> {
        let was_monitored = st.is_monitored(repo_id);
        if switched_at.is_some() {
            self.reclassify(st, repo_id, ClassifyCause::User, switched_at)?;
        } else {
            self.reclassify(st, repo_id, ClassifyCause::Push, None)?;
        }

        let monitored = st.is_monitored(repo_id);

        if self.is_workflow_candidate(st, repo_id) && !st.is_held_kind(repo_id, TargetKind::Workflows) {
            st.scheduler.schedule_now(PollTarget::repo(TargetKind::Workflows, repo_id), RequestPriority::Maintenance);
            if !monitored && switched_at.is_none() {
                // 這次 E3 讓它轉成監看時，是因為這次 push（界線是 pushed_at，spec §9.3）。
                // 因為換帳號才轉換的，重新分類時已經記下換帳號的時間當界線（reclassify），E3 之後沿用。
                st.push_triggered_workflows.insert(repo_id);
            }
        }

        if !was_monitored || !monitored {
            // 從略過轉成監看時，reclassify 已經排好 E3 與 E4。
            return Ok(());
        }

        if st.state_of(repo_id).workflows_total.is_some() && !st.is_held_kind(repo_id, TargetKind::Runs) {
            st.scheduler.schedule_now(PollTarget::repo(TargetKind::Runs, repo_id), RequestPriority::PushedRepo);
        }

        if !st.pr_stopped.contains(&repo_id) && !st.is_held_kind(repo_id, TargetKind::PullRequests) {
            st.scheduler
                .schedule_now(PollTarget::repo(TargetKind::PullRequests, repo_id), RequestPriority::PullRequests);
        }

        Ok(())
    }

    /// 完整重抓的一頁（spec §5.3）：只跟 Link 的 next，304 時用存下的 next 與項目 id（spec §4.1 分頁）。
    async fn process_repo_list(&self, st: &mut StepState, cancel: &Cancel) -> Result<i32> {
        if st.round.is_none() {
            st.round = Some(self.start_round(st));
        }
        // 等回應的期間這一輪仍留在 st.round：request_repo_list 會看它。
        let url = st.round.as_ref().map(|round| round.current_url.clone()).unwrap_or_default();
        let (result, requests) = self
            .call(st, async |token: Token| self.api.get_repo_page(token.as_deref(), &url, cancel).await, None, cancel)
            .await?;
        // 拿出來改，接著抓下一頁時再放回去；中途失敗時不放回去，同 reschedule_after_unexpected 的放棄這一輪。
        let mut round = st.round.take().expect("等回應的期間沒有人會清掉這一輪");
        let list = if round.on_collaborator_list { &mut round.list_b } else { &mut round.list_a };
        let mut next = None;

        match result.outcome {
            ApiOutcome::Ok => {
                let page = content(result.value);
                list.extend(page.repos);
                round.add_can_push(&page.can_push);
                if let Some(entry) = result.cache_entry {
                    next.clone_from(&entry.next_url);
                    round.entries.push(entry);
                }
            }

            ApiOutcome::NotModified => {
                let known: Option<Vec<RepoInfo>> =
                    result.cache_entry.as_ref().and_then(|entry| entry.item_ids.as_ref()).and_then(|ids| {
                        ids.iter().map(|id| st.repos.get(id).map(|repo| RepoInfo::clone(repo))).collect()
                    });
                if let Some(known) = known {
                    list.extend(known);
                    next = result.cache_entry.and_then(|entry| entry.next_url);
                } else {
                    // 304 卻對不上本地資料：這一輪不算完整，下次改送不帶 ETag 的請求重抓。
                    round.complete = false;
                    if let Some(stale) = result.cache_entry {
                        self.cache.put_cache(&HttpCacheEntry { etag: None, ..stale })?;
                    }
                }
            }

            _ => {
                // 分頁中途失敗：這一輪不算數（spec §5.4），已抓到的分頁照常寫入。
                round.complete = false;
                self.finish_round(st, round)?;
                self.handle_failure(st, &REPO_LIST_TARGET, &Outcome::from(&result))?;
                return Ok(requests);
            }
        }

        if round.complete
            && let Some(next) = next
            && round.visited.insert(next.clone())
        {
            round.current_url = next;
            st.round = Some(round);
            st.scheduler.schedule_now(REPO_LIST_TARGET, RequestPriority::Maintenance);
            return Ok(requests);
        }

        if round.complete && !round.on_collaborator_list && round.include_collaborators {
            round.on_collaborator_list = true;
            round.fetched_collaborators = true;
            round.current_url = GitHubApi::repo_list_url(true, false);
            round.visited.insert(round.current_url.clone());
            st.round = Some(round);
            st.scheduler.schedule_now(REPO_LIST_TARGET, RequestPriority::Maintenance);
            return Ok(requests);
        }

        self.finish_round(st, round)?;
        let interval = with_poll_interval(self.normal_interval(st, &REPO_LIST_TARGET)?, result.poll_interval);
        self.reschedule(st, &REPO_LIST_TARGET, interval)?;
        Ok(requests)
    }

    fn start_round(&self, st: &StepState) -> RepoListRound {
        RepoListRound::new(
            self.needs_collaborator_list(st) || st.collaborator_list_once,
            GitHubApi::repo_list_url(false, false),
        )
    }

    /// 一輪結束：寫入（資料與 ETag 同一個交易）、改名、消失（連續兩輪才移除）、新 repo、重新分類（spec §5.2、§5.4）。
    fn finish_round(&self, st: &mut StepState, round: RepoListRound) -> Result<()> {
        st.round = None;
        let list_b = round.fetched_collaborators.then_some(round.list_b.as_slice());
        let merged = discovery::merge(my_user_id(self).unwrap_or(UNKNOWN_USER_ID), &round.list_a, list_b);

        // 沒抓清單 B 的那一輪，協作 repo 不參與「消失」的判斷（handoff Task 11）。
        let known: Vec<RepoInfo> = st
            .repos
            .values()
            .filter(|repo| list_b.is_some() || repo.category != RepoCategory::Collaborator)
            .map(|repo| RepoInfo::clone(repo))
            .collect();
        let previous_missing: HashMap<i64, i32> = st
            .states
            .values()
            .filter(|state| state.missing_rounds > 0)
            .map(|state| (state.repo_id, state.missing_rounds))
            .collect();
        let evaluation = discovery::evaluate_listing(&known, &merged, round.complete, &previous_missing);

        if !merged.is_empty() || !round.entries.is_empty() {
            let permissions = self.permissions_update(round.can_push);
            self.cache.upsert_repos(&merged, &round.entries, permissions.as_ref())?;
            self.remember_push_permissions(permissions.as_ref());
        }

        let listed: HashSet<i64> = merged.iter().map(|repo| repo.id).collect();
        for repo in merged {
            self.apply_listed_repo(st, repo)?;
        }

        for repo in known {
            let missing = evaluation.missing_rounds.get(&repo.id).copied().unwrap_or_default();
            if st.states.contains_key(&repo.id) || missing > 0 {
                self.save_state(st, RepoState { missing_rounds: missing, ..st.state_of(repo.id) })?;
            }
        }

        for id in evaluation.remove_ids {
            self.remove_repo(st, id)?;
        }

        // 抓完一輪完整的清單 B：之後才第一次出現的協作 repo 是新的 repo id，界線回到程式啟動時間（spec §9.3）。
        if round.fetched_collaborators && round.complete {
            st.collaborator_list_baseline = None;
            st.collaborator_list_once = false;
        }

        // 換帳號之後抓完一輪完整清單（換帳號時放棄了進行中的那一輪，所以這一輪一定是換了之後才開始的）：同上。
        // 重建資料庫時也放棄了進行中的那一輪：重建前就有的 repo 這一輪都重新看過了。
        if round.complete {
            st.account_switch_baseline = None;
            st.recovery_baselines.clear();
            st.repo_list_fetched = true;
            st.target_retries.remove(&REPO_LIST_TARGET);
            self.forget_reruns_of_unknown_repos(st);
        }

        self.resolve_pending_404(st, &listed)?;

        // 每次完整重抓後都重新分類（spec §5.2）。
        let ids: Vec<i64> = st.repos.keys().copied().collect();
        for id in ids {
            self.reclassify(st, id, ClassifyCause::Discovery, None)?;
        }

        self.publish_repo_lookup(st);
        Ok(())
    }

    /// 完整重抓後仍在、名稱沒變，E4／E3 卻回 404：標示可能沒有 Actions 權限，改成每 `NOT_FOUND_RETRY_INTERVAL` 重試（spec §5.4）。
    /// 改名的已經在 [`Self::handle_rename`] 用新名稱重送。`listed` 是這一輪清單裡看到的 repo id（改名的已經以新名稱合併進來）。
    ///
    /// 「仍在」要這一輪真的看到這個 id。沒看到時（可能被刪除，要連續兩輪不見才算；或分頁中途失敗、還不知道在不在）
    /// 不寫權限提示，只照 `NOT_FOUND_RETRY_INTERVAL` 重試：下一次仍 404 時會再排一次完整重抓確認，不會每一步都重送。
    /// 重試由接著的重新分類（`ensure_repo_targets` → `ensure_retry`）從 404 那次送出起算排入；
    /// 這段期間被靜音、略過或暫停的 repo 不會排，恢復時再照同一個規則排回去。
    fn resolve_pending_404(&self, st: &mut StepState, listed: &HashSet<i64>) -> Result<()> {
        let pending: Vec<(i64, TargetKind)> = st.pending_404.iter().copied().collect();
        for (repo_id, kind) in pending {
            st.pending_404.shift_remove(&(repo_id, kind));
            if !st.repos.contains_key(&repo_id) {
                continue;
            }

            let note = listed.contains(&repo_id).then(|| note_text(engine_text::actions_not_found));
            self.set_problem(st, repo_id, kind, note, tuning::NOT_FOUND_RETRY_INTERVAL)?;
        }

        Ok(())
    }

    /// 收到 repo 請求的 301 或 404：排入一次完整重抓（spec §5.3）；已經在重抓中就等這一輪的結果。
    pub(super) fn request_repo_list(&self, st: &mut StepState) {
        if st.round.is_none() && st.current != Some(REPO_LIST_TARGET) {
            st.scheduler.schedule_now(REPO_LIST_TARGET, RequestPriority::Maintenance);
        }
    }

    /// 改名（spec §5.4）：刪掉舊網址的快取，所有網址用新名稱重組並立即重送。
    fn handle_rename(&self, st: &mut StepState, repo_id: i64, old_full_name: &str) -> Result<()> {
        for prefix in repo_cache_prefixes(old_full_name)? {
            self.cache.delete_cache_for_prefix(&prefix)?;
        }

        for kind in [TargetKind::Runs, TargetKind::Workflows, TargetKind::StaleCheck] {
            st.pending_404.shift_remove(&(repo_id, kind));
            self.clear_problem(st, repo_id, kind)?;
        }

        if !st.is_monitored(repo_id) {
            return Ok(());
        }

        st.scheduler.schedule_now(PollTarget::repo(TargetKind::Workflows, repo_id), RequestPriority::Maintenance);
        if st.state_of(repo_id).workflows_total.is_some() {
            st.scheduler.schedule_now(PollTarget::repo(TargetKind::Runs, repo_id), RequestPriority::PushedRepo);
        }

        if !st.pr_stopped.contains(&repo_id) {
            st.scheduler
                .schedule_now(PollTarget::repo(TargetKind::PullRequests, repo_id), RequestPriority::PullRequests);
        }

        Ok(())
    }

    /// 連續兩輪不見：移出監看、從主清單移除並刪除本地 run 紀錄（spec §5.4）。靜音與強制納入保留在 DB。
    fn remove_repo(&self, st: &mut StepState, repo_id: i64) -> Result<()> {
        // target_retries、overrides、watched、recovery_baselines 不清；reruns、cancels、align_once 由 forget_repo_post_actions 清。
        self.cache.delete_repo(repo_id)?;
        self.forget_push_permission(repo_id);
        self.forget_repo_post_actions(st, repo_id);
        st.scheduler.remove_repo(repo_id);
        st.repos.shift_remove(&repo_id);
        st.states.remove(&repo_id);
        st.classes.remove(&repo_id);
        st.data.remove(&repo_id);
        st.latest_page.remove(&repo_id);
        st.pr_stopped.remove(&repo_id);
        st.first_fetched.remove(&repo_id);
        st.pending_404.retain(|(id, _)| *id != repo_id);
        st.problems.retain(|(id, _), _| *id != repo_id);
        st.samples.retain(|(id, _), _| *id != repo_id);
        st.unknown_workflows_requested.retain(|(id, _)| *id != repo_id);
        st.last_sent.retain(|target, _| target.repo_id != Some(repo_id));
        st.last_delay.retain(|target, _| target.repo_id != Some(repo_id));
        st.error_backoff.retain(|target| target.repo_id != Some(repo_id));
        st.unanswered.retain(|target| target.repo_id != Some(repo_id));
        st.last_repo_success.remove(&repo_id);
        st.seeded_at.retain(|(id, _), _| *id != repo_id);
        self.forget_pull_request_seeds(st, repo_id);
        st.pending_completions.retain(|pending| pending.observation.run.repo_id != repo_id);
        st.push_triggered_workflows.remove(&repo_id);
        st.monitored_since.remove(&repo_id);
        Ok(())
    }

    fn forget_pull_request_seeds(&self, st: &mut StepState, repo_id: i64) {
        st.pr_seed_scheduled_at.retain(|(id, _), _| *id != repo_id);
    }

    // ── E3 ────────────────────────────────────────────────────────

    /// workflow 清單（E3），也是 stale repo 的首次檢查（Q7）：寫入後重新分類；stale 檢查有 workflow 時再用 E4 看本地有沒有 90 天內的 run。
    async fn process_workflows(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        let Some(repo) = self.try_get_repo(st, target) else {
            return Ok(0);
        };

        let (result, requests) = self
            .call(
                st,
                async |token: Token| self.api.get_workflows(token.as_deref(), &repo, cancel).await,
                Some(repo.id),
                cancel,
            )
            .await?;
        if result.moved_to.is_some() {
            self.request_repo_list(st);
        }

        match result.outcome {
            ApiOutcome::Ok => {
                self.cache.replace_workflows(repo.id, &content(result.value), result.cache_entry.as_ref())?;
                st.invalidate(repo.id);
            }

            ApiOutcome::NotModified => {}

            ApiOutcome::NotFound => {
                // §5.4 只適用於 E4 與 E3：不立刻判定刪除，先重抓清單確認。
                st.pending_404.insert((repo.id, target.kind));
                self.request_repo_list(st);
                return Ok(requests);
            }

            _ => {
                self.handle_failure(st, target, &Outcome::from(&result))?;
                return Ok(requests);
            }
        }

        let first_check = st.state_of(repo.id).workflows_total.is_none();
        let data = self.data(st, &repo)?;
        let workflows = data.workflows();
        let state = RepoState {
            workflows_total: Some(workflows.len() as i32),
            workflows_active: Some(workflows.iter().filter(|workflow| workflow.is_active()).count() as i32),
            workflows_checked_at: Some(self.time.utc_now()),
            ..st.state_of(repo.id)
        };
        self.save_state(st, state)?;
        self.mark_repo_success(st, repo.id)?;
        self.clear_problem(st, repo.id, target.kind)?;

        // pushed_at 改變而立即重查的這一次讓 repo 轉成監看：界線是那次的 pushed_at（spec §9.3）。
        let push_triggered = target.kind == TargetKind::Workflows && st.push_triggered_workflows.remove(&repo.id);
        let cause = if push_triggered { ClassifyCause::Push } else { ClassifyCause::Discovery };
        self.reclassify(st, repo.id, cause, None)?;
        if target.kind == TargetKind::StaleCheck {
            // 有 workflow 才 E4（同主要輪詢的網址）、只做一次：上面的重新分類已經由 ensure_repo_targets 排好。
            return Ok(requests);
        }

        if self.is_workflow_candidate(st, repo.id) {
            let interval = with_poll_interval(self.normal_interval(st, target)?, result.poll_interval);
            self.reschedule(st, target, interval)?;
        }

        if st.is_monitored(repo.id) {
            self.ensure_seeds(st, &repo)?;
            if first_check && st.refresh_mode == RefreshMode::Paused {
                self.refresh_after_first_workflow_check(st, &repo)?;
            }
        }

        Ok(requests)
    }

    /// 暫停模式下第一次查到 workflow 清單、監看中的 repo：接著送一次 E4 與 E7，這次刷新才拿得到 runs 與 PR（spec §6.2、§6.6）。
    /// 暫停時不排任何週期性輪詢，這次 E3 只會來自全量刷新（F5 等）或你的操作，是排 E4 之前的前置檢查（有 workflow 才 E4，spec §5.3）；
    /// E4／E7 回來之後照暫停模式的規則不再排。等錯誤重試的目標不提前。
    fn refresh_after_first_workflow_check(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<()> {
        if !st.is_held_kind(repo.id, TargetKind::Runs) {
            let priority = self.runs_priority(st, repo)?;
            st.scheduler.schedule_now(PollTarget::repo(TargetKind::Runs, repo.id), priority);
        }

        if !st.pr_stopped.contains(&repo.id) && !st.is_held_kind(repo.id, TargetKind::PullRequests) {
            st.scheduler
                .schedule_now(PollTarget::repo(TargetKind::PullRequests, repo.id), RequestPriority::PullRequests);
        }

        Ok(())
    }

    // ── E4、E6 ────────────────────────────────────────────────────

    /// 主要輪詢（E4 第 1 頁）。
    async fn process_runs(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        let Some(repo) = self.try_get_repo(st, target) else {
            return Ok(0);
        };

        let (result, requests) = self
            .call(
                st,
                async |token: Token| self.api.get_runs(token.as_deref(), &repo, cancel).await,
                Some(repo.id),
                cancel,
            )
            .await?;
        if result.moved_to.is_some() {
            // 301：已照 Location 重送這一次；排入完整重抓，用 id 對照新名稱（spec §4.1、§5.4）。
            self.request_repo_list(st);
        }

        match result.outcome {
            ApiOutcome::Ok => {
                self.apply_runs(st, &repo, content(result.value), true, result.cache_entry.as_ref(), None)?;
            }

            ApiOutcome::NotModified => {
                if let Some(ids) = result.cache_entry.and_then(|entry| entry.item_ids) {
                    st.latest_page.insert(repo.id, Arc::new(ids));
                }
            }

            ApiOutcome::NotFound => {
                st.pending_404.insert((repo.id, TargetKind::Runs));
                self.request_repo_list(st);
                return Ok(requests);
            }

            _ => {
                self.handle_failure(st, target, &Outcome::from(&result))?;
                return Ok(requests);
            }
        }

        self.mark_repo_success(st, repo.id)?;
        self.clear_problem(st, repo.id, TargetKind::Runs)?;
        st.first_fetched.insert(repo.id);

        // stale repo 的首次檢查也走這裡：有 90 天內的 run 就轉成監看（Q7）。
        self.reclassify(st, repo.id, ClassifyCause::Discovery, None)?;
        if !st.is_monitored(repo.id) {
            return Ok(requests);
        }

        let interval = self.runs_interval(st, &repo, result.poll_interval)?;
        self.reschedule(st, target, interval)?;
        self.ensure_run_details(st, &repo)?;
        self.ensure_seeds(st, &repo)?;
        Ok(requests)
    }

    /// 單筆 run（E6）：完成（要重查的失敗 run 除外）或回 404 就停止；404 只標成已不存在，不觸發 §5.4。有操作後追蹤時（第二階段 spec §6.2）
    /// 每次回應（200、304）先判斷結束條件、再累計回應與判斷放棄，沒結束就照追蹤的間隔重排，已完成的 run 也一樣。
    async fn process_run_detail(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        let Some(repo) = self.try_get_repo(st, target) else {
            return Ok(0);
        };
        let Some(run_id) = target.item_id else {
            return Ok(0);
        };

        let (result, requests) = self
            .call(
                st,
                async |token: Token| self.api.get_run(token.as_deref(), &repo, run_id, cancel).await,
                Some(repo.id),
                cancel,
            )
            .await?;
        match result.outcome {
            ApiOutcome::Ok => {
                let page = vec![content(result.value)];
                self.apply_runs(st, &repo, page, false, result.cache_entry.as_ref(), None)?;
                self.mark_repo_success(st, repo.id)?;
                self.clear_problem(st, repo.id, TargetKind::RunDetail)?;
            }

            ApiOutcome::NotModified => {
                self.mark_repo_success(st, repo.id)?;
                self.clear_problem(st, repo.id, TargetKind::RunDetail)?;

                // 304：本地的資料就是伺服器目前的樣子。重新啟動後讀回的待確認重跑，本地可能早已是新的 attempt。
                let data = self.data(st, &repo)?;
                let runs: Vec<Arc<RunInfo>> = data.runs().iter().filter(|run| run.id == run_id).cloned().collect();
                self.observe_post_actions(st, &runs)?;
            }

            ApiOutcome::NotFound => {
                // 標成已不存在之前的失敗重查對象：之後換上來的下一筆立刻查（recheck_next_failures_now）。
                let page = st.latest_page_of(repo.id);
                let recheck_before = self.failing_recheck_candidates(st, &repo, &page)?;

                // 過了保留期或被刪掉：標成已不存在並移出追蹤，保留本地紀錄（spec §4.2 E6）。
                // 待確認的操作先清除（第二階段 spec §6.2 第 5 點），取消標記時才不會照它的間隔再排一次 E6。
                self.forget_post_actions(st, run_id);
                self.cache.mark_run_gone(run_id)?;
                if st.watched.contains(&run_id) {
                    self.set_watched(st, run_id, false)?;
                }

                st.invalidate(repo.id);
                self.recheck_next_failures_now(st, &repo, &recheck_before)?;
                return Ok(requests);
            }

            _ => {
                self.handle_failure(st, target, &Outcome::from(&result))?;
                return Ok(requests);
            }
        }

        self.on_run_detail_answered(st, run_id);

        // 已完成（或回到第 1 頁）、沒有待確認的操作，也不是要重查的失敗 run：不再是 E6 的對象，停止。
        if st.is_monitored(repo.id) && self.run_detail_targets(st, &repo)?.contains(&run_id) {
            let interval = with_poll_interval(self.run_detail_interval(st, &repo, run_id)?, result.poll_interval);
            self.reschedule(st, target, interval)?;
        }

        Ok(requests)
    }

    // ── E7 ────────────────────────────────────────────────────────

    /// 開啟中 PR（E7）：403／404 只停這個 repo 的 PR 追蹤，E4 照常（spec §4.2 E7）。
    async fn process_pull_requests(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        let Some(repo) = self.try_get_repo(st, target) else {
            return Ok(0);
        };

        let (result, requests) = self
            .call(
                st,
                async |token: Token| self.api.get_open_pull_requests(token.as_deref(), &repo, cancel).await,
                Some(repo.id),
                cancel,
            )
            .await?;
        match result.outcome {
            ApiOutcome::Ok => {
                self.cache.replace_pull_requests(repo.id, &content(result.value), result.cache_entry.as_ref())?;
                st.invalidate(repo.id);
            }

            ApiOutcome::NotModified => {}

            ApiOutcome::Forbidden | ApiOutcome::NotFound => {
                st.pr_stopped.insert(repo.id);
                let note = note_text(engine_text::pull_requests_unavailable);
                self.set_problem(st, repo.id, TargetKind::PullRequests, Some(note), tuning::PERMISSION_RETRY_INTERVAL)?;
                st.scheduler
                    .remove_where(|other| other.repo_id == Some(repo.id) && other.kind == TargetKind::PullRequestSeed);
                self.forget_pull_request_seeds(st, repo.id);

                // PR 鍵變成「未知」：等這次 E7 的完成觀察照沒有 PR 清單判斷。
                self.release_awaiting_pull_requests(st, repo.id);
                let k = self.stretch(st);
                let interval =
                    polling::periodic(tuning::PERMISSION_RETRY_INTERVAL, st.refresh_mode, k, st.locked, false);
                self.reschedule(st, target, interval)?;
                return Ok(requests);
            }

            _ => {
                self.handle_failure(st, target, &Outcome::from(&result))?;
                return Ok(requests);
            }
        }

        st.pr_stopped.remove(&repo.id);
        self.clear_problem(st, repo.id, TargetKind::PullRequests)?;
        self.mark_repo_success(st, repo.id)?;
        self.release_awaiting_pull_requests(st, repo.id);

        if st.is_monitored(repo.id) {
            self.ensure_pull_request_seeds(st, &repo)?;
            let interval = with_poll_interval(self.normal_interval(st, target)?, result.poll_interval);
            self.reschedule(st, target, interval)?;
            self.ensure_seeds(st, &repo)?;
        }

        Ok(requests)
    }

    /// E7 回 200 或 304 之後（本地的 PR 清單就是目前的清單）挑出要用 head_sha 補抓的 PR（spec §7.2），每個 head sha 只抓一次。
    ///
    /// 304 也要挑：排入的補抓被暫停、靜音或重新啟動移出排程之後，E7 帶 ETag 只會回 304，只看 200 就再也排不回去。
    /// 已經抓過的 sha 由 pr_seed 表擋下（重啟後也一樣）；等權限錯誤重試的補抓不提前。
    fn ensure_pull_request_seeds(&self, st: &mut StepState, repo: &Arc<RepoInfo>) -> Result<()> {
        let data = self.data(st, repo)?;
        for pr in pull_request_seed_candidates(&data.tracking) {
            let sha: Arc<str> = pr.head_sha.into();
            let seed = PollTarget::pull_request_seed(repo.id, Arc::clone(&sha));
            if st.scheduler.contains(&seed)
                || st.current.as_ref() == Some(&seed)
                || self.cache.pr_seed_checked(repo.id, &sha)?
            {
                continue;
            }

            if st.is_held_kind(repo.id, TargetKind::PullRequestSeed) && st.last_sent.contains_key(&seed) {
                self.ensure_retry(st, &seed)?;
                continue;
            }

            // 5xx 等錯誤退避中的補抓：照退避排回去，不立即重送（spec §6.4）。
            if self.restore_backoff(st, &seed)? {
                continue;
            }

            st.scheduler.schedule_now(seed, RequestPriority::PullRequests);
            let now = self.time.utc_now();
            st.pr_seed_scheduled_at.entry((repo.id, sha)).or_insert(now);
        }

        Ok(())
    }

    // ── 補抓 ──────────────────────────────────────────────────────

    /// 預設分支補抓（E5）：只留 head_repository.id == repo.id 且不是 pull_request 開頭事件的 run（spec §4.2 E5）；
    /// 查不到決定性結論時 `SEED_RECHECK` 後再查。補抓回來的結果照 §9.3 的時間界線判定：界線之前完成的只記 suppressed（spec §7.2）。
    async fn process_default_branch_seed(
        &self,
        st: &mut StepState,
        target: &PollTarget,
        cancel: &Cancel,
    ) -> Result<i32> {
        let Some(repo) = self.try_get_repo(st, target) else {
            return Ok(0);
        };
        let Some(workflow_id) = target.item_id else {
            return Ok(0);
        };

        let (result, requests) = self
            .call(
                st,
                async |token: Token| {
                    self.api.get_default_branch_runs(token.as_deref(), &repo, workflow_id, cancel).await
                },
                Some(repo.id),
                cancel,
            )
            .await?;
        match result.outcome {
            ApiOutcome::Ok => {
                let mut runs = content(result.value);
                runs.retain(|run| run.head_repo_id == repo.id && !is_pull_request_event(&run.event));
                self.apply_runs(st, &repo, runs, false, result.cache_entry.as_ref(), None)?;
            }

            ApiOutcome::NotModified => {}

            _ => {
                self.handle_failure(st, target, &Outcome::from(&result))?;
                return Ok(requests);
            }
        }

        self.mark_repo_success(st, repo.id)?;
        self.clear_problem(st, repo.id, TargetKind::DefaultBranchSeed)?;
        st.seeded_at.insert((repo.id, workflow_id), self.time.timestamp());
        if st.is_monitored(repo.id) && self.default_branch_seed_candidates(st, &repo)?.contains(&workflow_id) {
            let interval = with_poll_interval(self.normal_interval(st, target)?, result.poll_interval);
            self.reschedule(st, target, interval)?;
        }

        Ok(requests)
    }

    /// PR 分支補抓（E4 加 head_sha）：每個 head sha 只抓一次。本地原本沒有的失敗 run（pull_request 事件以外），時間界線不早於補抓排入的時間：
    /// 在那之前就完成的，是因為你開了 PR 才變成追蹤中，不發通知（spec §9.1「追蹤範圍本身的變動不會發通知」、handoff Task 12 Q12）；
    /// 排入之後才完成的照常判定。pull_request 事件的 run、成功（N2 不限追蹤範圍）與本地已經記過的 run 照 §9.3 的界線（spec §7.2）。
    async fn process_pull_request_seed(&self, st: &mut StepState, target: &PollTarget, cancel: &Cancel) -> Result<i32> {
        let Some(repo) = self.try_get_repo(st, target) else {
            return Ok(0);
        };
        let Some(sha) = target.sha.clone().filter(|sha| !is_blank(sha)) else {
            return Ok(0);
        };

        let (result, requests) = self
            .call(
                st,
                async |token: Token| self.api.get_runs_for_sha(token.as_deref(), &repo, &sha, cancel).await,
                Some(repo.id),
                cancel,
            )
            .await?;
        let key = (repo.id, Arc::clone(&sha));
        match result.outcome {
            ApiOutcome::Ok => {
                let scheduled_at = st.pr_seed_scheduled_at.get(&key).copied().unwrap_or_else(|| self.time.utc_now());
                let runs = content(result.value);
                self.apply_runs(st, &repo, runs, false, result.cache_entry.as_ref(), Some(scheduled_at))?;
            }

            ApiOutcome::NotModified => {}

            _ => {
                self.handle_failure(st, target, &Outcome::from(&result))?;
                return Ok(requests);
            }
        }

        self.cache.mark_pr_seed_checked(repo.id, &sha, self.time.utc_now())?;
        st.pr_seed_scheduled_at.remove(&key);
        self.mark_repo_success(st, repo.id)?;
        self.clear_problem(st, repo.id, TargetKind::PullRequestSeed)?;
        Ok(requests)
    }

    // ── run 的寫入與完成觀察 ──────────────────────────────────────

    /// 寫入一批 run（資料與快取項同一個交易），再做完成觀察（spec §9.1）：通知、ETA 樣本、取消「完成時通知我」。
    ///
    /// `new_run_baseline`：PR 分支補抓：本地原本沒有的失敗 run（pull_request 事件以外），時間界線不早於這個時間（補抓排入的時間）。
    /// 其他 run 與其他來源（含 E5）照 §9.3 的界線。
    ///
    /// 完成觀察在寫入之前判斷、寫入之後才規劃通知：寫入之後 attempt 已經是完成，之後的回應（304 或 200）都看不出這次完成，
    /// 所以這批觀察先放進 `pending_completions`，規劃到一半失敗時留著，下一次處理這個 repo 時再試，不會永久漏掉。
    fn apply_runs(
        &self,
        st: &mut StepState,
        repo: &Arc<RepoInfo>,
        page: Vec<RunInfo>,
        is_latest_page: bool,
        cache_entry: Option<&HttpCacheEntry>,
        new_run_baseline: Option<DateTimeOffset>,
    ) -> Result<()> {
        // 同一個 run 在一頁裡出現兩次（分頁期間資料變動）時，留 attempt 較新、再來是 updated_at 較晚的那一份；
        // 兩者都相同留先出現的。去重後的順序是每個 id 第一次出現的位置。
        let mut newest: IndexMap<i64, RunInfo> = IndexMap::with_capacity(page.len());
        for run in page {
            match newest.entry(run.id) {
                Entry::Vacant(entry) => {
                    entry.insert(run);
                }
                Entry::Occupied(mut entry) => {
                    let kept = entry.get();
                    if (run.run_attempt, run.updated_at) > (kept.run_attempt, kept.updated_at) {
                        entry.insert(run);
                    }
                }
            }
        }
        let runs: Vec<RunInfo> = newest.into_values().collect();
        let before = self.data(st, repo)?;
        let known_ids: HashSet<i64> = before.runs().iter().map(|run| run.id).collect();
        for run in &runs {
            self.log_unknown_state(st, run);
        }

        let completed: Vec<bool> = runs
            .iter()
            .map(|run| NotificationPlanner::is_new_completion(latest_attempt(&before, run.id), run))
            .collect();
        self.cache.save_runs_page(repo.id, &runs, is_latest_page, cache_entry)?;
        if is_latest_page {
            st.latest_page.insert(repo.id, Arc::new(runs.iter().map(|run| run.id).collect()));
        }

        st.invalidate(repo.id);

        // 操作後追蹤的結束條件（第二階段 spec §6.2、§8.1）：E4、E5、E6 哪一個先看到都算。
        let runs: Vec<Arc<RunInfo>> = runs.into_iter().map(Arc::new).collect();
        let notify_on_completion = self.observe_post_actions(st, &runs)?;
        let data = self.data(st, repo)?;

        // E4 出現本地沒有的 workflow_id：先當成 active，並立即排 E3（spec §7.2）。同一個 id 只觸發一次，
        // E3 回來仍沒有它（例如 workflow 檔已刪除）時不會每輪都重抓。
        let mut unknown = false;
        for id in unknown_workflow_ids(&data.tracking) {
            unknown |= st.unknown_workflows_requested.insert((repo.id, id));
        }
        if unknown
            && st.is_monitored(repo.id)
            && st.state_of(repo.id).workflows_total.is_some()
            && !st.is_held_kind(repo.id, TargetKind::Workflows)
        {
            st.scheduler.schedule_now(PollTarget::repo(TargetKind::Workflows, repo.id), RequestPriority::Maintenance);
        }

        // 出現新的 pull_request* 事件 run：立即重查 PR 清單（spec §6.1）。
        if runs.iter().any(|run| !known_ids.contains(&run.id) && is_pull_request_event(&run.event)) {
            self.request_pull_request_list(st, repo.id);
        }

        let completions: Vec<&Arc<RunInfo>> =
            runs.iter().zip(completed).filter_map(|(run, completed)| completed.then_some(run)).collect();
        if completions.is_empty() {
            return Ok(());
        }

        // 追蹤與標記在完成觀察的那一刻判斷（spec §9.1），界線也在這時候決定。
        let keys = evaluate(&data.tracking, self.time.utc_now());
        let baseline = self.baseline(st, repo.id);
        for run in completions {
            let state = map_run_in(run, self.language());
            let tracked = is_tracked_run(&keys, run.id);

            // 補抓排入時間的下限只用在「因為開了 PR 才變成追蹤中」的失敗（N1，spec §9.1）：pull_request 事件的 run
            // 是 PR 開了之後才產生的，不是追蹤範圍的變動；N2 不限追蹤範圍，兩者都只照 §9.3 的界線（spec §7.2）。
            let scope_change = latest_attempt(&before, run.id).is_none()
                && state.category == RunCategory::Failure
                && !is_pull_request_event(&run.event);
            let run_baseline = match new_run_baseline {
                Some(floor) if scope_change && floor > baseline => floor,
                _ => baseline,
            };
            let awaiting = self.awaits_pull_request_list(st, repo, run, &state, tracked, &data);
            let workflow_name = Some(workflow_display_name(run, data.workflows()));
            let observation = CompletionObservation {
                run: Arc::new(RunInfo { workflow_name, ..RunInfo::clone(run) }),
                state,
                repo_full_name: repo.full_name.clone(),
                is_tracked: tracked,
                // 重跑在一次查詢間隔內就跑完：這次完成觀察直接當成「完成時通知我」，照 N3 通知（第二階段 spec §8.1 第 3 步）。
                is_watched: st.watched.contains(&run.id) || notify_on_completion.contains(&run.id),
            };
            st.pending_completions.push(PendingCompletion {
                observation,
                baseline: run_baseline,
                awaiting_pull_requests: awaiting,
                recheck_tracking: awaiting,
            });
            if awaiting {
                self.request_pull_request_list(st, repo.id);
            }
        }

        self.plan_pending_completions(st, repo.id)
    }

    /// 立即重查這個 repo 的 PR 清單（spec §6.1、Q25）；PR 追蹤停用、不在監看或正在等錯誤重試時不排。
    fn request_pull_request_list(&self, st: &mut StepState, repo_id: i64) {
        let target = PollTarget::repo(TargetKind::PullRequests, repo_id);
        if st.is_monitored(repo_id)
            && !st.pr_stopped.contains(&repo_id)
            && !st.is_held_kind(repo_id, TargetKind::PullRequests)
            && st.current.as_ref() != Some(&target)
        {
            st.scheduler.schedule_now(target, RequestPriority::PullRequests);
        }
    }

    /// 失敗的 pull_request 事件 run 第一次被看到時，本地的 PR 清單還沒有它的分支：這筆 run 是因為 PR 才產生的，
    /// 完成時 PR 一定已經開著，只是本地清單還沒更新（spec §6.1 這時會立即重查）。先等這次 E7 回來再判斷是否追蹤中，
    /// 否則 N1 會永久漏發（spec §9.1：之後 attempt 已經是完成，不會再被觀察到）。
    fn awaits_pull_request_list(
        &self,
        st: &StepState,
        repo: &RepoInfo,
        run: &RunInfo,
        state: &RunState,
        tracked: bool,
        data: &RepoData,
    ) -> bool {
        !tracked
            && state.category == RunCategory::Failure
            && is_pull_request_event(&run.event)
            && run.head_branch.is_some()
            && st.is_monitored(repo.id)
            && !st.pr_stopped.contains(&repo.id)
            && !data
                .pull_requests
                .iter()
                .any(|pr| pr.head_repo_id == Some(run.head_repo_id) && Some(&pr.head_ref) == run.head_branch.as_ref())
    }

    /// 這個 repo 的 E7 有了確定的結果（200、304、403／404）：等它的完成觀察可以規劃了。
    fn release_awaiting_pull_requests(&self, st: &mut StepState, repo_id: i64) {
        for pending in &mut st.pending_completions {
            if pending.observation.run.repo_id == repo_id {
                pending.awaiting_pull_requests = false;
            }
        }
    }

    /// 做完這個 repo 排著的完成觀察：ETA 樣本、通知（spec §9.1～§9.3）、取消「完成時通知我」。
    /// 一筆一筆做、做完才移除：某一筆失敗時前面的不受影響，失敗的那筆留到下一次處理這個 repo 時再試。
    /// 重試不會重複通知：已經寫進 notified 的由去重鍵擋下（spec §9.2）。
    ///
    /// 等 E7 的觀察（[`Self::awaits_pull_request_list`]）留到 E7 有結果才做；E7 已經不在排程裡（暫停移除、不再監看、PR 追蹤停用）時
    /// 不再等，照現有資料判斷。等過的觀察用當下的追蹤鍵重新判斷是否追蹤中，時間界線仍是觀察當下決定的那一個。
    pub(super) fn plan_pending_completions(&self, st: &mut StepState, repo_id: i64) -> Result<()> {
        let pull_requests_coming = self.pull_request_list_coming(st, repo_id);
        let mut index = 0;
        while let Some(pending) = st.pending_completions.get(index) {
            if pending.observation.run.repo_id != repo_id || (pending.awaiting_pull_requests && pull_requests_coming) {
                index += 1;
                continue;
            }

            // 規劃途中（set_watched → ensure_run_details）不會改 pending_completions，所以做完之後同一個位置還是這一筆。
            let mut pending = pending.clone();
            if pending.recheck_tracking {
                pending = self.with_current_tracking(st, pending)?;
            }
            self.plan_completion(st, &pending)?;
            st.pending_completions.remove(index);
        }

        Ok(())
    }

    /// 這個 repo 的 E7 還會送（已排入或正在處理）。
    fn pull_request_list_coming(&self, st: &StepState, repo_id: i64) -> bool {
        let target = PollTarget::repo(TargetKind::PullRequests, repo_id);
        st.is_monitored(repo_id)
            && !st.pr_stopped.contains(&repo_id)
            && (st.current.as_ref() == Some(&target) || st.scheduler.contains(&target))
    }

    fn with_current_tracking(&self, st: &mut StepState, pending: PendingCompletion) -> Result<PendingCompletion> {
        let Some(repo) = st.repos.get(&pending.observation.run.repo_id).cloned() else {
            return Ok(pending);
        };

        let is_tracked = is_tracked_run(&self.evaluate_keys(st, &repo)?, pending.observation.run.id);
        Ok(PendingCompletion { observation: CompletionObservation { is_tracked, ..pending.observation }, ..pending })
    }

    fn plan_completion(&self, st: &mut StepState, pending: &PendingCompletion) -> Result<()> {
        let observation = &pending.observation;
        let run = &observation.run;

        // 重跑過的成功不存樣本（第二階段 spec §8.2、D13）：只重跑失敗的 job 時耗時通常比完整執行短。
        if observation.state.category == RunCategory::Success
            && run.run_attempt == FIRST_ATTEMPT
            && let Some(duration) = completed_duration(run)
        {
            self.cache.add_duration_sample(
                run.id,
                run.run_attempt,
                run.repo_id,
                run.workflow_id,
                duration,
                run.updated_at,
            )?;
            st.samples.remove(&(run.repo_id, run.workflow_id));
        }

        let settings = self.settings();
        let options = NotificationOptions {
            tracked_failure: settings.notify_tracked_failure,
            my_run_succeeded: settings.notify_my_run_success,
            watched_run_done: settings.notify_watched_run_done,
        };
        let planned = st.planner.plan(
            std::slice::from_ref(observation),
            my_user_id(self),
            options,
            |_| pending.baseline,
            self.time.utc_now(),
        )?;
        if !planned.is_empty() {
            st.toasts.add(&planned);
            st.toast_pending_since.get_or_insert_with(|| self.time.timestamp());
        }

        // 「完成時通知我」：完成後自動取消標記（spec §9.1 N3）。
        if observation.is_watched {
            self.set_watched(st, run.id, false)?;
        }

        Ok(())
    }

    /// 沒見過的 status／conclusion 寫一次 error.log（每個值只記一次，spec §7.1）。
    fn log_unknown_state(&self, st: &mut StepState, run: &RunInfo) {
        // 只看顯示狀態與原字串，不必組標籤文字。訊息裡沒有值的印成空字串，同 C# 版。
        let (display, _, raw) = classify(run.status.as_deref(), run.conclusion.as_deref());
        if display == DisplayState::Unknown
            && let Some(raw) = raw
            && st.unknown_values_logged.insert(raw.to_owned())
        {
            let status = run.status.as_deref().unwrap_or_default();
            let conclusion = run.conclusion.as_deref().unwrap_or_default();
            self.deps
                .error_log
                .write_message("不認得的 run 狀態", &format!("status={status}, conclusion={conclusion}"));
        }
    }

    /// `delay` 之後的單調時間戳。
    pub(super) fn future_timestamp(&self, delay: TimeSpan) -> i64 {
        // 經過 f64 秒數再捨去，同 C#：間隔乘過 k 之後不是整數秒，兩邊要捨到同一個 tick。
        self.time.timestamp() + (delay.total_seconds() * TimeSpan::TICKS_PER_SECOND as f64) as i64
    }
}

/// 分類是 `Ok` 的結果一定有內容：缺必要欄位時 `GitHubApi` 改回 ParseError。
fn content<T>(value: Option<T>) -> T {
    value.expect("Ok 的結果一定有內容")
}

/// 目前帳號的 user id；還不知道帳號時是 `None`。
fn my_user_id(engine: &MonitorEngine) -> Option<i64> {
    engine.shared.account.lock().as_ref().map(|account| account.user_id)
}

/// 問題標示的文字；換語言時用它重建。
fn note_text(text: fn(AppLanguage) -> &'static str) -> LanguageText {
    Arc::new(move |language| text(language).to_owned())
}

fn is_tracked_run(keys: &[KeyEvaluation], run_id: i64) -> bool {
    keys.iter().any(|key| key.latest.id == run_id || key.last_decisive_group_run_ids.contains(&run_id))
}

/// 這筆 run 本地最新的一次 attempt（同樣大時取第一筆）。
fn latest_attempt(data: &RepoData, run_id: i64) -> Option<&RunAttemptRecord> {
    // max_by_key 同分取最後一筆，反過來走訪才是第一筆。
    data.attempts(run_id).iter().rev().max_by_key(|attempt| attempt.attempt)
}

/// workflow 名稱的退回規則（spec §10.5）：run.name → E3 的名稱 → path 的檔名。
pub(super) fn workflow_display_name(run: &RunInfo, workflows: &[WorkflowInfo]) -> String {
    let given = |name: &Option<String>| name.clone().filter(|name| !is_blank(name));
    let listed = || workflows.iter().find(|workflow| workflow.id == run.workflow_id).map(|workflow| &workflow.name);
    given(&run.workflow_name)
        .or_else(|| listed().filter(|name| !is_blank(name)).cloned())
        .unwrap_or_else(|| file_name(&run.path).to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::workflow_display_name;
    use crate::models::{RunInfo, WorkflowInfo};
    use crate::time::DateTimeOffset;

    /// 清單裡的這一筆才是 run 的 workflow（golden 資料的約定）。
    const WORKFLOW_ID: i64 = 7;

    fn run(name: Option<&str>, path: &str) -> RunInfo {
        RunInfo {
            id: 1,
            repo_id: 100,
            workflow_id: WORKFLOW_ID,
            workflow_name: name.map(str::to_owned),
            path: path.to_owned(),
            run_number: 1,
            run_attempt: 1,
            display_title: String::new(),
            event: "push".to_owned(),
            status: None,
            conclusion: None,
            head_branch: None,
            head_sha: String::new(),
            head_repo_id: 100,
            head_repo_full_name: None,
            head_repo_html_url: None,
            actor_id: None,
            actor_login: None,
            triggering_actor_login: None,
            pull_request_numbers: Vec::new(),
            run_started_at: None,
            created_at: DateTimeOffset::MIN,
            updated_at: DateTimeOffset::MIN,
            html_url: String::new(),
        }
    }

    fn workflow(entry: &Value) -> WorkflowInfo {
        WorkflowInfo {
            repo_id: 100,
            id: entry["id"].as_i64().unwrap(),
            name: entry["name"].as_str().unwrap().to_owned(),
            path: String::new(),
            state: "active".to_owned(),
            html_url: String::new(),
        }
    }

    /// 這個函式是私有的，所以比對放在這裡，不在 tests/engine/golden。資料由 `rust/tools/golden` 產生。
    #[test]
    fn workflow名稱的退回規則和csharp版相同() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/engine_workflow_names.jsonl");
        let text = std::fs::read_to_string(path).expect("golden file");
        let mut differences = Vec::new();
        for line in text.lines() {
            let expected: Value = serde_json::from_str(line).expect("golden line");
            let workflows: Vec<_> = expected["workflows"].as_array().unwrap().iter().map(workflow).collect();
            let run = run(expected["name"].as_str(), expected["path"].as_str().unwrap());
            let actual = workflow_display_name(&run, &workflows);
            if expected["expected"] != actual.as_str() {
                differences.push(format!("{line}: got {actual:?}"));
            }
        }
        assert!(!text.is_empty() && differences.is_empty(), "{}", differences.join("\n"));
    }
}
