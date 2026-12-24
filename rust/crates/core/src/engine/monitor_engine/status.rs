//! 給命令列讀的狀態表（MonitorEngine.Status.cs；第二階段 spec §10.2、§10.3）與命令列的刷新（§10.5）：每次發布快照時組 [`StatusPayload`]，
//! 內容改變才立即寫、每 `STATUS_HEARTBEAT_INTERVAL` 整列重寫一次當成心跳；命令列刷新記 started／done 序號，
//! 刷新的目標都處理完（或被全域狀態擋住、超過 `REFRESH_COMPLETION_MAX`）時讓 done 追上 started。
//!
//! 全部步驟專用，只有 `dispose` 在迴圈與使用者操作都停下之後寫一次 stopped_at。
//! 寫入失敗只寫 error.log、不影響輪詢（§10.2、§14）：不顯示未預期錯誤的提示；DB 損毀照常交給改名重建（`report_unexpected`）。
//! 改名重建失敗或重建後仍損毀、等重試的期間（快照沿用上一份內容的那段）不寫；重建後下一次一定整列重寫。

use super::MonitorEngine;
use crate::auth::AuthStatus;
use crate::data::StatusSnapshotRow;
use crate::engine::MonitorSnapshot;
use crate::engine::state::{CliRefreshBatch, StepState};
use crate::error::attempt;
use crate::filtering::{RunFilterCriteria, apply};
use crate::models::{ConnectionIssue, OverallState, RefreshMode, RunCategory};
use crate::status::status_json::serialize;
use crate::status::{StatusConnection, StatusCounts, StatusPayload, StatusRun};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::{CoreError, Result, hook_scope, tuning};

/// 寫狀態表失敗時 error.log 的標題。
const STATUS_WRITE_CONTEXT: &str = "寫入狀態表";

/// 初始化時讀不懂狀態表那一列時 error.log 的標題。
const STATUS_LOAD_CONTEXT: &str = "讀取狀態表的刷新序號（當成 0，下一次寫入整列覆蓋）";

impl MonitorEngine {
    /// 一份快照轉成狀態表的內容（§10.3 標「App 寫」的欄位）。純轉換：版本錯誤、離線、5xx 從快照讀，其他由呼叫端傳入。
    ///
    /// - `snapshot_at_utc`：這份狀態對應的快照時間（比較內容時傳 `DateTimeOffset::MIN`）。
    /// - `paused_until`：全域暫停預定恢復的時間（暫停時記下的固定值）；沒有暫停時是 `None`。
    /// - `last_repo_success_utc`：監看中 repo 最近一次成功回應的時間（各 repo 的 last_success_at 取最大值）。
    ///   不是 `MonitorSnapshot::last_updated_utc`：那個會被 /user、/rate_limit 這些不屬於 repo 的回應更新。
    #[doc(hidden)]
    pub fn build_status_payload(
        snapshot: &MonitorSnapshot,
        app_version: &str,
        snapshot_at_utc: DateTimeOffset,
        paused_until: Option<DateTimeOffset>,
        last_repo_success_utc: Option<DateTimeOffset>,
    ) -> StatusPayload {
        let summary = &snapshot.summary;
        let runs = apply(&snapshot.rows, &attention_only())
            .into_iter()
            .map(|row| StatusRun {
                repo: row.repo.full_name.clone(),
                workflow: row.workflow_name.clone(),
                run_id: row.run.id,
                run_number: row.run.run_number,
                attempt: row.run.run_attempt,
                title: row.run.display_title.clone(),
                branch: row.run.head_branch.clone(),
                event: row.run.event.clone(),
                status: row.run.status.clone(),
                conclusion: row.run.conclusion.clone(),
                state: category_text(row.state.category).to_owned(),
                cancelling: snapshot.cancelling.contains_key(&row.run.id),
                started_at: row.run.run_started_at,
                url: row.run.html_url.clone(),
            })
            .collect();

        StatusPayload {
            app_version: app_version.to_owned(),
            snapshot_at: snapshot_at_utc,
            overall: overall_text(summary.state).to_owned(),
            signed_in: signed_in(snapshot.auth),
            api_version_error: summary.issues.contains(ConnectionIssue::VERSION_ERROR),
            refresh_mode: refresh_mode_text(snapshot.refresh_mode).to_owned(),
            counts: StatusCounts { failing: summary.failing_count as i32, in_progress: summary.pending_count as i32 },
            monitored_repos: snapshot.loading.total,
            stale_repos: summary.stale_repo_count as i32,
            connection: StatusConnection {
                offline: snapshot.offline,
                paused_until,
                server_errors: summary.issues.contains(ConnectionIssue::SERVER_ERRORS),
            },
            last_updated_at: last_repo_success_utc,
            runs,
        }
    }

