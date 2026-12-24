//! 所有可調的數值集中在這裡（Tuning.cs；spec 附錄 B，第二階段新增的見第二階段 spec 附錄 A），程式其他地方不寫 magic number。
//! 「需求」「官方」標示來源；「設計選擇」是自訂值，可以改。

use crate::time::TimeSpan;

// ── API ───────────────────────────────────────────────────────────
pub const API_BASE_URL: &str = "https://api.github.com";
pub const API_HOST: &str = "api.github.com";
pub const WEB_HOST: &str = "github.com";
/// 固定送出的 X-GitHub-Api-Version（spec §4.1）。
pub const API_VERSION: &str = "2026-03-10";
/// Windows 認證管理員中 PAT 的目標名稱。
pub const CREDENTIAL_TARGET: &str = "IsItGreenYet:github.com";
/// 設計選擇：要大於 GitHub 伺服器端的 10 秒逾時。
pub const HTTP_TIMEOUT: TimeSpan = TimeSpan::from_secs(30);
/// 設計選擇：job log 可能有數 MB。
pub const LOG_DOWNLOAD_TIMEOUT: TimeSpan = TimeSpan::from_secs(120);
pub const MAX_REDIRECTS: i32 = 3;
/// 官方預設值；PR 分支補抓也用這個值。
pub const RUNS_PAGE_SIZE: i32 = 30;
/// 官方上限。
pub const LIST_PAGE_SIZE: i32 = 100;
/// 設計選擇：排除 fork 同名分支與 PR 事件的 run 後仍有餘裕。
pub const SEED_PAGE_SIZE: i32 = 5;
/// 需求範例 `Commit dcf27ad`。
pub const SHORT_SHA_LENGTH: usize = 7;

// ── 輪詢間隔（spec §6.2）────────────────────────────────────────────
pub const PROBE_INTERVAL: TimeSpan = TimeSpan::from_secs(30);
pub const ACTIVE_REPO_INTERVAL: TimeSpan = TimeSpan::from_secs(15);
pub const QUIET_DIVISOR: f64 = 30.0;
pub const QUIET_MIN: TimeSpan = TimeSpan::from_secs(30);
pub const QUIET_MAX: TimeSpan = TimeSpan::from_secs(300);
pub const LOCKED_MIN_INTERVAL: TimeSpan = TimeSpan::from_secs(300);
pub const REPO_LIST_REFRESH: TimeSpan = TimeSpan::from_secs(3600);
pub const WORKFLOWS_REFRESH: TimeSpan = TimeSpan::from_secs(3600);
pub const PULL_LIST_TTL: TimeSpan = TimeSpan::from_secs(1800);
pub const PULL_LIST_TTL_ACTIVE: TimeSpan = TimeSpan::from_secs(300);
pub const SEED_RECHECK: TimeSpan = TimeSpan::from_secs(3600);
/// 設計選擇：算成失敗的鍵，最後結論裡最新的那筆失敗不在最近一次 E4 第 1 頁時，隔這麼久用 E6 重查一次；
/// 在 GitHub 上被刪掉的要靠 E6 回 404 才會發現（規格沒有這一項，見 docs/spec-deviations.md）。
pub const FAILING_RUN_RECHECK: TimeSpan = TimeSpan::from_secs(3600);
pub const STALE_REPO_DAYS: i64 = 90;

// ── 節流（spec §6.3）───────────────────────────────────────────────
pub const MAX_CONCURRENT_POLLING: usize = 1;
pub const MAX_CONCURRENT_USER: usize = 1;
pub const MAX_CONCURRENT_REQUESTS: usize = MAX_CONCURRENT_POLLING + MAX_CONCURRENT_USER;
pub const MAX_REQUESTS_PER_MINUTE: usize = 60;
pub const REQUEST_WINDOW: TimeSpan = TimeSpan::from_secs(60);
pub const PRIORITY_AGING_STEP: TimeSpan = TimeSpan::from_secs(60);

