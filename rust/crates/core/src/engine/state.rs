//! 引擎的狀態：步驟專用的 [`StepState`]、兩條工作共用的 [`SharedState`]，以及各自用到的型別
//! （C# 版散在 MonitorEngine*.cs 各檔的欄位與巢狀型別）。
//!
//! - [`StepState`] 由步驟的閘門（`tokio::sync::Mutex`）保護，以 `&mut StepState` 傳給每個步驟的方法。
//!   C# 註解裡「步驟專用」的欄位都在這裡，使用者操作拿不到，由編譯器檢查。
//! - [`SharedState`] 的每個欄位自己有鎖或是原子值：輪詢的步驟與使用者操作（複製 log、檢查連線、寫入）都會碰。
//!   `parking_lot` 的鎖不可以重入，也不可以跨 `await`。巢狀的順序固定：
//!   `throttle_gate` → `writes`；`banners` → `settings`；`verify` 裡只再呼叫 `AuthManager`。
//!   其他欄位的鎖只在取值或換值的那一行拿著。
//! - 會走訪、而且順序會影響排入順序（因此影響送出順序）的集合用 `IndexMap`／`IndexSet`，同 .NET 的 `Dictionary`／`HashSet`。
//!   移除一律用 `shift_remove`，`swap_remove` 會打亂順序。只查詢、不走訪（或走訪順序看不出差別）的用 `HashMap`／`HashSet`。
//!
//! C# 版有、這裡沒有的欄位：`_requestToken`（token 改成參數）、`_lastBanner`（C# 版沿用同一個實例讓 App 比參考；Rust 版的橫幅是值，
//! App 用 `notice_id` 與內容比較）、`_loopSource`（取消來源直接交給迴圈）、`_client` 與 `_writer`（就是 `api`）。

// 骨架階段：還沒有人用的欄位與方法很多。MonitorEngine 全部填完之後移除這一行。
#![allow(dead_code)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64};

use indexmap::{IndexMap, IndexSet};
use parking_lot::Mutex;
use tokio::sync::SemaphorePermit;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::token_identity::TokenIdentity;
use super::{
    ActionBlock, BannerInfo, BannerKind, CancellingInfo, EngineCommand, EngineDependencies, MonitorEngine,
    MonitorSnapshot, NotSentReason, PollScheduler, PollTarget, RunActions, TargetKind, UpdateCheckRecord, WriteOutcome,
    engine_text,
};
use crate::data::{CacheRepository, RepoState};
use crate::discovery::RepoClassification;
use crate::github::{ApiOutcome, ApiResult, HttpCacheEntry, RateLimitSnapshot, WriteAction};
use crate::localization::AppLanguage;
use crate::models::{
    AccountInfo, AppSettings, AuthMode, PullRequestInfo, RefreshMode, RepoInfo, RepoOverride, RunAttemptRecord,
    RunInfo, WorkflowInfo,
};
use crate::notifications::{
    CompletionObservation, NotificationKind, NotificationPlanner, NotificationQueue, NotifiedStore, ToastContent,
};
use crate::time::{DateTimeOffset, TimeSpan};
use crate::tracking::RepoTrackingInput;
use crate::{CoreError, Result, tuning};

/// 還沒有收到任何 tick。
pub(crate) const NO_TICK: i64 = i64::MIN;

/// 沒有在等 cache.db 改名重建的重試。
pub(crate) const NO_RECOVERY_RETRY: i64 = i64::MIN;

/// `try_mark_in_flight` 回這個值代表這筆 run 已經有寫入在送出中；寫入的代號從 1 起算。
pub(crate) const NO_WRITE_CALL: i64 = 0;

/// 探測 B（協作 repo）用 `item_id` 和探測 A 區分。
pub(crate) const COLLABORATOR_LIST_ITEM: i64 = 1;

pub(crate) const PROBE_A_TARGET: PollTarget = PollTarget::new(TargetKind::Probe);
pub(crate) const PROBE_B_TARGET: PollTarget =
    PollTarget { kind: TargetKind::Probe, repo_id: None, item_id: Some(COLLABORATOR_LIST_ITEM), sha: None };
pub(crate) const REPO_LIST_TARGET: PollTarget = PollTarget::new(TargetKind::RepoList);
pub(crate) const OFFLINE_PROBE_TARGET: PollTarget = PollTarget::new(TargetKind::OfflineProbe);

/// 一個請求用的 token。直接當參數傳到送出的地方（C# 版用 `AsyncLocal`）：401 的流程要知道「被拒的是哪一把」。
/// 用 `Arc` 是因為重送時同一個請求函式要再呼叫一次，借用的字串會讓 future 不能跨執行緒。
pub(crate) type Token = Option<Arc<str>>;

/// 依語言產生的文字；換語言時用它重建。
pub(crate) type LanguageText = Arc<dyn Fn(AppLanguage) -> String + Send + Sync>;

/// 使用者操作交給步驟的改變（C# 版的 `_userEffects`），由下一步依序套用。
pub(crate) type UserEffect = Box<dyn FnOnce(&MonitorEngine, &mut StepState) -> Result<()> + Send>;

/// 一次性的喚醒訊號：迴圈每一圈換一個新的（C# 版的 `TaskCompletionSource`）。
pub(crate) type WakeSignal = CancellationToken;

// ── 步驟專用 ──────────────────────────────────────────────────────

/// 只在步驟裡讀寫的狀態。
pub(crate) struct StepState {
    pub scheduler: PollScheduler,
    pub planner: NotificationPlanner,
    pub toasts: NotificationQueue,

    // ── 步驟專用（MonitorEngine.cs）────────────────────────────────
    pub initialized: bool,
    pub refresh_mode: RefreshMode,
    pub locked: bool,
    pub suspended: bool,
    pub current: Option<PollTarget>,

    /// 初始化讀 DB 失敗時，下一次重試的時間與這次的退避間隔。
    pub init_retry_at: Option<i64>,
    pub init_retry_delay: TimeSpan,

    /// 改名重建失敗，或連續改名重建達到門檻之後又讀到損毀時這次的退避間隔（下一次重試的時間在 [`SharedState::recover_retry_at`]）。
    pub recover_retry_delay: TimeSpan,

    /// 連續重建了幾次（舊檔改名保留或丟棄都算；相隔不到 [`tuning::REBUILD_STREAK_WINDOW`] 才算連續）；
    /// 達到 `REBUILDS_BEFORE_BACKOFF` 之後又讀到損毀就改用退避。
    pub rebuild_streak: i32,

    /// 上一次改名重建的單調時間戳（連續中改名失敗的重試也算）；還沒有重建過是 `None`。
    pub last_rebuild_at: Option<i64>,

    /// 目前路徑上的 cache.db 可能有靜音或強制納入設定。初值 `true`：上一次執行留下的檔、App 的 `ensure` 重建的檔，內容都當未知。
    /// 舊檔離開這個路徑時清掉（之後這個路徑上的檔都是這個程序建的），設定靜音或強制納入時再設回去（`apply_command`）。
    pub database_may_hold_settings: bool,