    // ── 讀回與寫入 ────────────────────────────────────────────────

    /// 初始化時讀回上一次執行的刷新序號（沒有資料列就是 0），之後才開始寫狀態表。
    /// 那一列讀不懂（例如時間欄不是這個程式寫的格式）時寫 error.log、序號當成 0，下一次寫入整列覆蓋，不讓初始化一直重試；
    /// SQLite 本身的錯誤（損毀、鎖定等）照常往外傳，交給重建或初始化的退避。
    pub(super) fn load_status_sequences(&self, st: &mut StepState) -> Result<()> {
        let row = match attempt(|| self.cache.get_status_snapshot()) {
            Ok(row) => row,
            Err(error) if matches!(error, CoreError::Sqlite(_)) || error.is_database_corruption() => return Err(error),
            Err(error) => {
                self.deps.error_log.write(STATUS_LOAD_CONTEXT, &error);
                None
            }
        };

        st.refresh_started_seq = row.as_ref().map_or(0, |row| row.refresh_started_seq);
        st.refresh_done_seq = row.as_ref().map_or(0, |row| row.refresh_done_seq);
        st.refresh_partial = row.is_some_and(|row| row.refresh_partial);
        st.status_loaded = true;
        Ok(())
    }

    /// 發布快照之後（`publish_snapshot`）：內容和上一次成功寫入的不同、序號改變、或到了心跳的時間，就整列寫入。
    /// 內容沒變時沿用上一次的 snapshot_at；變了才用現在的時間。
    pub(super) fn update_status_table(&self, st: &mut StepState, snapshot: &MonitorSnapshot) {
        self.write_status(st, snapshot, None);
    }

    /// 結束時（`dispose`，迴圈與使用者操作都已經停下）用最後一份快照寫一次 stopped_at：
    /// 不看心跳、內容與失敗後的等待。下次啟動後第一次寫入時清成 `None`（每一次一般的寫入都是 `None`）。
    pub(super) fn write_stopped_status(&self, st: &mut StepState) {
        if let Some(last) = self.latest_snapshot() {
            let now = self.time.utc_now();
            self.write_status(st, &last, Some(now));
        }
    }

    /// `stopped_at`：結束時寫入的時間；一般的寫入是 `None`。
    fn write_status(&self, st: &mut StepState, snapshot: &MonitorSnapshot, stopped_at: Option<DateTimeOffset>) {
        hook_scope!("WriteStatus");
        if !st.status_loaded || self.recovery_retry_scheduled() {
            return;
        }

        let stopping = stopped_at.is_some();
        let due = st.status_due_at.is_none_or(|due_at| self.time.elapsed_since(due_at) >= TimeSpan::ZERO);
        if st.status_retrying && !due && !stopping {
            return;
        }

        let written = attempt(|| {
            let payload = Self::build_status_payload(
                snapshot,
                &self.deps.app_version,
                DateTimeOffset::MIN,
                self.paused_until(),
                self.last_monitored_success_utc(st),
            );
            let compare = serialize(&payload);
            let changed = st.status_compare.as_ref() != Some(&compare);
            if !changed && !due && !st.status_sequence_changed && !stopping {
                return Ok(());
            }

            // 每次都整列寫（§10.2）：寫入時間與心跳都是這一次。
            let now = self.time.utc_now();
            let snapshot_at = if changed { now } else { st.status_snapshot_at };
            self.cache.save_status_snapshot(&StatusSnapshotRow {
                written_at: now,
                heartbeat_at: now,
                stopped_at,
                app_version: self.deps.app_version.clone(),
                status_json: serialize(&StatusPayload { snapshot_at, ..payload }),
                refresh_started_seq: st.refresh_started_seq,
                refresh_done_seq: st.refresh_done_seq,
                refresh_partial: st.refresh_partial,
            })?;

            st.status_compare = Some(compare);
            st.status_snapshot_at = snapshot_at;
            st.status_sequence_changed = false;
            st.status_retrying = false;
            st.status_due_at = Some(self.future_timestamp(tuning::STATUS_HEARTBEAT_INTERVAL));
            Ok(())
        });
        if let Err(error) = written {
            // 下一次一定整列重寫，但要等一個心跳間隔才重試（§10.2）。
            st.status_compare = None;
            st.status_retrying = true;
            st.status_due_at = Some(self.future_timestamp(tuning::STATUS_HEARTBEAT_INTERVAL));
            if error.is_database_corruption() {
                self.report_unexpected(STATUS_WRITE_CONTEXT, &error);
            } else {
                self.deps.error_log.write(STATUS_WRITE_CONTEXT, &error);
            }
        }
    }