// ── 額度與退避（spec §6.4）─────────────────────────────────────────
pub const LOW_QUOTA_RATIO: f64 = 0.25;
pub const QUOTA_SAMPLE_WINDOW: TimeSpan = TimeSpan::from_secs(60);
pub const STRETCH_MIN: f64 = 2.0;
pub const STRETCH_MAX: f64 = 8.0;
pub const RATE_LIMIT_RESET_MARGIN: TimeSpan = TimeSpan::from_secs(5);
pub const MIN_RATE_LIMIT_WAIT: TimeSpan = TimeSpan::from_secs(60);
/// 設計選擇：全域暫停的上限，1 小時的額度視窗加 10 分鐘餘裕。reset 或 retry-after 異常大時才用得到：
/// 到期後多送一個請求，還在限流就再暫停。規格 §6.4 第 1 列沒有上限（docs/spec-deviations.md）。
pub const MAX_RATE_LIMIT_WAIT: TimeSpan = TimeSpan::from_mins(70);
pub const SECONDARY_BACKOFF_INITIAL: TimeSpan = TimeSpan::from_secs(60);
pub const SECONDARY_BACKOFF_MAX: TimeSpan = TimeSpan::from_secs(960);
pub const SECONDARY_BACKOFF_PERSISTENT_LEVEL: i32 = 5;
pub const REPO_ERROR_BACKOFF_MAX: TimeSpan = TimeSpan::from_secs(600);
/// 設計選擇：cache.db 兩次改名重建相隔不到這個時間才算連續（`MonitorEngine` 的改名重建退避）。
/// 是退避上限（`RepoErrorBackoffMax`，k = 1）的兩倍：退避到上限之後的重試仍算連續，不會把間隔歸零。
/// 必須排在 `RepoErrorBackoffMax` 之後：靜態欄位依序初始化。
pub const REBUILD_STREAK_WINDOW: TimeSpan = TimeSpan::from_ticks(REPO_ERROR_BACKOFF_MAX.ticks() * 2);
/// 設計選擇：cache.db 損毀時最多留幾份編號備份（`DatabaseInitializer`）；滿了改存固定檔名的 latest 並覆寫，所以總量最多這個值加 1，共 6 份（舊版留下的編號備份也算名額、不會自動清除，所以總量可能更多）。
/// 每份的大小是當時的 cache.db 加附屬檔。可能有靜音或強制納入設定的資料庫才佔名額；持續損毀時這個程序自己重建、沒有設定的檔直接丟棄，不佔名額。
pub const MAX_CORRUPT_BACKUPS: usize = 5;
pub const PERMISSION_RETRY_INTERVAL: TimeSpan = TimeSpan::from_secs(3600);
pub const NOT_FOUND_RETRY_INTERVAL: TimeSpan = TimeSpan::from_secs(3600);
pub const FORBIDDEN_BURST_REPOS: usize = 3;
pub const FORBIDDEN_BURST_WINDOW: TimeSpan = TimeSpan::from_secs(60);
pub const SERVER_ERROR_BADGE_THRESHOLD: i32 = 3;
pub const OFFLINE_THRESHOLD: i32 = 3;
pub const OFFLINE_PROBE_INITIAL: TimeSpan = TimeSpan::from_secs(30);
pub const OFFLINE_PROBE_MAX: TimeSpan = TimeSpan::from_secs(300);
pub const REMOVAL_CONFIRM_ROUNDS: i32 = 2;
pub const STALE_DATA_THRESHOLD: TimeSpan = TimeSpan::from_secs(3600);

// ── 認證（spec §13）─────────────────────────────────────────────────
pub const GH_TIMEOUT: TimeSpan = TimeSpan::from_secs(10);
pub const AUTH_RECHECK_INTERVAL: TimeSpan = TimeSpan::from_secs(300);

// ── 耗時與預估（spec §8）────────────────────────────────────────────
pub const ETA_SAMPLE_SIZE: usize = 10;
pub const ETA_MIN_SAMPLES: usize = 3;
pub const DURATION_SAMPLES_KEPT: usize = 20;

// ── 通知（spec §9）─────────────────────────────────────────────────
pub const NOTIFICATION_MERGE_WINDOW: TimeSpan = TimeSpan::from_secs(2);
pub const FAILURE_TOAST_SECONDS: i32 = 12;
pub const SUCCESS_TOAST_SECONDS: i32 = 5;
pub const FAILURE_TOAST_MIN_SECONDS: i32 = 3;
pub const FAILURE_TOAST_MAX_SECONDS: i32 = 120;
pub const SUCCESS_TOAST_MIN_SECONDS: i32 = 2;
pub const SUCCESS_TOAST_MAX_SECONDS: i32 = 60;
pub const SUMMARY_TOAST_MAX_LINES: usize = 5;

// ── 畫面（spec §10）─────────────────────────────────────────────────
pub const REORDER_FREEZE_MAX: TimeSpan = TimeSpan::from_secs(30);
pub const JUST_NOW_THRESHOLD: TimeSpan = TimeSpan::from_secs(60);
pub const RELATIVE_TIME_WINDOW: TimeSpan = TimeSpan::from_secs(3600);
pub const RELATIVE_TEXT_REFRESH: TimeSpan = TimeSpan::from_secs(30);
pub const ELAPSED_REFRESH: TimeSpan = TimeSpan::from_secs(1);
pub const ENGINE_TICK: TimeSpan = TimeSpan::from_secs(1);
pub const SLEEP_GAP_THRESHOLD: TimeSpan = TimeSpan::from_secs(120);
pub const LOG_TAIL_LINES: i32 = 200;
pub const LOG_TAIL_LINES_MIN: i32 = 20;
pub const LOG_TAIL_LINES_MAX: i32 = 5000;
pub const CLIPBOARD_RETRIES: usize = 3;
pub const CLIPBOARD_RETRY_DELAY: TimeSpan = TimeSpan::from_millis(100);
pub const ERROR_BANNER_DEDUP_WINDOW: TimeSpan = TimeSpan::from_secs(600);