    /// 這個程序最後留下的那份備份的檔名；丟棄時橫幅仍指向它（檔案還在）。還沒留過是 `None`。
    pub last_kept_backup_name: Option<String>,

    // ── repo 與資料（MonitorEngine.State.cs）───────────────────────
    pub repos: IndexMap<i64, Arc<RepoInfo>>,
    pub states: HashMap<i64, RepoState>,
    pub overrides: HashMap<i64, RepoOverride>,
    pub classes: HashMap<i64, RepoClassification>,
    pub data: HashMap<i64, Arc<RepoData>>,

    /// 每個 repo 最近一次 E4 第 1 頁的 run id（啟動時取自快取項的 item_ids）。
    pub latest_page: HashMap<i64, Arc<Vec<i64>>>,

    /// E7 回 403／404 而停掉 PR 追蹤的 repo（spec §4.2 E7）。
    pub pr_stopped: HashSet<i64>,

    /// E4／E3 回 404、等完整重抓確認的目標（spec §5.4）。
    pub pending_404: IndexSet<(i64, TargetKind)>,

    /// 各目標的問題標示（§5.2 第 9 條），組成 repos.problem_note；只記這次執行判定的問題。
    pub problems: IndexMap<(i64, TargetKind), Problem>,

    /// push 探測（不屬於任何 repo）回非限流的 403 或 404 之後的重試間隔（spec §6.1 最後一列、§6.4 第 3、4 列）；成功時移除。
    /// repo 的目標記在 [`Self::problems`]。完整重抓的重試間隔和 `REPO_LIST_REFRESH` 相同，照上一次送出起算就不會提前，不另外記。
    pub target_retries: HashMap<PollTarget, TimeSpan>,

    pub watched: HashSet<i64>,

    /// 本次執行中第一次 E4 已成功的 repo（載入進度）。
    pub first_fetched: HashSet<i64>,

    /// 每個目標上一次送出的單調時間戳（鎖定下限、改變刷新模式時重排用）。
    pub last_sent: HashMap<PollTarget, i64>,

    /// 每個目標上一次排定的間隔（錯誤退避的「上次間隔」）。
    pub last_delay: HashMap<PollTarget, TimeSpan>,

    /// 正在 5xx、422、JSON 錯誤等的退避中（上一次排定的間隔是退避排的，spec §6.4）；成功一次、照正常間隔重排時移除。
    pub error_backoff: HashSet<PollTarget>,

    /// 最近一次送出沒有拿到答案的目標（5xx、連線失敗、限流、處理時丟例外等）；再送一次時移除。403、404 是有答案的錯誤，
    /// 有自己的錯誤狀態（[`Self::is_held_kind`]），不算。第一次載入用（`is_later_workflows_refresh`）。
    pub unanswered: HashSet<PollTarget>,

    /// 每個 repo 這次執行最近一次成功回應（含 304）的單調時間戳；「無法更新」用它判斷（spec §7.3）。
    pub last_repo_success: HashMap<i64, i64>,

    /// 預設分支補抓（E5）上一次送出的時間，鍵是 (repo id, workflow id)；`SEED_RECHECK` 內不重複補抓。
    pub seeded_at: HashMap<(i64, i64), i64>,

    /// 耗時樣本，鍵是 (repo id, workflow id)。
    pub samples: HashMap<(i64, i64), Arc<Vec<TimeSpan>>>,

    /// 沒見過的 status／conclusion 每個值只記一次 error.log（spec §7.1）。
    pub unknown_values_logged: HashSet<String>,

    pub quota_samples: Vec<QuotaSample>,

    /// PR 分支補抓第一次排入的時間（UTC），鍵是 (repo id, head sha)，當成補抓回來的新 run 的時間界線下限（spec §9.1、§9.3）。
    pub pr_seed_scheduled_at: HashMap<(i64, Arc<str>), DateTimeOffset>,

    /// run 已寫入 DB、還沒做完的完成觀察（通知、ETA 樣本、取消標記）；做完才移除，失敗時之後重試。
    pub pending_completions: Vec<PendingCompletion>,

    /// pushed_at 改變而立即重查 workflow 清單的略過中 repo：這次 E3 讓它轉成監看時，界線是那次的 pushed_at（spec §9.3）。
    pub push_triggered_workflows: HashSet<i64>,

    /// 這次執行中才開始監看的 repo（取消靜音、新出現的 repo、改設定等）開始監看的單調時間戳；「無法更新」不早於這個時間起算（spec §7.3）。
    /// 啟動時就在監看的 repo 沒有這一筆，從程式啟動時間起算。
    pub monitored_since: HashMap<i64, i64>,

    /// E4 出現本地沒有的 workflow_id 時已經為它排過 E3 的組合 (repo id, workflow id)；同一個 id 不重複觸發。
    pub unknown_workflows_requested: HashSet<(i64, i64)>,

    // ── 排程與流程（MonitorEngine.State.cs）────────────────────────
    /// 打開「包含協作 repo」的時間：之後抓清單 B 時第一次看到的協作 repo 是因為你改了設定才開始監看，
    /// 界線是這個時間（spec §9.3）。抓完一輪完整的清單 B、或關掉設定時清除。
    pub collaborator_list_baseline: Option<DateTimeOffset>,

    /// 這次執行已經抓完至少一輪完整的 repo 清單（快照的 [`MonitorSnapshot::repo_list_fetched`]）。
    /// 執行中重建資料庫時歸零：重建後要重新抓完一輪才算。
    pub repo_list_fetched: bool,

    /// 從空的資料庫開始（新的或剛重建的），第一次載入還沒完成：手上沒有上一次的結果，看得到的都是這次才抓的，可能只是一部分（`summarize`）。
    /// 資料庫裡有上一次的清單時不算：重新啟動的總狀態照舊（spec §6.2）。完成一次就清掉（`first_load_done`），常駐程式之後才出現的 repo 不算。
    pub first_load_pending: bool,

    /// 開啟 repo 管理頁要求的「清單 B 抓一次」（spec §5.1）；抓完一輪完整的清單 B 才清掉。
    pub collaborator_list_once: bool,

    /// 這次執行中改用另一個帳號的時間：之後第一次看到的 repo 是因為你的操作才看得到，界線是這個時間（spec §9.3「改設定」）。
    /// 抓完一輪完整清單時清除。
    pub account_switch_baseline: Option<DateTimeOffset>,

    /// 執行中重建資料庫之前各 repo 的時間界線（只記晚於程式啟動時間的）：一般是原本的界線（例如取消靜音的時間），
    /// 靜音中的（靜音設定會跟著遺失）是重建的時間。重建後重新看到這些 repo 時沿用，界線不會因為重建而提早，
    /// 重建後不會一次跳出一堆舊通知（spec §9.3 最後一點、§14.3）；略過原因不會遺失的 repo 也不會因此延後而漏發。抓完一輪完整清單時清除。
    pub recovery_baselines: HashMap<i64, DateTimeOffset>,

    /// 輪詢收到 401、換到新 token 時節流器不放行而延後的那一次重送所用的 token（spec §13.2 第 1 點的「重送一次」）。
    /// 用它送出的輪詢請求收到 HTTP 回應就清除；收到的是 401 時直接進入未登入，不再重取（第 2 點）。
    pub deferred_retry_token: Token,