    /// 全域暫停預定恢復的時間：暫停橫幅記下的固定值（`pause_all`），不是「現在 + 剩餘時間」，
    /// 否則每一步的內容都不同、每一步都重寫。
    fn paused_until(&self) -> Option<DateTimeOffset> {
        let banners = self.shared.banners.lock();
        if self.throttle.is_paused() { banners.pause.as_ref().map(|pause| pause.until) } else { None }
    }

    /// 監看中 repo 最近一次成功回應的時間（repos.last_success_at 的最大值，跨重新啟動保留）；還沒有時是 `None`。
    fn last_monitored_success_utc(&self, st: &StepState) -> Option<DateTimeOffset> {
        st.repos
            .keys()
            .filter(|repo_id| st.is_monitored(**repo_id))
            .filter_map(|repo_id| st.states.get(repo_id)?.last_success_at)
            .max()
    }

    /// 下一次心跳（或寫入失敗後的重試）還要多久；不寫狀態表的期間（還沒讀回序號、等重建重試）回 `None`。
    /// 已經過了（這一步該寫卻沒寫，例如建立快照失敗）時等 `ENGINE_TICK`，迴圈不會空轉。
    pub(super) fn status_wake_delay(&self, st: &StepState) -> Option<TimeSpan> {
        if !st.status_loaded || self.recovery_retry_scheduled() {
            return None;
        }

        Some(at_least_tick(st.status_due_at.map_or(TimeSpan::ZERO, |due| self.remaining(due, TimeSpan::ZERO))))
    }

    // ── 命令列刷新（§10.5）────────────────────────────────────────

    /// `EngineCommand::CliRefresh`：沒有刷新在進行時開始一次並立即寫入；進行中又收到時只記下「之後再做一次」，
    /// 不合併進這一次，也不動 started。
    pub(super) fn on_cli_refresh(&self, st: &mut StepState) -> Result<()> {
        if st.cli_refresh.is_some() {
            st.cli_refresh_again = true;
            return Ok(());
        }

        let started = self.start_cli_refresh(st);

        // 開始失敗、這一次已經收尾（start_cli_refresh）時也立即寫；write_status 自己攔下寫入的錯誤，不會蓋掉原本的錯誤。
        if let Some(last) = self.latest_snapshot() {
            self.update_status_table(st, &last);
        }
        started
    }

    /// started 加 1。當下就被全域狀態擋住時立即完成並標 partial（例如離線時全量刷新只排一次離線探測，
    /// 探測的結果不能當成刷新完成）；否則做一次全量刷新（同 F5，自動更新暫停時照樣做），排入的目標就是這一批。
    /// 寫入由呼叫端決定：收到指令時立即寫，結束後接著開始的那一次和同一步的快照一起寫。
    /// 全量刷新失敗時這一次立即結束並標 partial（started 已經加 1，不收尾的話 done 永遠追不上，等待中的命令列要等到逾時）；
    /// 錯誤照常往外傳，由呼叫端的規則回報。
    fn start_cli_refresh(&self, st: &mut StepState) -> Result<()> {
        st.refresh_started_seq += 1;
        st.status_sequence_changed = true;
        let seq = st.refresh_started_seq;
        if self.cli_refresh_blocked(st) {
            finish_cli_refresh(st, seq, true);
            return Ok(());
        }

        let started_at = self.time.timestamp();
        match attempt(|| self.full_refresh(st)) {
            Ok(targets) => {
                st.cli_refresh = Some(CliRefreshBatch { seq, started_at, remaining: targets.into_iter().collect() });
                Ok(())
            }
            Err(error) => {
                finish_cli_refresh(st, seq, true);
                Err(error)
            }
        }
    }