// ── 日誌與資料（spec §14）───────────────────────────────────────────
pub const API_LOG_MAX_BYTES: i64 = 2 * 1024 * 1024;
pub const API_LOG_KEEP_FILES: i32 = 3;
pub const ERROR_LOG_MAX_BYTES: i64 = 512 * 1024;
pub const RUN_RETENTION_DAYS: i64 = 90;
pub const CLEANUP_INTERVAL: TimeSpan = TimeSpan::from_days(1);
pub const TRACKED_FAILURE_MAX_AGE_DAYS: i64 = 90;

// ── 視窗（spec §10.1、§11.1）────────────────────────────────────────
pub const WINDOW_DEFAULT_WIDTH: f64 = 1000.0;
pub const WINDOW_DEFAULT_HEIGHT: f64 = 640.0;
pub const WINDOW_MIN_WIDTH: f64 = 600.0;
pub const WINDOW_MIN_HEIGHT: f64 = 400.0;
pub const DIALOG_DEFAULT_WIDTH: f64 = 720.0;
pub const DIALOG_DEFAULT_HEIGHT: f64 = 560.0;
pub const DIALOG_MIN_WIDTH: f64 = 480.0;
pub const DIALOG_MIN_HEIGHT: f64 = 360.0;
pub const RESIZE_BORDER: f64 = 6.0;
/// 寬度斷點（spec §10.10）：比的是列內容寬度（清單可用寬度再扣掉每一列的內距與外框），低於這個值就隱藏。
/// 設計選擇：2026-10-26 換成 Consolas 後用測試殼量兩種語言，取上一輪審查那一列偏長的假資料
/// （組織 repo、CI #128、Pull request #17、by octocat、第 2 次嘗試、feature/login-重新整理，另有一列進行中、有 ETA）
/// 在每個狀態不截斷需要的寬度，再多留約一個字（7 DIP）、往上取到 10 的倍數。
/// 進行中那一列的已執行與剩餘時間取 2 位數的分鐘（Elapsed 12m 34s · ~45m left，時間欄比 1 位數寬 14 DIP）：
/// 英文較寬，全部 965、隱藏觸發者 874、再隱藏分支 chip 698。原本依 1 位數（951、860、684）取 960／870／690，
/// 審查回報 2 位數時在斷點之間會截斷。量測數字見 docs/design-notes.md「寬度斷點的量測」。
pub const HIDE_ACTOR_BELOW: f64 = 980.0;
/// 同 `HideActorBelow`。
pub const HIDE_BRANCH_BELOW: f64 = 890.0;
/// 同 `HideActorBelow`。
pub const HIDE_TIME_DETAIL_BELOW: f64 = 710.0;
/// 系統匣連線角標的設計格線邊長，畫的時候依實際大小縮放。系統匣圖示本身用 app.ico 裡和系統小圖示一樣大的那一格。
pub const TRAY_ICON_SIZE: i32 = 32;

// ── 寫入與操作後追蹤（第二階段 spec §3.2、§5.3、§6、§7）──────────────
/// 官方：修改型請求之間至少等 1 秒。只看寫入請求，不影響輪詢（第二階段 spec §3.2）。
pub const MUTATIVE_REQUEST_SPACING: TimeSpan = TimeSpan::from_secs(1);
/// 設計選擇：等使用者操作那一條空出來、加上等節流器放行超過這麼久，就放棄並回「未送出：排隊太久」（第二階段 spec §5.3）。
/// 按下去之後一直顯示「正在送出…」，等更久不如放棄讓你重按。
pub const MUTATIVE_MAX_QUEUE_WAIT: TimeSpan = TimeSpan::from_secs(15);
/// 官方：首次執行後 30 天內才能重跑；從 created_at 起算（第二階段 spec §7.3）。
pub const RERUN_WINDOW_DAYS: i64 = 30;
/// 官方：一個 run 最多重跑 50 次；停用條件是 run_attempt ≥ MaxReruns + 1（第二階段 spec §7.3）。
pub const MAX_RERUNS: i32 = 50;
/// 官方的取消逾時：取消受理超過這麼久仍未完成，才出現強制取消；取消的追蹤間隔也從這時起放慢（第二階段 spec §6.2、§6.4）。
pub const CANCEL_GRACE_BEFORE_FORCE: TimeSpan = TimeSpan::from_mins(5);
/// 設計選擇：重跑送出後超過這麼久，而且已收到至少 `RerunConfirmMinResponses` 次 E6 回應，
/// 還沒看到新的 attempt 就放棄確認（第二階段 spec §6.2）。重跑受理後應該很快出現新的 attempt，實測 R1 後再調。
pub const RERUN_CONFIRM_TIMEOUT: TimeSpan = TimeSpan::from_mins(5);
/// 設計選擇：只靠時間會在鎖定、離線、全域暫停時誤判放棄（第二階段 spec §6.2）。
pub const RERUN_CONFIRM_MIN_RESPONSES: i32 = 3;

