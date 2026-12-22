//! App 的指令、全量刷新、鎖定與刷新模式、認證的重新檢查（MonitorEngine.Commands.cs）。

use super::MonitorEngine;
use crate::cancel::Cancel;
use crate::engine::state::StepState;
use crate::engine::{EngineCommand, PollTarget};
use crate::models::{AppSettings, RefreshMode};
use crate::{Result, hook_scope};

impl MonitorEngine {
    /// 先處理完所有排隊的指令，這些指令就不會排在網路請求後面（spec §3.1）。
    pub(super) async fn process_commands(&self, st: &mut StepState, cancel: &Cancel) -> Result<()> {
        // 取出一個就放掉佇列的鎖再執行。
        // catch：每一個指令一個（取消照常往外傳）。report_unexpected("處理指令 " + command.name())
        todo!("MonitorEngine.Commands.cs:12-29")
    }

    async fn apply_command(&self, st: &mut StepState, command: EngineCommand, cancel: &Cancel) -> Result<()> {
        // SetOverride：DB 寫入成功才設 database_may_hold_settings 與記憶體裡的值。
        todo!("MonitorEngine.Commands.cs:31-122")
    }

    /// 開啟 repo 管理頁時抓一次清單 B（spec §5.1）：進行中的那一輪還沒抓到清單 B 就接著抓；沒有進行中的就立即開一輪
    /// （帶 ETag，沒變時是 304）。抓完一輪完整的清單 B 才清掉要求；離線或這一輪中途失敗時留著，下一輪照樣帶上。
    fn request_collaborator_list_once(&self, st: &mut StepState) {
        todo!("MonitorEngine.Commands.cs:128-145")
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
        // 走訪依 repo id 由小到大。
        // 測試在這個方法裡第一次讀牆鐘時注入失敗（stretch、runs_priority 會讀到；見 MonitorEngineStatusTests「刷新開始失敗」）。
        todo!("MonitorEngine.Commands.cs:158-214")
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
        todo!("MonitorEngine.Commands.cs:227-238")
    }

    /// 等錯誤重試（權限錯誤、補抓或 E7 停用等）而且不在排程裡的目標，已經到了重試的時間：從上一次送出起算該問題的重試間隔（spec §6.1）；
    /// 沒有送出紀錄（例如長時間暫停後被清理掉）時當成已到。暫停模式下沒有週期性輪詢會排它（`ensure_retry` 不排），
    /// F5 是唯一的刷新方式（spec §6.2、§6.6），所以全量刷新照這個規則送。還在排程裡的照它排定的時間；
    /// 404 等完整重抓確認的交給完整重抓（spec §5.4），都不算。
    fn retry_due(&self, st: &mut StepState, target: &PollTarget) -> bool {
        todo!("MonitorEngine.Commands.cs:246-259")
    }

    /// 鎖定時所有間隔下限變 `LOCKED_MIN_INTERVAL`、通知改為暫存；解鎖時全量刷新、暫存的通知彙總成一則（spec §6.5、§9.5）。
    fn set_locked(&self, st: &mut StepState, locked: bool) -> Result<()> {
        todo!("MonitorEngine.Commands.cs:262-280")
    }

    /// 已經排好的目標也套用鎖定下限：離上一次送出（沒送過就是現在）不到 `LOCKED_MIN_INTERVAL` 的往後延。
    /// 重跑確認的 E6 不套用（第二階段 spec §6.2：最多 5 分鐘、額度可以忽略）。
    fn apply_locked_floor(&self, st: &mut StepState) {
        todo!("MonitorEngine.Commands.cs:286-306")
    }

    /// 「自動更新」下拉（spec §6.2、§10.3）：暫停時不排任何週期性輪詢；恢復時全量刷新並排回週期性目標。
    fn apply_refresh_mode(&self, st: &mut StepState, mode: RefreshMode) -> Result<()> {
        todo!("MonitorEngine.Commands.cs:309-349")
    }

    async fn apply_settings(&self, st: &mut StepState, settings: &AppSettings, cancel: &Cancel) -> Result<()> {
        todo!("MonitorEngine.Commands.cs:351-412")
    }

    /// 「完成時通知我」只標記本地還沒完成（未完成或等待）的 run：已經完成的不會再有完成觀察，
    /// 標記永遠不會自動取消（spec §9.1 N3）。例如畫面還是舊快照時，引擎已經先處理了完成。
    pub(super) fn can_watch(&self, st: &mut StepState, run_id: i64) -> Result<bool> {
        todo!("MonitorEngine.Commands.cs:418-420")
    }

    pub(super) fn set_watched(&self, st: &mut StepState, run_id: i64, watched: bool) -> Result<()> {
        // 先寫 DB 再改記憶體。
        todo!("MonitorEngine.Commands.cs:422-447")
    }

    /// 「重新檢查」：立即重新取得 token，不論有沒有變都用 E1 驗證一次（spec §13.2 第 3 點）。
    ///
    /// 已經是 Ok、token 也沒變時，這個 E1 是手動按才送的單一請求：不擋其他輪詢，非 401 的失敗也不連續重試（`recheck_account`）。
    /// 其他情況（未登入、換到還沒驗證的新 token）照舊：E1 驗證成功之前不輪詢。其中未登入時拿回的仍是被拒的那一把 token，
    /// 這個 E1 同樣只送一次，非 401 的失敗不退避重送（`on_verify_failed`）；換到的新 token 則驗證到成功為止（handoff Task 10）。
    async fn recheck_auth_now(&self, st: &mut StepState, cancel: &Cancel) -> Result<()> {
        todo!("MonitorEngine.Commands.cs:455-477")
    }

    /// 沒有 token 時不再等驗證：沒有東西可以驗證，未登入期間也不送任何請求（spec §13.2 第 2 點），否則等退避的 E1 會不帶憑證送出。
    /// 恢復交給定期重新檢查（gh 模式）、設定與「重新檢查」按鈕。
    pub(super) fn abandon_verify(&self, st: &mut StepState) {
        todo!("MonitorEngine.Commands.cs:483-490")
    }

    /// 未登入期間（gh 模式）每 `AUTH_RECHECK_INTERVAL` 在本機重新取得 token，不打 API；值改變才用 E1 驗證（spec §13.2）。
    pub(super) async fn maintain_auth(&self, st: &mut StepState, cancel: &Cancel) -> Result<()> {
        todo!("MonitorEngine.Commands.cs:493-508")
    }

    /// token 改變時回 `true`。
    async fn recheck_token(&self, st: &mut StepState, cancel: &Cancel) -> Result<bool> {
        // catch（取消照常往外傳）：report_unexpected("重新取得 token")，回 false
        todo!("MonitorEngine.Commands.cs:511-527")
    }

    fn ensure_probe_b(&self, st: &mut StepState) {
        todo!("MonitorEngine.Commands.cs:529-535")
    }
}
