//! 寫入權限與每一列的可操作性（MonitorEngine.Actions.cs；第二階段 spec §4、§5.3、§7）：
//! token 的 scope、各 repo 的 push、被拒之後的停用、送出中的 run。
//! 使用者操作（寫入送出前再檢查一次）也會讀這些狀態，所以都在 `SharedState`。

use std::sync::Arc;

use super::MonitorEngine;
use super::requests::NO_RESPONSE;
use super::user_actions::REPO_SCOPE;
use crate::auth::AuthStatus;
use crate::data::RepoPermissionsUpdate;
use crate::engine::ActionBlock;
use crate::engine::action_rules::ActionContext;
use crate::engine::state::{CancelTracking, NO_WRITE_CALL, PushPermissions, ScopeObservation, StepState};
use crate::engine::token_identity::TokenIdentity;
use crate::error::attempt;
use crate::github::{ApiOutcome, ApiResult};

impl MonitorEngine {
    /// 第二階段 spec §7.2 的共通條件（寫入功能的開關與送出中另外處理），依序：缺少權限、未登入、版本錯誤、離線、限流暫停。
    /// 自動更新的「暫停」不擋（§5.4）。只讀有鎖的狀態，使用者操作也可以呼叫。
    pub(super) fn global_block(&self, repo_id: i64) -> ActionBlock {
        let token = self.auth.token();
        if self.missing_permission(repo_id, TokenIdentity::of(token.as_deref())) {
            return ActionBlock::MissingPermission;
        }

        if token.is_none() || self.auth.status() == AuthStatus::Unauthorized {
            return ActionBlock::NotLoggedIn;
        }

        if self.version_error() {
            return ActionBlock::VersionError;
        }

        if self.offline.is_offline() {
            return ActionBlock::Offline;
        }

        if self.throttle.is_paused() { ActionBlock::RateLimitPaused } else { ActionBlock::None }
    }

    /// §4 事先停用的三種情況：scope 不夠、這個 repo 沒有寫入權、這個 repo 的寫入已被拒。
    /// `token_id` 是目前 token 的識別；沒有 token 時是 `None`，scope 與被拒的停用都不算。
    fn missing_permission(&self, repo_id: i64, token_id: Option<TokenIdentity>) -> bool {
        // scope：最近一次回應是用目前的 token 送出的，標頭有值而且不含 repo。用別的 token 記下的不算（換 token 就等於清掉）。
        let scopes = *self.shared.scopes.lock();
        if token_id.is_some() && scopes.is_some_and(|scopes| scopes.lacks_repo_scope && scopes.token_id == token_id) {
            return true;
        }

        // push：表是目前帳號的才算；別的帳號讀到的值一律不確定。
        let push = self.shared.push_permissions.lock().clone();
        let account = self.shared.account.lock().clone();
        if let (Some(push), Some(account)) = (push, account)
            && push.user_id == account.user_id
            && push.can_push.get(&repo_id) == Some(&false)
        {
            return true;
        }

        let Some(token_id) = token_id else { return false };
        self.shared.writes.lock().denied.get(&repo_id) == Some(&token_id)
    }

    /// 建立快照時這筆 run 的寫入狀態：送出中、待確認的重跑、取消中與強制取消的等待（第二階段 spec §5.3、§6.2～§6.4）。
    ///
    /// 已經套用了結果、等這份快照發布就移除的送出中（`release_on_publish`）當成不在送出中：
    /// 這份快照發布之後才真的移除（`publish_snapshot`）。
    /// 待確認的重跑與取消中看操作後追蹤（post_action.rs）：記下它們的 effect 和排進「發布時釋放」是同一個（`on_write_answered`），
    /// 所以移除送出中的那一份快照一定已經是待確認的重跑或取消中（spec §5.3 第 2 點）。公開的查表與 run 狀態查表都用這一份 context，
    /// 寫入的鎖內再檢查看得到待確認的重跑與已送出取消。
    pub(super) fn action_context_for(&self, st: &StepState, run_id: i64, global_block: ActionBlock) -> ActionContext {
        let cancelling = st.cancels.get(&run_id);
        let applied_call = st.release_on_publish.get(&run_id).copied().unwrap_or(NO_WRITE_CALL);
        ActionContext {
            global_block,
            in_flight: self.is_in_flight(run_id, applied_call),
            rerun_pending: st.has_pending_rerun(run_id),
            cancelling: cancelling.map(CancelTracking::info),
            cancel_grace_elapsed: cancelling.is_some_and(|cancelling| self.cancel_grace_elapsed(cancelling)),
        }
    }

