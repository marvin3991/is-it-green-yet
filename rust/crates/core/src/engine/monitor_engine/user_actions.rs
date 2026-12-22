//! 使用者操作（MonitorEngine.UserActions.cs；spec §3.1）：走另一條工作，一次只做一個（`MAX_CONCURRENT_USER`），
//! 和輪詢共用同一個節流器與額度狀態。
//! 錯誤只組成訊息回給 App，不進全域流程（不停輪詢、不改 repo 狀態）；只有限流照 §6.4 全域暫停，401 照 §13.2。
//! 釋放引擎時進行中的操作以 [`crate::CoreError::Cancelled`] 結束（不寫 error.log）。

use std::collections::HashSet;
use std::sync::Arc;

use tokio::sync::SemaphorePermit;

use super::requests::NO_RESPONSE;
use super::{MonitorEngine, is_stopping};
use crate::auth::AuthStatus;
use crate::cancel::{Cancel, or_cancelled};
use crate::engine::state::{SentWith, StepState, Token, UserCallError, UserResult, UserWaiting};
use crate::engine::{ConnectionCheckResult, CopyLogResult, engine_text};
use crate::error::attempt_async;
use crate::github::dto::{JobsPageDto, dto_mapper};
use crate::github::{ApiOutcome, ApiResult, GitHubApi, GitHubClient, HttpCacheEntry};
use crate::localization::AppLanguage;
use crate::models::{AccountInfo, JobInfo, RepoInfo};
use crate::time::TimeSpan;
use crate::tracking::run_state_mapper;
use crate::{CoreError, Result, is_blank, tuning};

/// 複製失敗 log 只取這兩種結論的 job（spec §10.9 第 1 點）。
const FAILURE_CONCLUSION: &str = "failure";
const TIMED_OUT_CONCLUSION: &str = "timed_out";

/// job 的結論轉成 §7.1 的顯示文字時，status 一律當成 completed。
const COMPLETED_STATUS: &str = "completed";

/// X-OAuth-Scopes 裡代表可讀私有 repo 的 scope（spec §4.4）。
pub(super) const REPO_SCOPE: &str = "repo";

/// [`MonitorEngine::get_jobs`] 的結果；失敗時 `jobs` 是空的。
struct Jobs {
    outcome: ApiOutcome,
    status_code: i32,
    jobs: Vec<JobInfo>,
}

impl MonitorEngine {
    /// 複製失敗 log（spec §10.9）：E8 取 filter=latest 的 job，只留 failure 與 timed_out，
    /// 每個用 E9 串流下載、只留最後 `AppSettings::log_tail_lines` 行。log 只回給呼叫端，不寫入任何檔案。
    /// 引擎釋放或呼叫端取消時回 `Err(Cancelled)`；其他失敗都在結果的訊息裡。
    pub async fn copy_failed_log(&self, repo_id: i64, run_id: i64, cancel: &Cancel) -> Result<CopyLogResult> {
        self.check_disposed()?;
        let cancel = &cancel.link(&self.shared.lifetime);
        let _slot = self.acquire_user_slot(cancel).await?;

        // 這次操作回給你的文字一律用開始時的語言。
        let language = self.language();
        let copying = self.copy_log(repo_id, run_id, language, cancel);
        self.run_user_operation(copying, "複製失敗 log", language, copy_failure, cancel).await
    }