    pub round: Option<RepoListRound>,
    pub schedule_seeded: bool,
    pub needs_verify: bool,

    /// 等驗證的 E1 只送一次：未登入時按「重新檢查」拿回的仍是被拒的那一把 token（spec §13.2 第 3 點「手動按才送的單一請求」）；
    /// 非 401 的失敗不退避重送。和 `needs_verify` 一起設定、一起清除。
    pub verify_once: bool,

    /// 已登入（Ok）而且 token 沒變時按「重新檢查」：用 E1 驗證這一次（spec §13.2 第 3 點），不擋其他輪詢；
    /// 非 401 的失敗不自動重送，限流時等暫停結束再送。
    pub recheck_pending: bool,

    pub verify_at: Option<i64>,
    pub verify_delay: TimeSpan,
    pub startup_rate_limit_pending: bool,
    pub last_cleanup_at: Option<i64>,
    pub last_auth_recheck_at: i64,
    pub offline_probe_delay: TimeSpan,
    pub last_success_utc: Option<DateTimeOffset>,
    pub rate_limit: Option<RateLimitSnapshot>,
    pub toast_pending_since: Option<i64>,
    pub deprecated_noticed: bool,
    pub sso_noticed: bool,

    // ── MonitorEngine.Requests.cs ──────────────────────────────────
    /// `call` 最後一次送出用的 token 與當時的 401 次數；E1 回 200 時用。
    pub last_call_sent: SentWith,

    // ── MonitorEngine.Writes.cs ────────────────────────────────────
    /// 已經套用了結果、等下一次 `build_snapshot` 發布就從送出中移除的寫入，run id → 寫入代號（第二階段 spec §5.3 第 2 點）。
    /// 一筆 run 同時只會有一個送出中的寫入（移除之前不能再送），所以以 run id 為鍵就夠。
    pub release_on_publish: HashMap<i64, i64>,

    // ── MonitorEngine.PostAction.cs ────────────────────────────────
    /// 待確認的重跑（E11、E12 已受理或結果不確定），含重新啟動時從 pending_reruns 讀回的，鍵是 run id（§6.2）。
    /// 有這一筆就是 `ActionContext::rerun_pending`；結束、放棄、E6 回 404、repo 停止監看或被移除時移除並刪資料列。
    pub reruns: IndexMap<i64, RerunTracking>,

    /// 取消中（E13、E14 已受理）的 run，鍵是 run id；看到完成才清除，只在記憶體（§6.3）。
    pub cancels: IndexMap<i64, CancelTracking>,

    /// 被拒（任何動作）與取消的結果不確定，只為了把本地狀態對齊伺服器、等第一次 E6 回應的 run：run id → repo id（§6.2 表的第 3 列）。
    pub align_once: IndexMap<i64, i64>,

    // ── 狀態表（MonitorEngine.Status.cs）───────────────────────────
    /// 已經從狀態表讀回刷新的序號（初始化時）。還沒讀回之前不寫：否則會用 0 蓋掉上一次執行的序號，
    /// 正在等的命令列永遠等不到（§10.5）。執行中重建資料庫時不重讀，沿用記憶體裡的值。
    pub status_loaded: bool,

    pub refresh_started_seq: i64,
    pub refresh_done_seq: i64,
    pub refresh_partial: bool,

    /// 上一次**成功**寫入的比較值：`StatusPayload::snapshot_at` 設成 `DateTimeOffset::MIN` 之後序列化的字串。
    /// 寫入失敗、重建資料庫之後清成 `None`，下一次一定算內容改變、整列重寫（§10.2）。
    pub status_compare: Option<String>,

    /// 上一次成功寫入的 `StatusPayload::snapshot_at`：內容沒變時沿用。
    pub status_snapshot_at: DateTimeOffset,

    /// 下一次心跳（或寫入失敗後的重試）的單調時間戳；還沒寫過、重建資料庫之後是 `None`（立即寫）。
    pub status_due_at: Option<i64>,

    /// 上一次寫入失敗：到 [`Self::status_due_at`] 之前不重試，內容改變也不寫，不會每一步都重試、都寫 error.log。
    pub status_retrying: bool,

    /// 刷新的序號改變了、還沒成功寫入：不管內容與心跳都要寫（序號不在比較值裡）。
    pub status_sequence_changed: bool,

    /// 進行中的命令列刷新；沒有時是 `None`。
    pub cli_refresh: Option<CliRefreshBatch>,

    /// 刷新進行中又收到訊號：這一次結束後再做一次（最多一次，§10.5 第 6 點）。
    pub cli_refresh_again: bool,

    // ── 檢查新版本（MonitorEngine.UpdateCheck.cs）──────────────────
    /// 上次完成（200、304、404）的檢查時間。
    pub update_last_check_utc: Option<DateTimeOffset>,

    /// 已經通知過的版本（`SemVersion` 的文字）。
    pub update_last_notified: Option<String>,

    /// 上次失敗的時間，`UPDATE_CHECK_RETRY_FLOOR` 內不再送。只放在記憶體，不存進設定檔：重開 App 可能提早重試。
    pub update_last_failed_utc: Option<DateTimeOffset>,

    /// 上一次每小時判斷的單調時間戳；只決定什麼時候判斷，不決定是否到期。
    pub update_last_eval_at: Option<i64>,

    /// 喚醒、解鎖、驗證成功之後要判斷一次（不等每小時的那一次）。
    pub update_eval_requested: bool,

    /// 判斷的結果是到期，等節流器放行就送。
    pub update_check_pending: bool,

    pub update_bad_current_logged: bool,

    /// 上一次寫進 error.log 的失敗種類，同一種連續失敗只寫一次；完成時清除。
    pub update_last_logged_outcome: Option<ApiOutcome>,
}

