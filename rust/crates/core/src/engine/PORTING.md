# MonitorEngine 的移植筆記（暫時，全部填完後刪除）

骨架已經把 C# 的 13 個 partial 檔拆成 `monitor_engine/*.rs`，每個方法都有最後的簽名、註解與 `todo!("檔名:行號")`。
第二輪把 `todo!` 換成內容、移植測試。**簽名、欄位、型別不要改**；真的不夠用時改了要在回報寫出來，因為別人同時在呼叫它。

## 1. 已經寫好、可以直接用的

| 在哪裡 | 內容 |
|---|---|
| `monitor_engine/mod.rs` | `new`、`start`、`run_once`、`dispose`、`run_loop`、`step`、`step_body`、`wait_for_wake`、`tick`、`post`、`raise`、`report_unexpected`、`remaining`、`recovery_waiting`、`is_stopping` |
| `state.rs` | 所有步驟專用的狀態（`StepState`，88 個欄位，含排程器、通知的規劃與佇列）、共用狀態（`SharedState`）、所有巢狀型別，以及只看記憶體的查詢（`is_monitored`、`state_of`、`is_held`、`retry_interval`、`post_action_run_ids`…） |
| `monitor_engine/state.rs` | `data`（C# 的 `Data` 加 `TrackingInput`）、`evaluate_keys`、`publish_repo_lookup`、`runs_cache_key`、`repo_cache_prefixes` |
| 送出請求的範例 | 輪詢：`targets.rs` 的 `startup_rate_limit`；使用者操作：`user_actions.rs` 的 `download_log` |
| 接例外的範例 | `requests.rs` 的 `on_unauthorized`、`refuse_token` |
| `poll_scheduler.rs`、`action_rules.rs`、`engine_text.rs`、`token_identity.rs` | 完整，有測試與 golden 比對 |

## 2. 固定寫法

**接例外。** 骨架裡每個 `// catch:` 是 C# 的一個 catch。要用 `attempt`／`attempt_async`，只看 `Result` 會漏掉 panic（索引、時間溢位）：

```rust
// C#：catch (OperationCanceledException) when (ct.IsCancellationRequested) { throw; } catch (Exception ex) { ReportUnexpected("…", ex); }
match attempt_async(self.process_target(st, target, cancel)).await {
    Ok(sent) => …,
    Err(error) if is_stopping(&error, cancel) => return Err(error),   // 有 finally 的話，先收尾再 return
    Err(error) => self.report_unexpected("…", &error),
}
```

`finally` 寫成「先存結果、做收尾、再往外傳」，不可以在收尾之前用 `?`。

**送請求。** `call` 與 `user_call` 收 `impl Fn(Token) -> Future`，寫成 `async |token: Token| self.api.get_runs(token.as_deref(), &repo, cancel).await`。
要標 `Token` 型別；改成借用 `&str` 會讓整個引擎的 future 不能 `Send`（試過，編譯器的錯誤訊息指不到原因）。
新填的 async 方法加進 `mod.rs` 結尾的 `async_methods_are_send`，才看得出是哪一個不能 `Send`。

**鎖。** `parking_lot` 不能重入、不能跨 `await`。最容易寫錯的是暫存值活得比想像久：

```rust
while let Some(effect) = self.shared.user_effects.lock().pop_front() { effect(self, st)?; } // 錯：整個迴圈主體都拿著鎖，effect 再排進新的就鎖死
loop {
    let next = self.shared.user_effects.lock().pop_front();                                 // 對：鎖在這一行結束就放掉
    let Some(effect) = next else { break };
    …
}
```

`if let`、`match` 也一樣，先用 `let` 取出值。拿著 `banners` 時不可以呼叫 `set_notice`、`report_unexpected`。

**借用。** 走訪 `st.repos` 時要呼叫 `&mut st` 的方法，先收集 id 或 `Arc<RepoInfo>`：`let repos: Vec<_> = st.repos.values().cloned().collect();`。
C# 用 `.ToList()` 的地方本來就是同一個原因。

