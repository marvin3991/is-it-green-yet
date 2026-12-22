//! 組不可變的快照（MonitorEngine.Snapshot.cs；spec §7.3、§7.4、§10.2、§10.10）。

use std::collections::{HashMap, HashSet};

use super::MonitorEngine;
use crate::Result;
use crate::engine::state::{NoticeKind, RepoData, StepState};
use crate::engine::{BannerInfo, MonitorSnapshot, PollTarget, RepoStatusRow, RunActions};
use crate::localization::AppLanguage;
use crate::models::{ConnectionIssue, RunInfo};
use crate::time::DateTimeOffset;
use crate::tracking::{KeyEvaluation, StatusSummary};

/// 一份組好的快照，與只給寫入的再檢查用的 run 狀態查表（`Lookups::run_states`）：鍵和 run_attempt 同快照的 `actions`，
/// 但用不算送出中、沒有共通條件的 context 組出，四個動作的 run 狀態類原因不會被共通代碼蓋掉（第二階段 spec §5.3 第 3.1 點）。
pub(super) struct BuiltSnapshot {
    pub snapshot: MonitorSnapshot,
    pub run_states: HashMap<i64, RunActions>,
}

impl MonitorEngine {
    pub(super) fn build_snapshot(&self, st: &mut StepState) -> Result<BuiltSnapshot> {
        // 走訪依 repo id 由小到大。被靜音、被略過或已移出的 repo，它的 run 不顯示也不計數（spec §10.10）。
        // 主清單：第 1 頁的 run、各鍵的 latest 與 lastDecisive 組、被標記的、還在 E6 追蹤中的（四者聯集）。
        // 「E6 追蹤中」看的是 E6 的對象（本地未完成或等待、不在第 1 頁，同 ensure_run_details），不看排程：
        // 暫停自動更新時 E6 不排，清單內容仍不變（spec §6.2 暫停只停止週期性輪詢）。
        // 排序：開始時間（缺值用 created_at）由新到舊，同時間再依 run id 由大到小（spec §10.10）。
        todo!("MonitorEngine.Snapshot.cs:30-151")
    }

    /// 沿用 `last` 的內容（run、計數、repo 清單與它抓完了沒有、每一列的可操作性與取消中），只換上目前的橫幅、角標、認證、離線、
    /// 自動更新模式與寫入功能的開關：這些只看記憶體，不讀 DB（改名重建失敗或重建後仍損毀、還在等重試時用）。
    /// 「抓完了沒有」不能換成記憶體裡的值：清單已經抓回來、沿用的 repo 清單還是空的時，畫面會當成抓回 0 筆，說沒有資料。
    pub(super) fn carry_over(&self, st: &StepState, last: &MonitorSnapshot) -> MonitorSnapshot {
        todo!("MonitorEngine.Snapshot.cs:158-172")
    }

    /// 只用記憶體組的快照（不讀 DB）：改名重建失敗或重建後仍損毀、還在等重試，又還沒有上一份快照可以沿用時用。
    /// run、ETA、耗時、PR 編號、可操作性與取消中留空；repo 清單、計數、橫幅、角標、認證、離線、自動更新模式與寫入功能的開關照常（spec §15）。
    pub(super) fn memory_snapshot(&self, st: &StepState) -> MonitorSnapshot {
        todo!("MonitorEngine.Snapshot.cs:178-204")
    }

    /// 彙總（spec §7.3）。從空的資料庫開始、第一次載入還沒完成時（`first_load_pending`），
    /// 看得到的全部成功不代表全部成功，總狀態是無資料（spec §6.6）。失敗與進行中照常：看得到的就是真的。
    fn summarize(
        &self,
        st: &mut StepState,
        keys: &[KeyEvaluation],
        stale: &HashSet<i64>,
        issues: ConnectionIssue,
    ) -> StatusSummary {
        todo!("MonitorEngine.Snapshot.cs:210-219")
    }

    /// 第一次載入完成：清單抓完一輪、每個監看中的 repo 都查過一次，也沒有第一次都還沒送過的 repo 目標
    /// （補抓與 stale 首次檢查排在 E4 後面，失敗可能只有它們看得到）。
    /// 等錯誤重試的 repo 不等：有問題標示，否則權限不足的 repo 會讓總狀態一直是無資料。
    /// 一直查不到的最多等 `STALE_DATA_THRESHOLD`，從開始監看這個 repo 起算。清單一直抓不完就一直不算完成：清單確實不完整。
    fn first_load_done(&self, st: &StepState) -> bool {
        todo!("MonitorEngine.Snapshot.cs:227-232")
    }