// ── 狀態表與命令列（第二階段 spec §10）───────────────────────────────
/// 設計選擇：內容沒變時也每這麼久整列重寫一次狀態表，負擔很小（第二階段 spec §10.2）。
pub const STATUS_HEARTBEAT_INTERVAL: TimeSpan = TimeSpan::from_secs(60);
/// 設計選擇：`StatusHeartbeatInterval` 的 3 倍，容許偶爾一次寫入失敗；
/// 心跳比這更舊，命令列就當成 App 沒有在執行或停住了（第二階段 spec §10.6）。
pub const STATUS_HEARTBEAT_STALE: TimeSpan = TimeSpan::from_secs(180);
/// 設計選擇：命令列要求的刷新最多等這麼久就強制收尾、標成部分完成（第二階段 spec §10.5）。
/// 冷啟動約 64 個以上的請求（spec §6.7），受每分鐘 60 個的上限，約 1～1.5 分鐘送完。
pub const REFRESH_COMPLETION_MAX: TimeSpan = TimeSpan::from_secs(90);
/// 設計選擇：命令列讀 cache.db 遇到鎖定時的重試上限；Microsoft.Data.Sqlite 預設的 30 秒對命令列太長（第二階段 spec §10.4）。
pub const CLI_DB_BUSY_TIMEOUT: TimeSpan = TimeSpan::from_secs(5);
/// 設計選擇：`--refresh` 每隔這麼久讀一次 refresh_done_seq（第二階段 spec §10.5）。
pub const CLI_REFRESH_POLL_INTERVAL: TimeSpan = TimeSpan::from_millis(500);
/// 設計選擇：App 正在刷新時要等兩次刷新，2 × `RefreshCompletionMax` = 180 秒，
/// 再加 30 秒讓 App 強制收尾的結果來得及寫入（第二階段 spec §10.5）。
pub const CLI_REFRESH_TIMEOUT: TimeSpan = TimeSpan::from_secs(210);
/// 單一實例的 Mutex（spec §3.3），App 與命令列共用；Local\ 只在目前的登入工作階段內有效。
/// 命令列只用 TryOpenExisting 檢查 App 是否在執行，開到後立刻 Dispose，絕不建立（第二階段 spec §10.5）。
pub const SINGLE_INSTANCE_MUTEX_NAME: &str = r"Local\IsItGreenYet.SingleInstance";
/// 命令列 `--refresh` 通知 App 刷新的具名事件（AutoReset），由 App 建立（第二階段 spec §10.5）。
pub const REFRESH_SIGNAL_NAME: &str = r"Local\IsItGreenYet.Refresh";

// ── 檢查新版本（需求）────────────────────────────────────────────────
/// 需求：專案自己的 repo，檢查新版本和設定頁的連結都用它。
pub const PROJECT_REPO_OWNER: &str = "marvin3991";
/// 同 `ProjectRepoOwner`。
pub const PROJECT_REPO_NAME: &str = "is-it-green-yet";
/// 同 `ProjectRepoOwner`。
pub const PROJECT_REPO_FULL_NAME: &str = "marvin3991/is-it-green-yet";
/// 需求：距離上次完成的檢查滿這麼多天才再查。設定頁的文字也用這個數字。
pub const UPDATE_CHECK_INTERVAL_DAYS: i64 = 3;
/// 同 `UpdateCheckIntervalDays`。
pub const UPDATE_CHECK_INTERVAL: TimeSpan = TimeSpan::from_days(UPDATE_CHECK_INTERVAL_DAYS);
/// 需求：執行中每隔這麼久在本機判斷一次是否到期，不連網。
pub const UPDATE_CHECK_LOCAL_INTERVAL: TimeSpan = TimeSpan::from_hours(1);
/// 需求：離線、限流、網路錯誤之後，最快隔這麼久才重試。
pub const UPDATE_CHECK_RETRY_FLOOR: TimeSpan = TimeSpan::from_hours(1);