**`with`。** `SaveState(StateOf(id) with { X = … })` → `self.save_state(st, RepoState { x: …, ..st.state_of(id) })?`。

## 3. 到處都會遇到的差異

1. `MaxBy` 同分取**第一筆**，Rust 的 `max_by_key` 取**最後一筆**（`min_by_key` 兩邊都取第一筆）。用 `.iter().rev().max_by_key(…)`。
2. `OrderBy` 穩定：`sort_by`／`sort_by_key`，不用 `sort_unstable`。
3. `GroupBy`、`Distinct`、`ToHashSet` 保留第一次出現的順序：用 `IndexMap`／`IndexSet`。
4. `IndexMap` 移除用 `shift_remove`。.NET 的 `Dictionary` 移除後會把空格拿來重用，所以**移除過之後**的走訪順序本來就不是單純的插入順序；
   這裡一律用插入順序，只影響同一刻、同一級、同時到期的先後。
5. 還沒到的時間點 `elapsed_since(at)` 是負的，直接比 `< TimeSpan::ZERO`，不要先取 0。
6. `Nullable` 的 `Max()` 忽略 null：`iter.flatten().max()` 或直接對 `Option` 取 `max`（`None` 最小）。
7. `$"{null}"` 是空字串；列舉的文字用 `TargetKind::name()`、`{:?}`（`ApiOutcome`、`NotSentReason` 的名稱和 C# 相同）。
8. 讀 DB 的函式都可能失敗。看起來像純函式的 `priority_of`、`schedule`、`normal_interval` 也會：排 E4 的優先序要看 repo 有沒有 run 在跑。
9. 先後順序是規格的一部分：notified、override、watched 先寫 DB 再改記憶體；帳號、重跑、`save_state` 先改記憶體再寫 DB。看起來可以「整理」的都不要動。

## 4. 每個檔案的行號範圍與要小心的地方

剩下的 `todo!` 數量以 `grep -c 'todo!("' monitor_engine/*.rs` 為準。

### mod.rs ← MonitorEngine.cs（剩 547–619、639–728、738–912、929–1019、375–397）
- `recover_database_if_needed`：先清 `database_corrupt` 再動檔案；失敗時先排好 `recover_retry_at` 再 `report_unexpected`（它會看是不是在退避中，決定要不要喚醒）；
  `rebuild_streak`、`last_rebuild_at`、`database_rebuild_count` 都在 `reset_after_database_recovery` 之前記好。
- `try_load_database` 中間那次重建不在 catch 裡，錯誤會一路傳到 `step`。
- `publish_snapshot`：`lookups` 的 `actions` 與 `run_states` 在同一次 `lock` 裡換；只有真的組出快照（不是沿用）才 `release_published_writes`。
- `flush_toasts`、`check_cli_refresh`、`publish_snapshot` 在 `step` 的 catch 之外：`check_cli_refresh` 的錯誤會跳過這一步的快照，由 `run_loop` 回報。這是 C# 的行為。
- `cleanup_if_due` 用 `retain` 就好，那幾個集合的順序沒有影響。

### monitor_engine/state.rs ← MonitorEngine.State.cs（199–264、284–293、309–414、450–474、526–638）
- `load_from_database`：`last_success_utc` 只在原本是 `None` 時才從 DB 取（`??=`）；`status_loaded` 之後不再重讀序號。
- `reset_after_database_recovery` 一開始就要讀 `utc_now()`，測試的注入點在那裡；`account`、`watched`、`reruns` 要先記下再重讀。
- `data` 會自己確認 repo 與 `pr_stopped` 是最新的，不必在改 `pr_stopped` 之後呼叫 `invalidate`。