impl StepState {
    pub fn new(deps: &EngineDependencies, refresh_mode: RefreshMode) -> Self {
        Self {
            scheduler: PollScheduler::new(deps.time.clone()),
            planner: NotificationPlanner::new(Arc::new(SessionNotifiedStore::new(deps.cache.clone()))),
            toasts: NotificationQueue::new(deps.time.clone()),
            initialized: false,
            refresh_mode,
            locked: false,
            suspended: false,
            current: None,
            init_retry_at: None,
            init_retry_delay: TimeSpan::ZERO,
            recover_retry_delay: TimeSpan::ZERO,
            rebuild_streak: 0,
            last_rebuild_at: None,
            database_may_hold_settings: true,
            last_kept_backup_name: None,
            repos: IndexMap::new(),
            states: HashMap::new(),
            overrides: HashMap::new(),
            classes: HashMap::new(),
            data: HashMap::new(),
            latest_page: HashMap::new(),
            pr_stopped: HashSet::new(),
            pending_404: IndexSet::new(),
            problems: IndexMap::new(),
            target_retries: HashMap::new(),
            watched: HashSet::new(),
            first_fetched: HashSet::new(),
            last_sent: HashMap::new(),
            last_delay: HashMap::new(),
            error_backoff: HashSet::new(),
            unanswered: HashSet::new(),
            last_repo_success: HashMap::new(),
            seeded_at: HashMap::new(),
            samples: HashMap::new(),
            unknown_values_logged: HashSet::new(),
            quota_samples: Vec::new(),
            pr_seed_scheduled_at: HashMap::new(),
            pending_completions: Vec::new(),
            push_triggered_workflows: HashSet::new(),
            monitored_since: HashMap::new(),
            unknown_workflows_requested: HashSet::new(),
            collaborator_list_baseline: None,
            repo_list_fetched: false,
            first_load_pending: false,
            collaborator_list_once: false,
            account_switch_baseline: None,
            recovery_baselines: HashMap::new(),
            deferred_retry_token: None,
            round: None,
            schedule_seeded: false,
            needs_verify: false,
            verify_once: false,
            recheck_pending: false,
            verify_at: None,
            verify_delay: TimeSpan::ZERO,
            startup_rate_limit_pending: false,
            last_cleanup_at: None,
            last_auth_recheck_at: 0,
            offline_probe_delay: tuning::OFFLINE_PROBE_INITIAL,
            last_success_utc: None,
            rate_limit: None,
            toast_pending_since: None,
            deprecated_noticed: false,
            sso_noticed: false,
            last_call_sent: SentWith::default(),
            release_on_publish: HashMap::new(),
            reruns: IndexMap::new(),
            cancels: IndexMap::new(),
            align_once: IndexMap::new(),
            status_loaded: false,
            refresh_started_seq: 0,
            refresh_done_seq: 0,
            refresh_partial: false,
            status_compare: None,
            status_snapshot_at: DateTimeOffset::MIN,
            status_due_at: None,
            status_retrying: false,
            status_sequence_changed: false,
            cli_refresh: None,
            cli_refresh_again: false,
            update_last_check_utc: deps.settings.last_update_check_utc,
            update_last_notified: deps.settings.last_notified_version.clone(),
            update_last_failed_utc: None,
            update_last_eval_at: None,
            update_eval_requested: false,
            update_check_pending: false,
            update_bad_current_logged: false,
            update_last_logged_outcome: None,
        }
    }

    // ── 只看記憶體的查詢 ───────────────────────────────────────────

    pub fn override_of(&self, repo_id: i64) -> RepoOverride {
        self.overrides.get(&repo_id).copied().unwrap_or(RepoOverride::NONE)
    }

    pub fn is_monitored(&self, repo_id: i64) -> bool {
        self.classes.get(&repo_id).is_some_and(|class| class.monitored)
    }

    pub fn state_of(&self, repo_id: i64) -> RepoState {
        self.states.get(&repo_id).cloned().unwrap_or_else(|| RepoState::empty(repo_id))
    }

    /// 最近一次 E4 第 1 頁的 run id；還沒抓過是空的。
    pub fn latest_page_of(&self, repo_id: i64) -> Arc<Vec<i64>> {
        self.latest_page.get(&repo_id).cloned().unwrap_or_default()
    }

    /// 寫入 DB 之後呼叫，下一次讀這個 repo 的資料時重新讀取。
    pub fn invalidate(&mut self, repo_id: i64) {
        self.data.remove(&repo_id);
    }

    pub fn has_problem(&self, repo_id: i64, kind: TargetKind) -> bool {
        self.problems.contains_key(&(repo_id, kind))
    }

    /// 這個目標正在等錯誤狀態的重試（E4／E3 的 404 等完整重抓、權限錯誤與補抓的 404 每小時重試）：全量刷新在重試間隔內不提前送它。
    pub fn is_held_kind(&self, repo_id: i64, kind: TargetKind) -> bool {
        self.pending_404.contains(&(repo_id, kind)) || self.has_problem(repo_id, kind)
    }

    /// 同 [`Self::is_held_kind`]；不屬於任何 repo 的目標（探測）看 [`Self::target_retries`]。
    pub fn is_held(&self, target: &PollTarget) -> bool {
        match target.repo_id {
            Some(repo_id) => self.is_held_kind(repo_id, target.kind),
            None => self.target_retries.contains_key(target),
        }
    }

    /// 這個目標在等錯誤重試時的重試間隔（PermissionRetryInterval／NotFoundRetryInterval，spec §6.1）；沒有在等時是 `None`。
    pub fn retry_interval(&self, target: &PollTarget) -> Option<TimeSpan> {
        match target.repo_id {
            Some(repo_id) => self.problems.get(&(repo_id, target.kind)).map(|problem| problem.retry_interval),
            None => self.target_retries.get(target).copied(),
        }
    }

    /// 這筆 run 有待確認的重跑（第二階段 spec §6.2）：這次執行已受理或結果不確定的重跑（被拒的不算），
    /// 以及重新啟動時從 pending_reruns 讀回的；看到新的 attempt、放棄、E6 回 404、repo 停止監看或被移除時就不再是。
    pub fn has_pending_rerun(&self, run_id: i64) -> bool {
        self.reruns.contains_key(&run_id)
    }

    pub fn has_post_action(&self, run_id: i64) -> bool {
        self.reruns.contains_key(&run_id) || self.cancels.contains_key(&run_id) || self.align_once.contains_key(&run_id)
    }

    /// 這個 repo 有待確認操作的 run（都是 E6 的對象，`ensure_run_details` 和 P1 的對象取聯集）。
    pub fn post_action_run_ids(&self, repo_id: i64) -> IndexSet<i64> {
        let reruns = self.reruns.iter().filter(|(_, rerun)| rerun.repo_id == repo_id).map(|(run_id, _)| *run_id);
        let cancels = self.cancels.iter().filter(|(_, cancel)| cancel.repo_id == repo_id).map(|(run_id, _)| *run_id);
        let align = self.align_once.iter().filter(|(_, repo)| **repo == repo_id).map(|(run_id, _)| *run_id);
        reruns.chain(cancels).chain(align).collect()
    }

    /// 操作後追蹤的 E6：切到自動更新的「暫停」時不移出排程（§6.2）。
    pub fn is_post_action_target(&self, target: &PollTarget) -> bool {
        target.kind == TargetKind::RunDetail && target.item_id.is_some_and(|run_id| self.has_post_action(run_id))
    }

    /// 重跑確認的 E6：不套用鎖定下限（§6.2）。
    pub fn is_rerun_confirmation(&self, target: &PollTarget) -> bool {
        target.kind == TargetKind::RunDetail && target.item_id.is_some_and(|run_id| self.has_pending_rerun(run_id))
    }
}

/// repo 重新分類的原因，決定首輪時間界線 T0（spec §9.3）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClassifyCause {
    /// 完整重抓、探測、workflow 清單、stale 首次檢查：T0 是程式啟動時間。
    Discovery,
    /// 新的 push 讓 repo 從略過轉成監看：T0 是觸發的 pushed_at。
    Push,
    /// 你的操作（取消靜音、強制納入、改設定）：T0 是操作時間。
    User,
}