    async fn copy_log(
        &self,
        repo_id: i64,
        run_id: i64,
        language: AppLanguage,
        cancel: &Cancel,
    ) -> UserResult<CopyLogResult> {
        if let Some(blocked) = self.user_blocked_reason(language) {
            return Ok(copy_failure(blocked));
        }

        let repo = self.shared.lookups.lock().repos.get(&repo_id).cloned();
        let Some(repo) = repo else {
            return Ok(copy_failure(engine_text::repo_unknown(language).to_owned()));
        };

        let Jobs { outcome, status_code, mut jobs } = self.get_jobs(&repo, run_id, cancel).await?;
        if outcome != ApiOutcome::Ok {
            return Ok(copy_failure(engine_text::jobs_unavailable(status_code, language)));
        }

        jobs.retain(|job| matches!(job.conclusion.as_deref(), Some(FAILURE_CONCLUSION | TIMED_OUT_CONCLUSION)));
        if jobs.is_empty() {
            // 例如 startup_failure 可能根本沒有 job（spec §10.9 第 4 點）。
            return Ok(copy_failure(engine_text::no_failed_jobs(language).to_owned()));
        }

        let tail_lines = self.settings().log_tail_lines;
        let mut sections = Vec::with_capacity(jobs.len());
        let mut problems = Vec::new();
        for job in &jobs {
            let state = run_state_mapper::map_in(Some(COMPLETED_STATUS), job.conclusion.as_deref(), language);
            let header = engine_text::job_header(&job.name, &state.label, language);
            let (result, lines) = match self.download_log(&repo, job.id, tail_lines, cancel).await {
                Ok(download) => download,
                Err(UserCallError::Stopped(stopped)) => {
                    // 操作進行到一半時輪詢進入未登入或版本錯誤：不再送其他 job 的請求，已經拿到的 log 照常回給你。
                    sections.push(format!("{header}\n{stopped}"));
                    problems.push(stopped);
                    break;
                }
                Err(error) => return Err(error),
            };

            if result.outcome == ApiOutcome::Ok {
                sections.push(format!("{header}\n{}", lines.join("\n")));
                continue;
            }

            let problem = engine_text::log_unavailable(result.status_code, language);
            sections.push(format!("{header}\n{problem}"));
            problems.push(problem);
            if matches!(result.outcome, ApiOutcome::RateLimited | ApiOutcome::Unauthorized) {
                // 全域暫停或未登入之後不再送其他 job 的請求。
                break;
            }
        }

        let copied = sections.len() - problems.len();
        if copied == 0 {
            return Ok(copy_failure(problems.swap_remove(0)));
        }

        Ok(CopyLogResult {
            success: true,
            text: Some(sections.join("\n\n")),
            message: engine_text::copied(copied as i32, (jobs.len() - copied) as i32, language),
        })
    }

    /// 設定頁的「檢查連線」（spec §11.2）：E1 驗證 token，再數清單 A 與 B 看得到幾個 repo、其中私有幾個，
    /// 並判讀 X-OAuth-Scopes。只讀不寫：清單回 200 的內容不存進 DB（ETag 也不更新），回 304 時用本地資料判斷是否私有。
    /// 一開始先清除被拒之後的寫入停用（第二階段 spec §4.3），之後的寫入重新由伺服器判斷。
    pub async fn check_connection(&self, cancel: &Cancel) -> Result<ConnectionCheckResult> {
        self.check_disposed()?;
        let cancel = &cancel.link(&self.shared.lifetime);
        let _slot = self.acquire_user_slot(cancel).await?;

        // 這次操作回給你的文字一律用開始時的語言。
        let language = self.language();
        let checking = self.check_account_and_repos(language, cancel);
        self.run_user_operation(checking, "檢查連線", language, connection_failure, cancel).await
    }

    async fn check_account_and_repos(
        &self,
        language: AppLanguage,
        cancel: &Cancel,
    ) -> UserResult<ConnectionCheckResult> {
        self.clear_write_denied();
        if let Some(blocked) = self.user_blocked_reason(language) {
            return Ok(connection_failure(blocked));
        }

        let get_user = async |token: Token| self.api.get_user(token.as_deref(), cancel).await;
        let (user, sent) = self.user_call_with_token(get_user, |result| result, cancel).await?;
        if user.outcome != ApiOutcome::Ok {
            return Ok(connection_failure(engine_text::connection_failed(user.status_code, language)));
        }

        let account = user.value.expect("a successful response has a value");
        let scopes_note = scopes_note(user.oauth_scopes.as_deref(), language);

        // 這次 E1 驗證的是送出時那一把 token。還在路上時 token 換了（重新檢查、改認證方式），或輪詢先收到 401
        // 而進入未登入：結果只回給你，不套用到輪詢；新 token 要自己用 E1 驗證（spec §13.2、handoff Task 10），帳號也以輪詢驗證的為準。
        if let Some(verified_token) = sent.token.clone()
            && self.try_mark_verified(&sent)
        {
            let account = account.clone();
            self.enqueue_user_effect(move |engine, st| engine.on_user_verified(st, account, &verified_token));
            self.wake();
        }

        let mut seen = HashSet::new();
        let mut private_repos = 0;
        for collaborator in [false, true] {
            let mut visited = HashSet::new();
            let mut url = Some(GitHubApi::repo_list_url(collaborator, false));
            while let Some(current) = url.take()
                && visited.insert(current.clone())
            {
                let get_page = async |token: Token| self.api.get_repo_page(token.as_deref(), &current, cancel).await;
                let page = self.user_call(get_page, |result| result, cancel).await?;
                let items: Vec<(i64, bool)> = match (page.outcome, &page.value, &page.cache_entry) {
                    (ApiOutcome::Ok, Some(value), _) => {
                        value.repos.iter().map(|repo| (repo.id, repo.is_private)).collect()
                    }
                    (ApiOutcome::NotModified, _, Some(HttpCacheEntry { item_ids: Some(ids), .. })) => {
                        let lookup = Arc::clone(&self.shared.lookups.lock().repos);
                        ids.iter().map(|id| (*id, lookup.get(id).is_some_and(|known| known.is_private))).collect()
                    }
                    _ => {
                        return Ok(ConnectionCheckResult {
                            ok: false,
                            login: Some(account.login),
                            visible_repos: seen.len() as i32,
                            private_repos,
                            scopes_note,
                            message: engine_text::repos_unavailable(page.status_code, language),
                        });
                    }
                };

                for (id, is_private) in items {
                    if seen.insert(id) && is_private {
                        private_repos += 1;
                    }
                }

                url = page.cache_entry.and_then(|entry| entry.next_url);
            }
        }

        let visible_repos = seen.len() as i32;
        Ok(ConnectionCheckResult {
            ok: true,
            login: Some(account.login),
            visible_repos,
            private_repos,
            scopes_note,
            message: engine_text::visible_repos(visible_repos, private_repos, language),
        })
    }