### snapshot.rs ← MonitorEngine.Snapshot.cs（30–266、269–355、362–439）
- 排序是「開始時間由新到舊，再依 id 由大到小」，兩個都反向。
- `actions`、`run_states` 兩次 `evaluate` 只差 `global_block` 與 `in_flight`。
- `decided_failure`：同一個 attempt 號碼以 run 本身為準，所以先濾掉再接上，然後由大到小穩定排序。
- `repo_rows`：`OrdinalIgnoreCase` 用 `filtering::ordinal_ignore_case::to_upper` 之後直接比 `str`（.NET 在這裡比的是碼位，不是 UTF-16）；`to_lowercase` 會把 `_` 排錯邊。
- `StatusSummary` 的計數是 `usize`，`LoadingProgress` 是 `i32`。
- `C# CurrentBanner`、`IsNotice` 沒有了：橫幅是值，不必沿用同一個實例。C# 測試的 `Assert.Same(banner, …)` 改成比內容（含 `notice_id`）。

### requests.rs ← MonitorEngine.Requests.cs（67–323、341–368、421–661、666–931）
- `call`：`last_call_sent` 每次送出前都要更新；`deferred_retry_token` 的比較在 `observe` 之後，收到任何 HTTP 回應就清掉。
- `on_unauthorized` 回 `true` 之後才讀 `self.auth.token()`，讀到的是新的那一把。
- `run_target` 的收尾（`current`、`cli_refresh`）在取消時也要做。
- `observe`：`RecordScopes` 最先；`OtherError` 而且狀態碼 0 代表請求沒有送出，不能當成「連線恢復」。
- `pause_all`：`until` 用節流器的剩餘時間算，不是 `wait`；api.log 那一行每次都寫，橫幅不一定換。
- `stretch` 會刪過期的樣本，所以是 `&mut st`。
- `handle_failure` 的 `normal_interval` 在分支之前算好；403、404 不進 `unanswered`。

### targets.rs ← MonitorEngine.Targets.cs（25–37、55–209、223–1071、1086–1304）
- `verify_account`：`try_mark_verified` 有副作用，只在 200 時呼叫一次；失敗時走「200 但不算數」那一支，不是 `default`。
- `process_repo_list`：等回應的期間 `round` 要留在 `st.round`，回來再改；`visited` 已經在 `RepoListRound::new` 放好第 1 頁。
- `finish_round` 一開始就清掉 `st.round`，後面的 `request_repo_list` 才排得進去；沒抓清單 B 的那一輪，協作 repo 不參與「消失」。
- `apply_runs`：完成觀察在寫 DB **之前**判斷，規劃在之後；界線與 `is_tracked` 用寫入之後的資料；
  `save_runs_page` 要 `&[RunInfo]`、`observe_post_actions` 要 `&[Arc<RunInfo>]`，寫完再包 `Arc`。
- `plan_pending_completions`：一筆一筆做、做完才移除；中途失敗時那一筆要留在原位。
- `remove_repo` 逐一對照：`target_retries`、`overrides`、`watched`、`recovery_baselines` 不清；`reruns`、`cancels`、`align_once` 由 `forget_repo_post_actions` 清。

### repos.rs ← MonitorEngine.Repos.cs（16–161、167–375、382–384、392–586）
- `seed_initial_schedule`、`full_refresh` 依 repo id 排序走訪；`ensure_periodic_targets`、`finish_round` 依 `repos` 的順序。
- `ensure_repo_targets`：每次都重新算，`st.current` 是正在處理的目標時不排。
- `run_detail_targets` 的聯集順序決定 E6 的排入順序。

### commands.rs ← MonitorEngine.Commands.cs（12–122、128–412、418–535）
- `apply_settings`：先換設定再套用；`include_*` 改變時的 `changed_at` 只取一次，所有 repo 用同一個時間。
- `apply_refresh_mode`：固定秒數之間切換只重排 Probe 與 Runs，而且從上一次送出起算。
- `set_watched` 對每一個有這筆 run 的監看中 repo 都要跑 `ensure_run_details`。