/// 一個 repo 在 DB 裡的 run、attempt、workflow、PR，已經組成追蹤規則要的輸入。
///
/// `tracking.repo` 與 `tracking.open_pull_requests` 不是 DB 的內容：前者是目前的 repo，後者在 PR 追蹤停用時是 `None`。
/// `MonitorEngine::data` 每次都先確認這兩個和目前的狀態一致，所以拿到的一定是最新的（C# 版每次呼叫 `TrackingInput` 重新組）。
#[derive(Clone, Debug)]
pub(crate) struct RepoData {
    pub tracking: RepoTrackingInput,
    /// DB 裡的 PR 清單；PR 追蹤停用時照樣有值。
    pub pull_requests: Vec<PullRequestInfo>,
}

impl RepoData {
    pub fn runs(&self) -> &[Arc<RunInfo>] {
        &self.tracking.runs
    }

    pub fn attempts(&self, run_id: i64) -> &[RunAttemptRecord] {
        self.tracking.attempts_by_run.get(&run_id).map(Vec::as_slice).unwrap_or_default()
    }

    pub fn workflows(&self) -> &[WorkflowInfo] {
        &self.tracking.workflows
    }
}

/// 一個目標的問題。
#[derive(Clone)]
pub(crate) struct Problem {
    /// 產生 repo 管理頁顯示的問題的方法（依語言，換語言時重建）；`None` 時只等重試、不顯示。
    pub note: Option<LanguageText>,
    /// 這個目標之後多久重試一次。
    pub retry_interval: TimeSpan,
}

/// 一次完成觀察與它的時間界線（觀察當下就決定，spec §9.1「在完成觀察的那一刻判斷」）。
#[derive(Clone, Debug)]
pub(crate) struct PendingCompletion {
    pub observation: CompletionObservation,
    pub baseline: DateTimeOffset,
    /// 等這個 repo 的 E7 回來才規劃（失敗的 pull_request 事件 run，本地 PR 清單還沒有它的分支）。
    pub awaiting_pull_requests: bool,
    /// 規劃時用當下的追蹤鍵重新判斷是否追蹤中（等過 E7 的觀察）。
    pub recheck_tracking: bool,
}

/// 一個 core 額度樣本（spec §6.4 低額度拉長：取 `QUOTA_SAMPLE_WINDOW` 內、同一個 reset 視窗的最小 remaining）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct QuotaSample {
    pub at: i64,
    pub remaining: i32,
    pub limit: i32,
    pub reset: Option<i64>,
}

/// 一輪完整重抓（清單 A 全部分頁，需要時再抓清單 B），一頁一個步驟（spec §5.3）。
#[derive(Debug)]
pub(crate) struct RepoListRound {
    /// 這一輪要接著抓清單 B；開啟 repo 管理頁時可以在清單 A 抓完之前補上（spec §5.1）。
    pub include_collaborators: bool,
    pub on_collaborator_list: bool,
    pub fetched_collaborators: bool,
    pub current_url: String,
    pub visited: HashSet<String>,
    pub list_a: Vec<RepoInfo>,
    pub list_b: Vec<RepoInfo>,
    pub entries: Vec<HttpCacheEntry>,

    /// 這一輪回 200 的分頁裡每個 repo 的 permissions.push（第二階段 spec §4.1），一輪結束時和 repo 同一個交易寫入。
    /// 回 304 的分頁沒有內容，裡面的 repo 不在這裡（不確定，保留資料庫原本的值）。
    pub can_push: HashMap<i64, Option<bool>>,

    /// 所有分頁都成功；`false` 時不計消失（spec §5.4）。
    pub complete: bool,
}

impl RepoListRound {
    /// `first_url`：清單 A 的第 1 頁（`GitHubApi::repo_list_url`）；算已經看過，Link 指回它就停。
    pub fn new(include_collaborators: bool, first_url: String) -> Self {
        Self {
            include_collaborators,
            on_collaborator_list: false,
            fetched_collaborators: false,
            visited: HashSet::from([first_url.clone()]),
            current_url: first_url,
            list_a: Vec::new(),
            list_b: Vec::new(),
            entries: Vec::new(),
            can_push: HashMap::new(),
            complete: true,
        }
    }

    /// 合併一頁的 push 權限。同一個 repo 在這一輪出現兩次（分頁途中排序變動、清單 A 與 B 都有）時，
    /// 不確定（`None`）不蓋掉這一輪已經讀到的值。
    pub fn add_can_push(&mut self, page: &HashMap<i64, Option<bool>>) {
        for (repo_id, can_push) in page {
            if can_push.is_some() || !self.can_push.contains_key(repo_id) {
                self.can_push.insert(*repo_id, *can_push);
            }
        }
    }
}

/// 一次命令列刷新：序號、開始的單調時間戳，與全量刷新排入、還沒處理完的目標。
#[derive(Debug)]
pub(crate) struct CliRefreshBatch {
    pub seq: i64,
    pub started_at: i64,
    pub remaining: HashSet<PollTarget>,
}

/// 待確認的重跑（§6.2 第 1 點）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct RerunTracking {
    pub run_id: i64,
    pub repo_id: i64,
    /// 送出前（確認對話框上）的 run_attempt；看到更大的值才算重跑開始。
    pub previous_attempt: i32,
    /// 送出的 UTC 時間（pending_reruns 的 requested_at），重建資料庫時寫回。
    pub requested_at_utc: DateTimeOffset,
    /// 送出時的單調時間戳；重新啟動後讀回的是 `None`（不能跨程序比較，視為已超過 `RERUN_CONFIRM_TIMEOUT`）。
    pub sent_timestamp: Option<i64>,
    /// 送出之後收到幾次 E6 回應（200 或 304）。
    pub responses: i32,
    /// 結束時自動「完成時通知我」（§8.1）。
    pub notify: bool,
    /// 連續幾輪完整清單之後 repo 都不在 [`StepState::repos`]。
    pub missing_rounds: i32,
}

/// 取消中的 run（§6.3）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct CancelTracking {
    pub repo_id: i64,
    /// 取消受理的 UTC 時間，給 App 顯示用。
    pub accepted_at_utc: DateTimeOffset,
    /// 取消受理時的單調時間戳：強制取消的出現時機與追蹤間隔都用它算（§6.4）。
    pub accepted_timestamp: i64,
    /// 已經送出強制取消。
    pub force_sent: bool,
}

impl CancelTracking {
    /// 給 App 的取消中資訊（快照與每一列的可操作性）。
    pub const fn info(&self) -> CancellingInfo {
        CancellingInfo { accepted_at_utc: self.accepted_at_utc, force_sent: self.force_sent }
    }
}

/// 通知去重（spec §9.2）：cache.db 的 notified 表，加上這次執行寫過的去重鍵。執行中重建資料庫後 notified 是空的，
/// 界線仍是程式啟動時間（spec §9.3），重建前已經通知或記過 suppressed 的完成觀察靠記憶體裡的這份紀錄擋下，不重發。
/// 只在步驟裡使用；鎖只是為了滿足 [`NotifiedStore`] 的 `Sync`。
pub(crate) struct SessionNotifiedStore {
    store: Arc<CacheRepository>,
    written: Mutex<HashSet<(i64, i32, String)>>,
}