    // ── scope（第二階段 spec §4.1）────────────────────────────────

    /// 收到 API 回應時記下 X-OAuth-Scopes，連同送出用的 token 的識別；以最近一次的回應為準，不多送請求。
    /// 連線層失敗（沒有回應）不記。輪詢與使用者操作都會呼叫。
    pub(super) fn record_scopes<T>(&self, result: &ApiResult<T>, token: Option<&Arc<str>>) {
        if result.outcome == ApiOutcome::NetworkError || result.status_code == NO_RESPONSE {
            return;
        }

        *self.shared.scopes.lock() = Some(ScopeObservation {
            token_id: TokenIdentity::of(token.map(AsRef::as_ref)),
            lacks_repo_scope: lacks_repo_scope(result.oauth_scopes.as_deref()),
        });
    }

    // ── push（第二階段 spec §4.1）─────────────────────────────────

    /// 讀這個帳號存過的 push（換到另一個帳號時）。讀不到時全部當成不確定，下一次處理 repo 清單時再讀。
    pub(super) fn reload_push_permissions(&self, user_id: i64) {
        match attempt(|| self.cache.get_repo_permissions(user_id)) {
            Ok(can_push) => self.set_push_permissions(PushPermissions { user_id, can_push }),
            Err(error) => {
                *self.shared.push_permissions.lock() = None;
                self.report_unexpected("讀取寫入權限", &error);
            }
        }
    }

    /// repo 清單的權限已經和清單同一個交易寫進 DB（`CacheRepository::upsert_repos`）之後，同樣的值記進記憶體：
    /// 不確定（`None`）的不寫、不蓋掉之前的值，同 DB 的規則。表不是這個帳號的（或還沒讀到）就整份從 DB 重讀，和 DB 保持一致。
    pub(super) fn remember_push_permissions(&self, update: Option<&RepoPermissionsUpdate>) {
        let Some(update) = update else { return };

        let current = self.shared.push_permissions.lock().clone();
        let Some(current) = current.filter(|current| current.user_id == update.user_id) else {
            self.reload_push_permissions(update.user_id);
            return;
        };

        let changed: Vec<(i64, bool)> = update
            .can_push
            .iter()
            .filter_map(|(repo_id, can_push)| Some((*repo_id, (*can_push)?)))
            .filter(|(repo_id, can_push)| current.can_push.get(repo_id) != Some(can_push))
            .collect();
        if !changed.is_empty() {
            let mut merged = PushPermissions::clone(&current);
            merged.can_push.extend(changed);
            self.set_push_permissions(merged);
        }
    }

    /// repo 被移除時 DB 的資料列一起刪掉（`CacheRepository::delete_repo`），記憶體也拿掉。
    pub(super) fn forget_push_permission(&self, repo_id: i64) {
        let current = self.shared.push_permissions.lock().clone();
        if let Some(current) = current.filter(|current| current.can_push.contains_key(&repo_id)) {
            let mut remaining = PushPermissions::clone(&current);
            remaining.can_push.remove(&repo_id);
            self.set_push_permissions(remaining);
        }
    }

    fn set_push_permissions(&self, permissions: PushPermissions) {
        *self.shared.push_permissions.lock() = Some(Arc::new(permissions));
    }