### status.rs ← MonitorEngine.Status.cs（76–114、160–177、206–285、293–401）
- 序列化用 `status::status_json::serialize(&payload)`。比較用的 `snapshot_at` 是 `DateTimeOffset::MIN`，不可以用現在的時間。
- `on_cli_refresh`、`start_cli_refresh` 失敗時也要讓 done 追上 started，錯誤照常往外傳。
- `write_status` 損毀以外的錯誤只寫 error.log，不跳橫幅。

### user_actions.rs ← MonitorEngine.UserActions.cs（32–298、324–401、407–461）
- 等名額之前先 `cancel.check()`。名額用 `SemaphorePermit`，離開時自動歸還；歸還之前要做完的事（log、wake）順序照 C#。
- `is_disposed()` 為真時的任何錯誤都當成取消，不寫 error.log。
- `observe_user_result` 排進 `user_effects` 的函式要 `'static + Send`：先複製 `RateLimitSnapshot`。

### actions.rs ← MonitorEngine.Actions.cs（46–215、223–282、146–150）
- 比對 token 用 `TokenIdentity`；沒有 token 時 scope 與被拒的停用都不算，push 照算。
- `lacks_repo_scope` 不分大小寫，`scopes_note`（user_actions.rs）分大小寫。

### writes.rs ← MonitorEngine.Writes.cs（46–308、319–450）
- `send_write` 的取消規則：交給傳輸層之前是 `Err(Cancelled)`（未送出），之後是 `NetworkError`（結果不確定）。`GitHubClient::post` 已經分好。
- 截止時間：`let deadline = CancellationToken::new(); let waiting = cancel.link(&deadline);`，用 `poll_fn` 每次先 poll 計時器、到期就 `deadline.cancel()`，
  再 poll 等待本身，讓它自己收尾。不可以用 `race` 包住整段等待：那會丟掉 future。計時器先 poll，同一刻到期時算「排隊太久」，同 C#。
- `WriteProgress::slot` 歸還的時機：`remember_pending_rerun`、`hand_off` 之後。

### post_action.rs ← MonitorEngine.PostAction.cs（44–286、312–342）
- `cancels` 的新增是 `TryAdd`（已經有就不動），強制取消是保留時間、只改 `force_sent`。
- `on_run_detail_answered` 的次數先加再比；沒有單調時間戳的視為已經超時。

### update_check.rs ← MonitorEngine.UpdateCheck.cs（59–260）
- 開關讀 `update_check_enabled()`。C# 直接讀 App 的設定物件；這裡由 `post(SettingsChanged)` 當場更新，不等指令處理。
- `note_update_attempt_failed`：先讀牆鐘再讀單調時鐘。

## 5. 測試的翻譯

環境是 `iigy_test_support::EngineHarness`；檔案放 `tests/engine/`，`#[tokio::test]`（單一執行緒）。

| C# | Rust |
|---|---|
| `await using var h = EngineHarness.Create(h => …)` | `let h = EngineHarness::create(\|h\| …);`（`defaultToken: false` → `create_without_token`） |
| `h.Main.Runs.Add(FakeData.Run(9001, 42, "completed", "failure", 建立, 更新, attempt: 2))` | `h.main.runs.lock().push(fake_data::run(9001, 42, "completed", Some("failure"), 建立).updated(更新).attempt(2))` |
| `h.Engine.Post(new EngineCommand.RefreshAll()); await h.DrainAsync();` | `h.post_and_drain(EngineCommand::RefreshAll).await` |
| `h.Settings.X = …; Post(new SettingsChanged(h.Settings))` | `h.save_settings(\|s\| s.x = …)` |
| 只改 `h.Settings.CheckForUpdates`、不送指令 | 也用 `save_settings`（旗標當場生效） |
| `h.GitHub.Override(p, _ => h.GitHub.Error(…, ("K","V")), times: 1)` | `h.github.override_times(p, 1, \|github, _\| Ok(github.error(403, "…", &[("K", "V")])))` |
| `throw new HttpRequestException(…)` | `Err(TransportError::new("…"))` |
| `throw new InvalidOperationException(…)`（未預期的例外） | `panic!("…")`；error.log 裡的種類是 `Panic` |
| `ManualResetEventSlim` 卡住請求 | `let hold = h.github.hold_path(p); … hold.seen().await; hold.release();` |
| `h.GitHub.AbortWhenCancelled` | 不需要：取消就是丟掉傳輸層的 future |
| `EngineClock.CalledFrom("X")` | `iigy_core::hooks::called_from("X")`，掛在 `h.clock.before_utc_now(…)` |
| `Assert.ThrowsAnyAsync<OperationCanceledException>` | `Err(CoreError::Cancelled)` |
| `Task.Delay(SpinObservation)`（真實時間） | `settle().await` |