impl SessionNotifiedStore {
    pub fn new(store: Arc<CacheRepository>) -> Self {
        Self { store, written: Mutex::default() }
    }
}

impl NotifiedStore for SessionNotifiedStore {
    fn contains(&self, run_id: i64, run_attempt: i32, conclusion: &str) -> Result<bool> {
        if self.written.lock().contains(&(run_id, run_attempt, conclusion.to_owned())) {
            return Ok(true);
        }
        self.store.contains(run_id, run_attempt, conclusion)
    }

    fn add(
        &self,
        run_id: i64,
        run_attempt: i32,
        conclusion: &str,
        kind: Option<NotificationKind>,
        suppressed: bool,
        at: DateTimeOffset,
    ) -> Result<()> {
        // 先寫 DB：寫入失敗時這一筆留到之後重試（plan_pending_completions），不能先記成已經處理過。
        self.store.add(run_id, run_attempt, conclusion, kind, suppressed, at)?;
        self.written.lock().insert((run_id, run_attempt, conclusion.to_owned()));
        Ok(())
    }
}

// ── 兩條工作共用 ──────────────────────────────────────────────────

/// 輪詢的步驟與使用者操作都會讀寫的狀態，以及從任何執行緒都能呼叫的 `tick`、`post` 用到的部分。
pub(crate) struct SharedState {
    pub commands: Mutex<VecDeque<EngineCommand>>,
    pub user_effects: Mutex<VecDeque<UserEffect>>,

    /// 節流器的 `time_until_allowed` 與 `record_sent` 一律在這把鎖裡成對呼叫（spec §6.3）。
    pub throttle_gate: Mutex<()>,

    /// 橫幅欄位與全域暫停的註記：輪詢與使用者操作都可能寫入（限流、未預期例外）。
    pub banners: Mutex<Banners>,

    /// `note_if_unauthorized` 與 `try_mark_verified` 的鎖：兩條工作都會用。
    pub verify: Mutex<UnauthorizedLog>,

    /// 送出中的 run、寫入代號與被拒的停用：使用者操作會寫、建立快照時會讀（第二階段 spec §5.3）。
    pub writes: Mutex<WriteLedger>,

    /// 引擎的生命週期：釋放時取消，連結進每一個操作。
    pub lifetime: CancellationToken,

    pub wake: Mutex<WakeSignal>,
    pub last_tick: AtomicI64,
    pub sleep_gap_detected: AtomicBool,

    /// 正在等節流器的使用者操作有幾個；大於 0 時輪詢讓路。用 [`UserWaiting`] 增減。
    pub user_waiting: AtomicI32,

    pub started: AtomicBool,
    pub disposed: AtomicBool,

    /// 某次讀寫 cache.db 回報損毀（任何一條工作都可能遇到），交給下一次 `recover_database_if_needed` 改名重建（spec §15）。
    /// 步驟的開頭與結尾各呼叫一次：步驟開頭或中途發現的在同一步結尾重建，步驟結尾的重建裡或之後才發現的在下一個步驟開頭；
    /// 其他工作回報的由迴圈接下來最先呼叫的那一次重建（正在跑的那一步結尾，或下一個步驟開頭）。
    /// 初始化讀 DB 時發現的當場重建（`try_load_database`）。改名重建還在退避中時（改名失敗，或連續改名重建達到
    /// `REBUILDS_BEFORE_BACKOFF` 次之後又讀到損毀），等到重試的時間才重建。
    pub database_corrupt: AtomicBool,

    /// 改名重建失敗（例如另一個程式開著 cache.db），或連續改名重建達到 `REBUILDS_BEFORE_BACKOFF` 次之後又讀到損毀而退避之後，
    /// 下一次重試的單調時間戳；沒有在等重試時是 [`NO_RECOVERY_RETRY`]。改名重建成功時清掉（又讀到損毀而退避時再排上）。
    /// 任何一條工作都會讀（`report_unexpected`）。
    pub recover_retry_at: AtomicI64,

    /// 最後一份已發布快照的 [`MonitorSnapshot::sequence`]（還沒發布過是 0）。只在步驟裡加 1；其他工作只讀。
    pub snapshot_sequence: AtomicI64,

    /// 重建資料庫成功的次數（改名保留或丟棄都算）。步驟裡加 1，步驟外的測試會讀。
    pub database_rebuild_count: AtomicI64,

    pub loop_task: Mutex<Option<JoinHandle<()>>>,

    /// 給使用者操作讀的查表；取一份（複製幾個 `Arc`）之後就不再拿著鎖。
    pub lookups: Mutex<Lookups>,

    pub settings: Mutex<EngineSettings>,

    /// 檢查新版本的開關。C# 版直接讀 App 正在編輯的設定物件，所以按下儲存之後就不會再有新請求、進行中的結果也會丟棄；
    /// Rust 版的設定是複本，由 `post` 在收到 [`EngineCommand::SettingsChanged`] 的當下（排進佇列之前）更新，效果相同。
    pub check_for_updates: AtomicBool,

    pub version_error: AtomicBool,

    /// 只在步驟裡寫；寫入權限的判斷（`global_block`，使用者操作也會呼叫）會讀。
    pub account: Mutex<Option<Arc<AccountInfo>>>,

    /// 最近一次 API 回應的 X-OAuth-Scopes 判讀與送出用的 token 的識別（第二階段 spec §4.1）；還沒有任何回應時是 `None`。
    pub scopes: Mutex<Option<ScopeObservation>>,

    /// 記憶體裡的 push 權限（第二階段 spec §4.1），內容和 repo_permissions 表裡這個帳號的資料列相同；整份替換、不改內容。
    /// 不知道帳號，或讀 DB 失敗時是 `None`（全部不確定）。
    pub push_permissions: Mutex<Option<Arc<PushPermissions>>>,

    /// 上一次發布的快照：改名重建失敗或重建後仍損毀、還在等重試時沿用它的內容（不讀 DB）；App 也可以隨時讀。
    pub last_snapshot: Mutex<Option<Arc<MonitorSnapshot>>>,

    pub snapshot_handlers: Handlers<Arc<MonitorSnapshot>>,
    pub toast_handlers: Handlers<ToastContent>,
    pub update_check_handlers: Handlers<UpdateCheckRecord>,
}

/// 事件的處理常式；在引擎的執行緒上依登記順序同步呼叫。
pub(crate) type Handlers<T> = Mutex<Vec<Arc<dyn Fn(&T) + Send + Sync>>>;