    // ── 被拒之後的停用（第二階段 spec §4.3）────────────────────────

    /// 寫入收到「權限不足」的 403：停用這個 repo 的寫入，記下送出時那把 token 的識別。送出期間換了 token 時，
    /// 識別和目前的 token 不同，讀的時候就不算（§4.3 第 2 點）。寫入的送出路徑呼叫；測試也直接呼叫。
    #[doc(hidden)]
    pub fn mark_write_denied(&self, repo_id: i64, sent_token: Option<&str>) {
        if let Some(identity) = TokenIdentity::of(sent_token) {
            self.shared.writes.lock().denied.insert(repo_id, identity);
        }
    }

    /// 設定頁按「檢查連線」：清除所有被拒的停用（fine-grained PAT 的權限可能在網頁上改過，token 字串不變）。
    pub(super) fn clear_write_denied(&self) {
        self.shared.writes.lock().denied.clear();
    }

    // ── 送出中（第二階段 spec §5.3）───────────────────────────────

    /// 這筆 run 已經有寫入在送出中時回 `NO_WRITE_CALL`；否則記下並回這次寫入的新代號。
    pub(super) fn try_mark_in_flight(&self, run_id: i64) -> i64 {
        let mut writes = self.shared.writes.lock();
        if writes.in_flight.contains_key(&run_id) {
            return NO_WRITE_CALL;
        }

        writes.last_call_id += 1;
        let call_id = writes.last_call_id;
        writes.in_flight.insert(run_id, call_id);
        call_id
    }

    /// 只移除這次寫入自己記下的那一筆（代號相同）。
    pub(super) fn release_in_flight(&self, run_id: i64, call_id: i64) {
        let mut writes = self.shared.writes.lock();
        if writes.in_flight.get(&run_id) == Some(&call_id) {
            writes.in_flight.remove(&run_id);
        }
    }

    /// `except_call_id`：在鎖內重新檢查時排除自己這一筆；`NO_WRITE_CALL` 是不排除。
    pub(super) fn is_in_flight(&self, run_id: i64, except_call_id: i64) -> bool {
        self.shared.writes.lock().in_flight.get(&run_id).is_some_and(|call_id| *call_id != except_call_id)
    }
}

/// X-OAuth-Scopes 有值但不含 repo（逗號分隔、去掉空白、不分大小寫）。標頭不存在或值是空的（fine-grained token）是不確定，回 `false`。
/// 只有 public_repo 也算不夠（第二階段 spec §4.1 的推測）。
fn lacks_repo_scope(scopes: Option<&str>) -> bool {
    let mut entries = scopes.unwrap_or_default().split(',').map(str::trim).filter(|entry| !entry.is_empty()).peekable();
    entries.peek().is_some() && !entries.any(|entry| entry.eq_ignore_ascii_case(REPO_SCOPE))
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::super::user_actions::scopes_note;
    use super::lacks_repo_scope;
    use crate::localization::AppLanguage;

    /// 兩個判讀都是私有的，所以比對放在這裡，不在 tests/engine/golden。資料由 `rust/tools/golden` 產生。
    #[test]
    fn scope的判讀和csharp版相同() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/engine_scopes.jsonl");
        let text = std::fs::read_to_string(path).expect("golden file");
        let mut differences = Vec::new();
        for line in text.lines() {
            let expected: Value = serde_json::from_str(line).expect("golden line");
            let scopes = expected["scopes"].as_str();
            let (lacks, noted) = (lacks_repo_scope(scopes), scopes_note(scopes, AppLanguage::English).is_some());
            if expected["lacks"] != lacks || expected["noted"] != noted {
                differences.push(format!("{line}: got {lacks} {noted}"));
            }
        }
        assert!(!text.is_empty() && differences.is_empty(), "{}", differences.join("\n"));
    }
}