- **C# 的 async 方法一呼叫就開始跑，Rust 的 future 要 poll 才跑。** `var copy = h.Engine.CopyFailedLogAsync(…)` 之後先推進時間再 `await` 的測試，
  要 `tokio::spawn` 再 `settle().await`。
- 推進時間用 `h.advance(…)`、`h.advance_clock(…)`；只呼叫 `h.clock.advance` 時，等著計時器的工作要到下一次讓出才會跑。
- 用過 `start` 的測試結束前呼叫 `h.engine().dispose().await`。
- `HTTP_TIMEOUT` 與 `PROBE_INTERVAL` 都是 30 秒。C# 的假傳輸層不理會逾時，Rust 的會：請求卡住的期間推進的時間要少於 30 秒，
  其餘的在送出之前先推進。
- `hook_scope!` 已經放在 `FullRefresh`、`ReportUnexpected`、`ResetAfterDatabaseRecovery`、`WriteStatus`、`EvaluateUpdateCheck`、
  `ApplyUpdateCheckResult`、`SaveUpdateEtag`（`SetAside` 在 `data`）。這些方法裡要有一次 `utc_now()`，注入才會發生。

## 6. 分成 4 份

程式行數是 C# 扣掉註解與空行（已經寫好的部分不算），測試行數是整個檔案。每一份的檔案不重疊；四份都填完之前，整合測試跑不起來，
所以先填程式、合併，再各自修測試。

| 份 | 程式 | C# 行數 | 測試（`tests/engine/*.rs`） | C# 行數 |
|---|---|---:|---|---:|
| 1 資料庫、快照、生命週期 | `mod.rs`、`monitor_engine/state.rs`、`snapshot.rs` | 約 1,180 | MonitorEngineTests、BehaviorTests、UpdateCheckTests | 3,398 |
| 2 請求、指令、狀態表 | `requests.rs`、`commands.rs`、`status.rs` | 約 1,350 | StatusTests、FailingRecheckTests、LanguageTests、ReviewTests 第 1～1865 行 | 3,348 |
| 3 輪詢目標與排程 | `targets.rs`、`repos.rs` | 約 1,380 | ReviewTests 第 1866～5676 行（輔助方法從 5221 行起） | 3,811 |
| 4 使用者操作、寫入、檢查新版本 | `user_actions.rs`、`actions.rs`、`writes.rs`、`post_action.rs`、`update_check.rs` | 約 1,310 | ActionTests、WriteTests、PostActionTests | 3,432 |

- ReviewTests 分成兩個檔：`review_early.rs`（第 2 份）與 `review_late.rs`（第 3 份）。兩邊都用到的輔助方法已經在 `EngineHarness`：
  `corrupt_table`、`execute`、`fill_request_window`、`step_until`、`arrange_open_pull_request_with_older_failure`、
  `arrange_stale_repo_with_recent_run`，以及 `engine_harness::stuck_feature_run`。
- `state.rs`（`StepState` 等定義）、`contracts.rs`、`write_contracts.rs` 不屬於任何一份；要改的話用單獨的 commit，回報時寫出來。
- `main.rs` 的 `mod` 行每一份各加自己的。

## 7. 收尾

四份已經合併，沒有 `todo!`，兩個 `#![allow(…)]` 也移除了。還剩：這個檔案、`monitor_engine/mod.rs` 的 `async_methods_are_send`。