impl SharedState {
    pub fn new(settings: &AppSettings) -> Self {
        Self {
            commands: Mutex::default(),
            user_effects: Mutex::default(),
            throttle_gate: Mutex::default(),
            banners: Mutex::default(),
            verify: Mutex::default(),
            writes: Mutex::default(),
            lifetime: CancellationToken::new(),
            wake: Mutex::new(WakeSignal::new()),
            last_tick: AtomicI64::new(NO_TICK),
            sleep_gap_detected: AtomicBool::new(false),
            user_waiting: AtomicI32::new(0),
            started: AtomicBool::new(false),
            disposed: AtomicBool::new(false),
            database_corrupt: AtomicBool::new(false),
            recover_retry_at: AtomicI64::new(NO_RECOVERY_RETRY),
            snapshot_sequence: AtomicI64::new(0),
            database_rebuild_count: AtomicI64::new(0),
            loop_task: Mutex::default(),
            lookups: Mutex::default(),
            settings: Mutex::new(EngineSettings::from(settings)),
            check_for_updates: AtomicBool::new(settings.check_for_updates),
            version_error: AtomicBool::new(false),
            account: Mutex::default(),
            scopes: Mutex::default(),
            push_permissions: Mutex::default(),
            last_snapshot: Mutex::default(),
            snapshot_handlers: Mutex::default(),
            toast_handlers: Mutex::default(),
            update_check_handlers: Mutex::default(),
        }
    }
}

/// 使用者操作讀的不可變查表。
#[derive(Clone, Default)]
pub(crate) struct Lookups {
    pub repos: Arc<HashMap<i64, Arc<RepoInfo>>>,

    /// 可操作性查表（第二階段 spec §5.3）：發布快照時換成那一份快照的 [`MonitorSnapshot::actions`]。
    pub actions: Arc<HashMap<i64, RunActions>>,

    /// 只給寫入再檢查用的 run 狀態查表（`build_snapshot` 的第二份結果）：不算送出中、沒有共通條件，
    /// 四個動作的 run 狀態類原因不會被蓋掉。和 `actions` 在同一次換掉。`carry_over` 沿用、`memory_snapshot` 清空，同快照的 `actions`。
    pub run_states: Arc<HashMap<i64, RunActions>>,
}

/// 引擎用到的設定值。比對「哪些設定變了」用上一份。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EngineSettings {
    pub language: AppLanguage,
    pub include_forks: bool,
    pub include_collaborator_repos: bool,
    pub refresh_mode: RefreshMode,
    pub auth_mode: AuthMode,
    pub ignore_gh_token_env: bool,
    pub notify_tracked_failure: bool,
    pub notify_my_run_success: bool,
    pub notify_watched_run_done: bool,
    pub failure_toast_seconds: i32,
    pub success_toast_seconds: i32,
    pub log_tail_lines: i32,
    pub allow_write_actions: bool,
}

/// 範圍外的值（App 沒有先 `normalized` 時）改用預設值，同 [`AppSettings::normalized`] 的規則。
impl From<&AppSettings> for EngineSettings {
    fn from(settings: &AppSettings) -> Self {
        let settings = settings.clone().normalized();
        Self {
            language: settings.language,
            include_forks: settings.include_forks,
            include_collaborator_repos: settings.include_collaborator_repos,
            refresh_mode: settings.refresh_mode,
            auth_mode: settings.auth_mode,
            ignore_gh_token_env: settings.ignore_gh_token_env,
            notify_tracked_failure: settings.notify_tracked_failure,
            notify_my_run_success: settings.notify_my_run_success,
            notify_watched_run_done: settings.notify_watched_run_done,
            failure_toast_seconds: settings.failure_toast_seconds,
            success_toast_seconds: settings.success_toast_seconds,
            log_tail_lines: settings.log_tail_lines,
            allow_write_actions: settings.allow_write_actions,
        }
    }
}

// ── 橫幅 ──────────────────────────────────────────────────────────

/// 橫幅的狀態。文字一律在鎖裡才依語言組（見 `set_notice`、`pause_all`）。
#[derive(Default)]
pub(crate) struct Banners {
    pub pause: Option<PauseBanner>,
    pub deprecated: Option<Notice>,
    pub database: Option<Notice>,
    pub unexpected: Option<Notice>,

    /// 已經發布過幾次快照；一次性提示記下它發生在第幾次之前，用來判斷哪一則比較新。
    pub publish_window: i64,

    /// 全域暫停已經在 api.log 記過開始，還沒記結束（spec §14.4）。
    pub pause_noted: bool,
}

impl Banners {
    /// 換語言：記住的文字用新的語言重建，保留原本的 `notice_id` 與恢復時間。`local_time` 把時刻換成 `HH:mm`。
    pub fn rebuild_texts(&mut self, language: AppLanguage, local_time: impl Fn(DateTimeOffset) -> String) {
        if let Some(pause) = &mut self.pause {
            pause.banner.text = pause.text.format(&local_time(pause.until), language);
        }
        for notice in [&mut self.deprecated, &mut self.database, &mut self.unexpected].into_iter().flatten() {
            notice.banner.text = (notice.text)(language);
        }
    }

    pub fn slot(&mut self, kind: NoticeKind) -> &mut Option<Notice> {
        match kind {
            NoticeKind::Deprecated => &mut self.deprecated,
            NoticeKind::Database => &mut self.database,
            NoticeKind::Unexpected => &mut self.unexpected,
        }
    }
}

/// 全域暫停的橫幅。
pub(crate) struct PauseBanner {
    pub banner: BannerInfo,
    pub until: DateTimeOffset,
    /// 產生 `banner` 文字的方法：換語言時用它重建。
    pub text: PauseText,
}

/// 全域暫停的原因，決定橫幅的文字（C# 版是一個依語言與恢復時間產生文字的委派）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PauseText {
    PrimaryLimit,
    SecondaryLimitWithRetryAfter,
    SecondaryLimitWithoutRetryAfter { level: i32, persistent: bool },
    ForbiddenBurst,
}

impl PauseText {
    pub const fn banner_kind(self) -> BannerKind {
        match self {
            Self::PrimaryLimit => BannerKind::PrimaryLimit,
            Self::SecondaryLimitWithRetryAfter
            | Self::SecondaryLimitWithoutRetryAfter { .. }
            | Self::ForbiddenBurst => BannerKind::SecondaryLimit,
        }
    }

    /// `until`：預定恢復的本地時間，`HH:mm`。
    pub fn format(self, until: &str, language: AppLanguage) -> String {
        match self {
            Self::PrimaryLimit => engine_text::primary_limit(until, language),
            Self::SecondaryLimitWithRetryAfter => engine_text::secondary_limit_with_retry_after(until, language),
            Self::SecondaryLimitWithoutRetryAfter { level, persistent } => {
                engine_text::secondary_limit_without_retry_after(level, persistent, until, language)
            }
            Self::ForbiddenBurst => engine_text::forbidden_burst(until, language),
        }
    }
}

/// 一次性的提示（Deprecation、執行中重建資料庫、未預期例外）：發生時建立一次，之後的快照沿用同一則（換語言時才換成新的文字）。
#[derive(Clone)]
pub(crate) struct Notice {
    pub banner: BannerInfo,
    /// 發生時已經發布過幾次快照，比較哪一則比較新用。
    pub window: i64,
    /// 產生橫幅文字的方法（依語言）。
    pub text: LanguageText,
}

/// 哪一種一次性提示；同一種只留最新的一則。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoticeKind {
    Deprecated,
    Database,
    Unexpected,
}

impl NoticeKind {
    pub const fn banner_kind(self) -> BannerKind {
        match self {
            Self::Deprecated => BannerKind::Deprecated,
            Self::Database => BannerKind::DatabaseRecovered,
            Self::Unexpected => BannerKind::UnexpectedError,
        }
    }
}