    /// stale 首次檢查已經查過 E3（同一個網址，`workflows_checked_at` 有值）的 repo，排在之後的 workflow 清單是下一次定期重查（`ensure_repo_targets`），
    /// 不是第一次都還沒送過：等它只是多灰一個 `WORKFLOWS_REFRESH`。有新的 push 等原因馬上要送的不算：新的 workflow 的失敗可能只有接著的補抓看得到。
    /// 鎖定會把馬上要送的目標往後延最多 `LOCKED_MIN_INTERVAL`（`apply_locked_floor`），所以離到期不超過這個時間的也不算；定期重查快到期時多等的也不超過這個時間。
    /// 這個 repo 有目標沒有拿到答案（`unanswered`）時也不算：送過但回 5xx 或連線失敗的補抓，失敗可能只有它看得到，也沒有問題標示。最多等到這個定期重查送出。
    /// 只看 workflow 清單：其他目標第一次也可能排在未來（額度低時的 E6），到期時間在未來不代表送過。
    fn is_later_workflows_refresh(&self, st: &StepState, target: &PollTarget) -> bool {
        todo!("MonitorEngine.Snapshot.cs:241-245")
    }

    /// repo 管理頁：所有看得到的 repo（spec §11.1），依名稱排序。
    fn repo_rows(&self, st: &StepState) -> Vec<RepoStatusRow> {
        // StringComparer.OrdinalIgnoreCase：filtering::ordinal_ignore_case::to_upper 之後比 UTF-16，再比 id。
        todo!("MonitorEngine.Snapshot.cs:269-285")
    }

    /// 全域的連線問題（角標，spec §7.3）。
    fn issues(&self) -> ConnectionIssue {
        todo!("MonitorEngine.Snapshot.cs:288-317")
    }

    /// 系統匣 tooltip 的原因行（spec §7.4、§12）：角標的原因與「N 個 repo 無法更新」；都沒有回 `None`。
    fn tray_issue_line(&self, issues: ConnectionIssue, stale_repos: i32) -> Option<String> {
        todo!("MonitorEngine.Snapshot.cs:320-355")
    }

    /// 依嚴重度只給最重要的一則（spec §10.2，順序同 `BannerKind`）。
    /// C# 的 `CurrentBanner` 只是為了沿用同一個實例，Rust 版不需要（見 state.rs 開頭）。
    ///
    /// 啟動時 `database_initializer::ensure` 的復原結果與設定檔損毀的橫幅由 App 依啟動結果顯示：引擎拿不到那兩個結果。
    /// 執行中才發現的資料庫損毀由引擎復原並提示。
    fn select_banner(&self, st: &StepState) -> Option<BannerInfo> {
        // 一次性提示都可以關閉（spec §10.2），但引擎不知道哪一則被關掉了：較新的優先，
        // 免得較早的一則（例如 Deprecation）永遠蓋住之後的提示；同一次快照之前一起發生的才依嚴重度。
        todo!("MonitorEngine.Snapshot.cs:362-375, 395-439")
    }

    /// 「最後更新」的本地時間；`format` 是 `engine_text::short_time` 或 `long_time`。還沒有成功的回應時是 `None`。
    fn last_updated_text(&self, st: &StepState, format: fn(DateTimeOffset) -> String) -> Option<String> {
        st.last_success_utc.map(|utc| format(self.time.to_local(utc)))
    }

    /// 記下一則新的一次性提示：新的 `BannerInfo::notice_id`，文字用目前設定的語言，換語言時用 `text` 重建。
    ///
    /// 文字在鎖裡才依語言組（同 `pause_all`）：使用者操作的工作呼叫 `report_unexpected` 時，步驟可能正在換語言。
    /// 在鎖外先讀語言的話，可能讀到舊的語言、等 `apply_language` 在鎖裡重建完才存進去，
    /// 這一則就一直是舊的語言（直到下一次換語言）。在鎖裡讀時，不是在重建之前存進去（會被重建），就是在重建之後讀到新的語言。
    pub(super) fn set_notice(&self, kind: NoticeKind, text: impl Fn(AppLanguage) -> String + Send + Sync + 'static) {
        todo!("MonitorEngine.Snapshot.cs:386-393")
    }
}

/// run 的決定性結論是失敗（由新到舊看 attempt，第一個成功或失敗，Q9）。
pub(super) fn decided_failure(run: &RunInfo, data: &RepoData) -> bool {
    todo!("MonitorEngine.Snapshot.cs:248-266")
}