    /// 等使用者操作的名額（`MAX_CONCURRENT_USER`）；放掉回傳值就歸還。
    pub(super) async fn acquire_user_slot(&self, cancel: &Cancel) -> Result<SemaphorePermit<'_>> {
        // race 先看名額，已經取消也可能拿到；C# 的 WaitAsync 這時直接丟例外。
        cancel.check()?;
        let slot = or_cancelled(self.user_gate.acquire(), cancel).await?;
        Ok(slot.expect("the user gate is never closed"))
    }

    /// 執行一個已經拿到名額的使用者操作，把進行中的失敗換成回給 App 的結果；`failed` 用一段文字組出失敗的結果。
    ///
    /// 遇到要停下的原因時用它的文字。取消，以及釋放引擎期間才發生的任何錯誤都以取消結束（不寫 error.log、不提示）；
    /// 其他錯誤（含 panic）寫 error.log，標題是 `context`。
    async fn run_user_operation<T>(
        &self,
        operation: impl Future<Output = UserResult<T>>,
        context: &str,
        language: AppLanguage,
        failed: fn(String) -> T,
        cancel: &Cancel,
    ) -> Result<T> {
        let finished = attempt_async(async {
            match operation.await {
                Ok(result) => Ok(result),
                Err(UserCallError::Stopped(stopped)) => Ok(failed(stopped)),
                Err(UserCallError::Failed(error)) => Err(error),
            }
        })
        .await;
        match finished {
            Err(error) if is_stopping(&error, cancel) => Err(error),
            Err(_) if self.is_disposed() => Err(CoreError::Cancelled),
            Err(error) => {
                self.report_unexpected(context, &error);
                self.wake();
                Ok(failed(engine_text::unexpected_error(language).to_owned()))
            }
            result => result,
        }
    }

    /// 排進一個要改步驟狀態的函式，由下一步依序套用；喚醒迴圈由呼叫端做。
    pub(super) fn enqueue_user_effect(
        &self,
        effect: impl FnOnce(&MonitorEngine, &mut StepState) -> Result<()> + Send + 'static,
    ) {
        self.shared.user_effects.lock().push_back(Box::new(effect));
    }

    /// 未登入不送任何 API（spec §13.2）；版本錯誤與全域暫停期間也不送（spec §6.4）。
    fn user_blocked_reason(&self, language: AppLanguage) -> Option<String> {
        if let Some(stop) = self.user_stop_reason(language) {
            return Some(stop.to_owned());
        }

        let pause = self.throttle.pause_remaining()?;
        Some(engine_text::paused(&self.local_time(self.time.utc_now() + pause), language))
    }

    /// 操作進行中也要停下的原因：未登入（spec §13.2，不能用被拒的 token 繼續送）與版本錯誤（spec §4.1）。
    /// 全域暫停不在這裡：進行中的操作等暫停結束再送（[`Self::wait_for_user_slot`]）。
    fn user_stop_reason(&self, language: AppLanguage) -> Option<&'static str> {
        if self.auth.token().is_none() || self.auth.status() == AuthStatus::Unauthorized {
            return Some(engine_text::not_logged_in(language));
        }

        self.version_error().then(|| engine_text::version_error(language))
    }

    /// E8（filter=latest、per_page=`LIST_PAGE_SIZE`，不帶 If-None-Match）在這裡逐頁送：每一頁都經過節流器（spec §6.3 每分鐘上限含每一個請求），
    /// 不用 `GitHubApi::get_jobs` 在一次呼叫裡跟完所有分頁。分頁規則同 `get_jobs`：任何一頁失敗就回那一頁的錯誤、
    /// Link 指回已經抓過的頁就停、兩頁之間 job 清單變動造成的重複項以 id 去重。
    async fn get_jobs(&self, repo: &Arc<RepoInfo>, run_id: i64, cancel: &Cancel) -> UserResult<Jobs> {
        let mut url = format!(
            "{}/actions/runs/{run_id}/jobs?filter=latest&per_page={}",
            GitHubClient::repo_path(&repo.full_name)?,
            tuning::LIST_PAGE_SIZE
        );
        let mut visited = HashSet::new();
        let mut jobs = Vec::new();
        let mut seen_ids = HashSet::new();

        loop {
            let get_page =
                async |token: Token| self.client.get::<JobsPageDto>(token.as_deref(), &url, None, false, cancel).await;
            let page = self.user_call(get_page, |result| result, cancel).await?;
            if page.outcome != ApiOutcome::Ok {
                return Ok(Jobs { outcome: page.outcome, status_code: page.status_code, jobs: Vec::new() });
            }

            let (current, next) = page.cache_entry.map_or((None, None), |entry| (Some(entry.url), entry.next_url));
            visited.insert(current.unwrap_or(url));
            let listed = page.value.and_then(|page| page.jobs).unwrap_or_default();
            for job in listed.iter().filter_map(|dto| dto_mapper::to_job(dto.as_ref())) {
                if seen_ids.insert(job.id) {
                    jobs.push(job);
                }
            }

            match next {
                Some(next) if visited.insert(next.clone()) => url = next,
                _ => return Ok(Jobs { outcome: ApiOutcome::Ok, status_code: page.status_code, jobs }),
            }
        }
    }

    /// E9；下載主機回非 2xx 時重新呼叫 E9 一次（spec §4.2 E9）。回傳結果與 log 的最後幾行。
    pub(super) async fn download_log(
        &self,
        repo: &Arc<RepoInfo>,
        job_id: i64,
        tail_lines: i32,
        cancel: &Cancel,
    ) -> UserResult<(ApiResult<()>, Vec<String>)> {
        let download =
            async |token: Token| self.api.get_job_log_tail(token.as_deref(), repo, job_id, tail_lines, cancel).await;
        let first = self.user_call(download, |response| &response.0, cancel).await?;
        if first.0.outcome != ApiOutcome::OtherError || first.0.status_code == NO_RESPONSE {
            return Ok(first);
        }

        self.user_call(download, |response| &response.0, cancel).await
    }

    /// 使用者操作送出一個請求：等節流器（比輪詢優先）、401 照 §13.2 最多重送一次（重送仍 401 就進入未登入）、限流照 §6.4 全域暫停。
    ///
    /// `request` 的意義同 `call`；`result_of` 從回應取出 API 結果（E9 的回應還帶著 log 的內容）。
    async fn user_call<R, T, F>(
        &self,
        request: impl Fn(Token) -> F,
        result_of: impl Fn(&R) -> &ApiResult<T>,
        cancel: &Cancel,
    ) -> UserResult<R>
    where
        F: Future<Output = Result<R>>,
    {
        self.user_call_with_token(request, result_of, cancel).await.map(|(response, _)| response)
    }

    /// 同 [`Self::user_call`]，另外回傳這個回應是用哪一把 token 送出的（401 換 token 重送時是重送用的那一把），
    /// 與送出之前已經收到過幾次 401（`try_mark_verified`）。
    async fn user_call_with_token<R, T, F>(
        &self,
        request: impl Fn(Token) -> F,
        result_of: impl Fn(&R) -> &ApiResult<T>,
        cancel: &Cancel,
    ) -> UserResult<(R, SentWith)>
    where
        F: Future<Output = Result<R>>,
    {
        self.wait_for_user_slot(cancel).await?;
        let sent = SentWith { token: self.auth.token(), unauthorized_seen: self.unauthorized_seen() };
        let response = request(sent.token.clone()).await?;
        let unauthorized = self.observe_user_response(result_of(&response), &sent);
        if !unauthorized || !self.on_unauthorized(sent.token.as_ref(), cancel).await? {
            return Ok((response, sent));
        }

        self.wait_for_user_slot(cancel).await?;
        let retry_sent = SentWith { token: self.auth.token(), unauthorized_seen: self.unauthorized_seen() };
        let retry = request(retry_sent.token.clone()).await?;
        if self.observe_user_response(result_of(&retry), &retry_sent) {
            self.refuse_token(retry_sent.token.as_ref(), cancel).await?;
        }

        Ok((retry, retry_sent))
    }

    /// 讀取請求有了結果：補記跟隨過的轉址、更新額度狀態、記下 401。收到的是 401 時回 `true`。
    fn observe_user_response<T>(&self, result: &ApiResult<T>, sent: &SentWith) -> bool {
        self.record_followed_redirect(result);
        self.observe_user_result(result, sent.token.as_ref());
        self.note_if_unauthorized(result, sent.token.as_ref());
        result.outcome == ApiOutcome::Unauthorized
    }

    /// 等到節流器放行並記下送出（同一個鎖裡）。等待期間輪詢讓路，所以使用者操作排在所有輪詢之前（spec §6.3 第 1 級）。
    ///
    /// 每次放行前都再看一次 [`Self::user_stop_reason`]（文字用目前設定的語言）：操作進行到一半時輪詢可能已經進入未登入，
    /// 這時不再送出（spec §13.2 避免連續送出無效憑證），以 `UserCallError::Stopped` 結束。
    async fn wait_for_user_slot(&self, cancel: &Cancel) -> UserResult<()> {
        cancel.check()?;
        let _waiting = UserWaiting::enter(self);
        loop {
            let wait = {
                let _gate = self.shared.throttle_gate.lock();
                if let Some(stop) = self.user_stop_reason(self.language()) {
                    return Err(UserCallError::Stopped(stop.to_owned()));
                }

                let Some(wait) = self.throttle.time_until_allowed() else {
                    self.throttle.record_sent();
                    return Ok(());
                };
                wait
            };

            if wait <= TimeSpan::ZERO {
                tokio::task::yield_now().await;
                continue;
            }

            or_cancelled(self.time.delay(wait), cancel).await?;
        }
    }

    /// 和輪詢共用的額度狀態：限流全域暫停；額度樣本與 Deprecation 交給下一步記錄。token 的 scope 直接記下（第二階段 spec §4.1）。
    /// `token` 是這個請求送出時用的 token。
    pub(super) fn observe_user_result<T>(&self, result: &ApiResult<T>, token: Option<&Arc<str>>) {
        self.record_scopes(result, token);
        if result.outcome == ApiOutcome::RateLimited {
            self.apply_rate_limit(result.limit_kind, result.retry_wait, result.has_retry_after);
        }

        if let Some(rate_limit) = result.rate_limit.clone() {
            self.enqueue_user_effect(move |engine, st| {
                engine.record_rate_limit(st, Some(&rate_limit));
                Ok(())
            });
        }

        if result.deprecated {
            self.enqueue_user_effect(|engine, st| {
                engine.notice_deprecated(st);
                Ok(())
            });
        }

        self.wake();
    }

    /// 檢查連線的 E1 成功：記下帳號；輪詢還在等驗證時直接用這次的結果。
    /// `verified_token` 是這次 E1 用的 token；排隊等這一步的期間 token 又換了，就丟掉這次結果（理由同 [`Self::check_connection`]）。
    fn on_user_verified(&self, st: &mut StepState, account: AccountInfo, verified_token: &str) -> Result<()> {
        if self.auth.token().as_deref() != Some(verified_token) {
            return Ok(());
        }

        if st.needs_verify && self.auth.status() == AuthStatus::Ok {
            return self.on_account_verified(st, account);
        }

        *self.shared.account.lock() = Some(Arc::new(account.clone()));
        self.cache.save_account(&account)
    }
}

/// X-OAuth-Scopes 有值但不含 repo 時提示（spec §4.4）；標頭不存在或值為空時不判斷。
pub(super) fn scopes_note(scopes: Option<&str>, language: AppLanguage) -> Option<String> {
    // 這裡的 scope 名稱區分大小寫；actions.rs 的 lacks_repo_scope 不分，照 C# 各自的寫法。
    let scopes = scopes.filter(|scopes| !is_blank(scopes))?;
    let has_repo = scopes.split(',').any(|scope| scope.trim() == REPO_SCOPE);
    (!has_repo).then(|| engine_text::scopes_without_repo(language).to_owned())
}

/// 沒有複製到任何 log。
const fn copy_failure(message: String) -> CopyLogResult {
    CopyLogResult { success: false, text: None, message }
}

/// 還沒數 repo 就失敗的檢查連線。
const fn connection_failure(message: String) -> ConnectionCheckResult {
    ConnectionCheckResult { ok: false, login: None, visible_repos: 0, private_repos: 0, scopes_note: None, message }
}