// ── 請求 ──────────────────────────────────────────────────────────

/// 一次 API 呼叫的結果中，引擎判斷時需要的部分（不含內容）。
#[derive(Clone, Debug)]
pub(crate) struct Outcome {
    pub kind: ApiOutcome,
    pub status_code: i32,
    pub insufficient_permission: bool,
    pub accepted_permissions: Option<String>,
    pub accepted_oauth_scopes: Option<String>,
    pub message: Option<String>,
}

impl<T> From<&ApiResult<T>> for Outcome {
    fn from(result: &ApiResult<T>) -> Self {
        Self {
            kind: result.outcome,
            status_code: result.status_code,
            insufficient_permission: result.insufficient_permission,
            accepted_permissions: result.accepted_permissions.clone(),
            accepted_oauth_scopes: result.accepted_oauth_scopes.clone(),
            message: result.message.clone(),
        }
    }
}

/// 一個請求送出時用的 token，與送出之前已經收到過幾次 401（送出時的 401 序號）。
#[derive(Clone, Default)]
pub(crate) struct SentWith {
    pub token: Token,
    pub unauthorized_seen: i64,
}

/// 不印出 token（spec §13.4）。
impl fmt::Debug for SentWith {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SentWith").field("unauthorized_seen", &self.unauthorized_seen).finish_non_exhaustive()
    }
}

/// 這次執行收到的 401。沒有實作 `Debug`：鍵是 token。
#[derive(Default)]
pub(crate) struct UnauthorizedLog {
    /// 這次執行收到過幾次 401，也是每一次 401 的序號。
    pub seen: i64,

    /// 每把 token 最近一次收到 401 時的序號：E1 回 200 時只看送出用的那一把，
    /// 別的 token（例如已經換掉的舊 token）遲到的 401 不影響這次驗證。只放在記憶體、不印出（spec §13.4）；
    /// 筆數是這次執行收到過 401 的不同 token 數，每一把都來自你的設定或 gh 登入，數量很少。
    pub at: HashMap<Arc<str>, i64>,
}

// ── 寫入權限與送出中 ──────────────────────────────────────────────

#[derive(Default)]
pub(crate) struct WriteLedger {
    /// 送出中的 run：run id → 這次寫入的代號。
    pub in_flight: HashMap<i64, i64>,

    /// 最後發出的寫入代號。
    pub last_call_id: i64,

    /// 收到「權限不足」的 403 而停用寫入的 repo：repo id → 送出時那把 token 的識別（第二階段 spec §4.3）。
    /// 只在記憶體；識別不是目前 token 的不算（token 改變就等於清除），按「檢查連線」時清空。
    pub denied: HashMap<i64, TokenIdentity>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScopeObservation {
    /// 送出這個請求的 token 的識別；沒有 token 時是 `None`。
    pub token_id: Option<TokenIdentity>,
    /// X-OAuth-Scopes 有值但不含 repo；標頭不存在或值是空的（不確定）是 `false`。
    pub lacks_repo_scope: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct PushPermissions {
    /// 讀到這些值的帳號；不是目前的帳號時整份當成不確定。
    pub user_id: i64,
    /// 讀到值的 repo；不在表裡的是不確定。
    pub can_push: HashMap<i64, bool>,
}

/// 一次寫入的參數。
#[derive(Clone, Copy, Debug)]
pub(crate) struct WriteRequest {
    pub action: WriteAction,
    pub repo_id: i64,
    pub run_id: i64,
    /// 確認對話框上顯示的那一次嘗試。
    pub expected_attempt: i32,
}

/// 送出前檢查的結果。
#[derive(Clone, Debug)]
pub(crate) enum WriteCheck {
    /// 不能送：原因，以及 `Unavailable` 時第二階段 spec §7 的原因代碼。
    Stop(NotSentReason, Option<ActionBlock>),
    /// 可以送；帶這時查到的 repo。
    Ready(Arc<RepoInfo>),
}

/// 一次寫入的進度：只在這次 `send_write` 裡依序讀寫，不和其他工作共用。
pub(crate) struct WriteProgress<'a> {
    /// 已經拿到的使用者操作那一條；結束時歸還。
    pub slot: Option<SemaphorePermit<'a>>,

    /// 請求可能已經被伺服器執行：收到 401 以外的回應，或寫入那一層丟出取消以外的錯誤（分不出是不是交給傳輸層之後才發生，
    /// 保守當成可能已經送出）。
    pub may_have_executed: bool,

    /// 最後一次放行時查到的 repo：送出用的是當時最新的名稱。
    pub repo: Option<Arc<RepoInfo>>,

    /// 最後一次放行（送出）的 UTC 時間。
    pub sent_at_utc: DateTimeOffset,

    /// 最後一次放行（送出）的單調時間戳。
    pub sent_timestamp: i64,
}

impl WriteProgress<'_> {
    pub const fn new() -> Self {
        Self { slot: None, may_have_executed: false, repo: None, sent_at_utc: DateTimeOffset::MIN, sent_timestamp: 0 }
    }

    pub fn released(&mut self, repo: Arc<RepoInfo>, sent_at_utc: DateTimeOffset, sent_timestamp: i64) {
        self.repo = Some(repo);
        self.sent_at_utc = sent_at_utc;
        self.sent_timestamp = sent_timestamp;
    }
}

/// 一筆有回應的寫入交給下一步的內容（第二階段 spec §6.2 第 1 點）；步驟依動作與結果記進操作後追蹤（`record_post_action`）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingAction {
    pub run_id: i64,
    pub repo_id: i64,
    pub action: WriteAction,
    pub outcome: WriteOutcome,
    /// 送出前（確認對話框上）的 run_attempt。
    pub previous_attempt: i32,
    pub sent_at_utc: DateTimeOffset,
    /// 送出時的單調時間戳。
    pub sent_timestamp: i64,
}

// ── 使用者操作 ────────────────────────────────────────────────────

/// 使用者操作的失敗。
#[derive(Debug)]
pub(crate) enum UserCallError {
    /// 進行中遇到要停下的原因（未登入、版本錯誤）；內容就是回給 App 的文字（C# 的 `UserOperationStoppedException`）。
    Stopped(String),
    Failed(CoreError),
}

impl From<CoreError> for UserCallError {
    fn from(error: CoreError) -> Self {
        Self::Failed(error)
    }
}

pub(crate) type UserResult<T> = std::result::Result<T, UserCallError>;

/// 使用者操作在等節流器的期間拿著它：輪詢讓路；放掉時不再讓路，並喚醒迴圈（C# 版的 `Increment` 與 `finally`）。
/// 用解構來做，中途失敗或 panic 也一定會歸還，否則輪詢會永遠停在讓路。
pub(crate) struct UserWaiting<'a>(&'a MonitorEngine);

impl<'a> UserWaiting<'a> {
    pub fn enter(engine: &'a MonitorEngine) -> Self {
        engine.shared.user_waiting.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Self(engine)
    }
}

impl Drop for UserWaiting<'_> {
    fn drop(&mut self) {
        self.0.shared.user_waiting.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        self.0.wake();
    }
}