    /// 每一步結束前（發布快照之前）檢查進行中的刷新：已經不在排程、也不是正在處理的目標算處理完；
    /// 途中被全域狀態擋住就結束並標 partial；這一批空了、或從開始經過 `REFRESH_COMPLETION_MAX`（超時也標 partial）就結束。
    /// 結束時如果之後還要再做一次，接著開始下一次；這一步的快照連同新的序號一起整列寫入。
    pub(super) fn check_cli_refresh(&self, st: &mut StepState) -> Result<()> {
        let Some(mut refresh) = st.cli_refresh.take() else {
            return Ok(());
        };

        refresh.remaining.retain(|target| st.current.as_ref() == Some(target) || st.scheduler.contains(target));
        let partial = if self.cli_refresh_blocked(st) {
            true
        } else if refresh.remaining.is_empty() {
            false
        } else if self.time.elapsed_since(refresh.started_at) >= tuning::REFRESH_COMPLETION_MAX {
            true
        } else {
            st.cli_refresh = Some(refresh);
            return Ok(());
        };

        finish_cli_refresh(st, refresh.seq, partial);
        if st.cli_refresh_again {
            st.cli_refresh_again = false;
            self.start_cli_refresh(st)?;
        }
        Ok(())
    }

    /// 會讓刷新拿不到新資料的全域狀態：未登入（同 `user_stop_reason`）、API 版本錯誤、全域暫停、離線、睡眠。
    /// 認證還在確認（`AuthStatus::Unknown`，剛啟動、E1 還沒驗證完）不算，照常刷新。
    fn cli_refresh_blocked(&self, st: &StepState) -> bool {
        self.auth.token().is_none()
            || self.auth.status() == AuthStatus::Unauthorized
            || self.version_error()
            || self.throttle.is_paused()
            || self.offline.is_offline()
            || st.suspended
    }

    /// 進行中的刷新還要多久到 `REFRESH_COMPLETION_MAX`；沒有刷新時回 `None`。
    pub(super) fn cli_refresh_wake_delay(&self, st: &StepState) -> Option<TimeSpan> {
        let refresh = st.cli_refresh.as_ref()?;
        Some(at_least_tick(self.remaining(refresh.started_at, tuning::REFRESH_COMPLETION_MAX)))
    }
}

/// 主清單「只看需要注意」的篩選（P1 Q13）：狀態表的 runs 和它一樣。
fn attention_only() -> RunFilterCriteria {
    RunFilterCriteria { attention_only: true, ..RunFilterCriteria::empty() }
}

/// 執行中重建資料庫之後：新的資料庫沒有狀態表的資料列，下一次發布快照時立即整列重寫（§10.2），不等心跳或失敗後的重試。
pub(super) fn forget_status_write(st: &mut StepState) {
    st.status_compare = None;
    st.status_due_at = None;
    st.status_retrying = false;
}

pub(super) const fn finish_cli_refresh(st: &mut StepState, seq: i64, partial: bool) {
    st.refresh_done_seq = seq;
    st.refresh_partial = partial;
    st.status_sequence_changed = true;
}

/// 整體狀態（P1 §7.3）。
const fn overall_text(state: OverallState) -> &'static str {
    match state {
        OverallState::Failure => "failure",
        OverallState::Pending => "in_progress",
        OverallState::Success => "success",
        OverallState::NoData => "no_data",
    }
}

/// P1 §7.1 的判定類別；灰色（取消、略過、neutral、stale、完成後不認得的結論）是 neutral。
const fn category_text(category: RunCategory) -> &'static str {
    match category {
        RunCategory::Pending => "pending",
        RunCategory::Waiting => "waiting",
        RunCategory::Success => "success",
        RunCategory::Failure => "failure",
        RunCategory::Gray => "neutral",
    }
}

/// 還在確認（剛啟動、離線啟動，E1 還沒驗證完）時是 `None`（§10.3）。
const fn signed_in(auth: AuthStatus) -> Option<bool> {
    match auth {
        AuthStatus::Ok => Some(true),
        AuthStatus::Unauthorized => Some(false),
        AuthStatus::Unknown => None,
    }
}

/// settings.json 的寫法（同設定檔的轉換）。
const fn refresh_mode_text(mode: RefreshMode) -> &'static str {
    match mode {
        RefreshMode::Auto => "auto",
        RefreshMode::Seconds30 => "30s",
        RefreshMode::Minute1 => "1m",
        RefreshMode::Minutes5 => "5m",
        RefreshMode::Paused => "paused",
    }
}

/// 已經到了的時間點（這一步該處理卻還沒處理完）至少等 `ENGINE_TICK` 再醒來，迴圈不會空轉。
fn at_least_tick(remaining: TimeSpan) -> TimeSpan {
    if remaining > TimeSpan::ZERO { remaining } else { tuning::ENGINE_TICK }
}
