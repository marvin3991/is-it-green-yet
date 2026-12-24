# iigy-presenter：畫面邏輯，給 UI 層的說明

C# 版 App 的 ViewModels 與視窗後置程式碼，不含 UI 套件。**文字、啟用、順序、時機、要不要顯示都在這裡決定**；
UI 層只做四件事：轉送事件、做完回傳的動作、把結果交回來、照 `view()` 重畫。

可以執行的範例：[`tests/ui_layer.rs`](tests/ui_layer.rs)，一個沒有畫面的 UI 層，接上真的 `AppHost` 與所有視窗。照它的結構寫。
下面 `process_info`、`display`、`shell`、`clipboard`、`window_frame` 開頭的函式在 `iigy-win`。

## 規則

1. **一個結構擁有全部**：`AppHost`、`AppErrors`、`MainWindow`、`TrayIconController`、`ToastWindow`、`WindowNavigator`、
   `Option<SettingsWindow>`、`Option<RepoManagerWindow>`。視窗不持有 `AppHost`，需要時由你傳 `&host` 或 `&mut host`。
2. **每次呼叫之後**，依序：做完回傳的 `…Effect`（可能不只一輪，`finish_…` 也會再回動作）→ 重讀 `view()`（主視窗是 `view(host.settings())`），
   和上一份比較，只重畫不同的部分 → 讀 `next_tick()` 重設那個視窗唯一的計時器（`None` 就停掉），時間到呼叫 `tick()`。
3. **動作做完有結果的一定要交回來**，成功、失敗、取消都要，否則按鈕會一直停用。回傳動作的方法都標了 `must_use`。
4. **每一個事件的處理常式**（視窗訊息、計時器、排進來的工作）都包在 `iigy_core::error::attempt` 裡，`Err` 交給 `AppErrors::report`。
   第 2 點的重畫例外，用 `AppHost::report_background_error`：每次呼叫之後都會重畫，一直失敗時跳對話框的話，關掉又跳。
5. 停用的元件不必自己擋：這裡會忽略。原文照畫，不可以把底線當成快速鍵。
6. 清單的一列是 `Rc<…>`，`Rc::ptr_eq` 相同就不必重畫；用 `run_id`／`repo_id` 當鍵更新，捲動位置與焦點才留得住
   （有清單模型的套件用 `collection_sync::steps`）。
7. 按鍵先交給那個視窗的 `key_down`，`handled` 時不要再往下送。輸入法組字中的按鍵不要送。清單的方向鍵、Home／End、Page、Tab、
   文字編輯由 UI 套件處理；主清單是單選，焦點移到哪一列就對它呼叫 `select_run`。

## 執行緒

- 這個 crate 的東西都只在 UI 執行緒用。引擎在 `AppHost` 自己的執行緒上，每秒的 `tick` 也是，UI 不必管。
- `AppHostPlatform::wake_ui` 會在任何執行緒上呼叫：排一次「`for event in host.take_events()`」到 UI 執行緒，不可以當場執行。
- 只有 `activation_signal()`、`refresh_signal()`、`background_errors()` 的回傳值可以帶到別的執行緒。
- 引擎每走一步就發布一份快照，沒事做時也是每秒一份（同 C# 版），所以 UI 執行緒每秒會被 `Snapshot` 叫醒一到兩次。
  除此之外沒有例行的喚醒：沒有事件、`next_tick()` 都是 `None` 時就不該醒來。

## 啟動與結束

1. 主程式先記下現在時間，呼叫 `process_info` 的 `load_system_libraries_only`（要在建立任何視窗或連線之前）、`use_system_directory`、`suppress_critical_error_dialogs`、`install_failure_guard`，
   問 `display_culture()`；建立 `AppErrors`，實作 `app_startup::Shell`（每個方法的說明在 trait 上），呼叫 `launch`。
2. `Running` 跑訊息迴圈；`AlreadyRunning` 直接到第 3 步；`Failed(box)` 先顯示那個錯誤。
3. 不管哪一種都以 `shut_down(&mut shell, host, &errors)` 收尾，最多等引擎 5 秒。
4. 迴圈在這幾種時候結束：`ErrorEffect::Quit`、`lifetime.main_window_closed()` 回 `true`、登出或關機。
5. 建立主視窗：`MainWindowPlacement::restore(&settings.window, &screens, 系統 DPI ÷ 96)` → `MainWindow::new`，這時只有畫面邏輯。
   視窗要顯示時才照給的位置建立，設定裡是最大化就設成最大化；帶 `--tray` 時先不建立，系統事件由另外的隱藏視窗收。

## `HostEvent`

| 事件 | 做什麼 |
|---|---|
| `Snapshot` | `tray.apply_snapshot`（包 `attempt`，失敗用 `tray::APPLY_FAILED_CONTEXT` 回報）；開著的管理頁、設定頁、主視窗各自 `on_snapshot` |
| `Toast` | `toast.present`（包 `attempt`，失敗用 `toast::SHOW_FAILED_CONTEXT` 回報） |
| `BackgroundError` | `main.show_background_error` |
| `ActivationRequested` | 把主視窗叫到前景 |
| `CopyFailedLogFinished`、`SendWriteFinished` | 主視窗的 `finish_copy_failed_log`、`finish_send_write` |
| `VerifyTokenFinished`、`CheckConnectionFinished` | 設定頁的 `finish_save`、`finish_check_connection`；已經關掉就丟掉 |

## 主視窗 `MainWindow`

| 發生什麼 | 呼叫 |
|---|---|
| 顯示或隱藏（最小化仍算顯示） | `set_visible` |
| 狀態改變（一般、最大化、最小化） | `window_state_changed` |
| ✕、Alt+F4 | `close_requested(狀態, 一般狀態的位置)`，沒顯示過傳 `None`；接著 `lifetime.main_window_closing(是不是 HideToTray)`。`HideToTray` 收起來（App 讓對話框先脫離，再把視窗整個丟掉）；`Close` 先關開著的對話框，再關自己，然後 `closed()` 與 `lifetime.main_window_closed()` |
| 登出、關機 | `lifetime.mark_session_ending()`，然後在返回之前走完 `shut_down`；`Shell::close_windows` 裡呼叫 `shutdown_started` |
| 叫到前景 | `bring_to_front` 給步驟：顯示 → 還原成 `restore_to` → 置頂 → 啟用 → 置頂改成 `topmost_after`（`window_frame::bring_to_front` 做同樣的事） |
| 清單第一次排版、尺寸改變 | `set_list_metrics`；`scroll_bar_width` 是捲軸「出現時」的寬度，現在沒出現也要給 |
| 滑鼠進出某一列**裡面**的按鈕或連結 | `set_pointer_over_row_button`；捲軸不算，離開清單是 `false` |
| 點一列、點列上的連結 | `select_run`、`open_row_link` |
| 右鍵、⋯、Shift+F10 | `open_run_menu` 回 `true` 才開，內容是 `view().run_menu`；⋯ 開在按鈕下方 |
| 選單的項目、選單關掉 | `run_command`、`close_run_menu`，先後都可以 |
| 篩選與「自動更新」的按鈕（含 UI Automation 的 Toggle） | `toggle_dropdown`；點別處或 Esc 關掉是 `close_dropdown`。點按鈕已經先關掉下拉時不要再 toggle，否則又打開 |
| 下拉的項目 | `choose`；`stays_open` 時不要關 |
| 搜尋、只看需要注意、置頂、橫幅的 ✕、其他按鈕 | `set_search_text`、`set_attention_only`、`toggle_pin`、`dismiss_banner`、`perform(action)` |

| `MainEffect` | 做什麼 → 結果交給 |
|---|---|
| `OpenLink` | `shell::open_url` → `finish_open_link` |
| `SetClipboard` | `clipboard::set_text` 只試一次、不等 → `finish_clipboard`（錯誤用 `into_cause()`）；重試由 `tick()` 再要求 |
| `CopyFailedLog`、`SendWrite` | `host.copy_failed_log`、`host.send_write` → `HostEvent` |
| `ShowConfirm` | 模態的確認對話框 → `answer_confirm`（開不起來也要回 `false`） |
| `ShowError` | `errors.show(文字, main.is_visible())`，見「錯誤」 |
| `OpenDialog` | `navigator.open(視窗, main.is_visible())` |
| `OpenDataFolder` | `shell::open_folder(paths.root_directory())` → `finish_open_data_folder` |
| `FocusSearch` | 焦點到搜尋框並全選 |

畫一列時：`trigger_tooltip`、`actor_tooltip` 是 `None` 就用整行的 `meta_tooltip`。圖示只在 `icon.should_spin(在畫面上, display::animations_enabled())`
時轉，每 `SPIN_PERIOD` 一圈、最多 `SPIN_FRAMES_PER_SECOND`。寬度斷點（`tuning::HIDE_…_BELOW`）是照 WPF 的字寬量的，換了文字引擎要重量。

## 對話框

`navigator.open` 回 `BringToFront` 就叫到前景；回 `Open` 就建立、照 `DialogPlacement` 擺、以模態顯示，關掉（或開到一半失敗）一定要
`navigator.closed`。設定頁與管理頁可以同時開著（從系統匣）。

- **設定頁**：`SettingsWindow::new(&host)`。卡片是 `SettingsSection::ALL`，元件是 `SettingsControl`（`TAB_ORDER`、`label()`、
  `view().is_enabled()`），其他文字在 `view()`，空字串不佔位。按鈕與連結一律 `press`，選項與數字用 `edit`，PAT 輸入框每次改變呼叫
  `pat_changed(是不是空的)`、不要把內容讀出來。`SettingsEffect::Save` 時讀出 PAT 並**立刻清空輸入框與復原紀錄**，包成 `PatText` 交給 `save`。
  `VerifyToken`、`CheckConnection` 交給 `AppHost`。關閉時（任何原因）清空 PAT 輸入框並呼叫 `close()`；回 `true` 就
  `main.apply_saved_settings(host.settings())`，再回 `true` 表示換了語言：系統匣與管理頁也要 `refresh_language`，開著的對話框與提示重讀。
- **管理頁**：`RepoManagerWindow::new(&host)`。尺寸或語言改變時量四欄（`column_labels()` 每欄最寬的字加內距）呼叫 `set_list_metrics`。
  略過的列（`is_monitored` 是 `false`）名稱用淡色。
- **確認、錯誤、授權**：`ConfirmDialogView`（焦點一開始在「不要」）、`ErrorBox::dialog_view()`（第一次畫出來時播系統錯誤音效）、
  `NoticesDialogView`。按鍵交給各自的 `key_down`，訊息可以選取、不是 Tab 停駐點。

停用的按鈕與選單項目也要顯示 tooltip（`disabled_reason`、`force_tooltip`），同一段文字也是報讀說明。

## 系統匣與提示

- 用剛建立的 `TrayIconController` 的 `tooltip()` 加入圖示，之後只套用 `TrayUpdate` 裡是 `Some` 的。選單每次打開時
  用 `menu(host.settings())` 取，關掉之後才執行 `TrayAction`（要呼叫什麼寫在每一項上），左鍵是 `Open`。
- `TrayEvent::AddFailed`：`main.tray_failed` 回 `true` 就顯示主視窗。`Added`：`set_tray_available(true)`。
- 提示視窗：不啟用、最上層、不在工作列。先量好大小、移到 `toast_position` 再顯示，大小變了再對齊一次。`view()` 是 `None` 就隱藏。
  滑鼠進出是 `pointer_entered`、`pointer_left`；空白處按下與放開是 `frame_pressed`、`frame_released`；行與 ✕ 是 `line_clicked`、`close_clicked`。

## 錯誤與系統事件

- `ErrorEffect::QueueDialog` 排到佇列**最後面**才呼叫 `run_queued`，不可以當場做。`Show(box)` 照 `kind` 顯示，關掉後 `closed(box)`，
  顯示不出來 `failed(box, error)`，漏掉的話之後的錯誤都會改用系統訊息框。畫面引擎壞掉時用 `report_unrecoverable`。
- `iigy_win::SessionEvent` 的 `Locked`、`Unlocked`、`Suspending`、`Resumed`、`TimeChanged`、`NetworkAvailable` 換成同名的 `SystemEvent`，
  立刻 `host.post(event.command())`。`SubscriptionFailed` 用 `session_monitor` 的標題回報；`SessionEnding` 見主視窗的「登出、關機」；其他忽略。

## 刻意和 C# 版不同的地方

- 每秒的 `tick` 在引擎的執行緒上，失敗就停。引擎 5 秒內沒停下時不關資料庫連線（可能就是卡在磁碟），`-wal` 留給下次。
- 結束的每一步各自攔錯，引擎的收尾一定會執行。單一實例建立失敗時顯示原因後結束，C# 版會留下沒有視窗的行程。
- 「無法復原」只看記憶體與系統資源不足；WPF 內部型別的規則換成 `report_unrecoverable`。
- 儲存主視窗的設定時，任何錯誤都用訊息條提示；C# 版只接 IO 與權限的例外。
- 手改設定檔才會有的狀態名稱（` Queued`、`+1`）當成認不得，不篩選、原樣保留。
- 選單或下拉開著時，主視窗的快速鍵不作用；按到剛好停用的選單項目不做事。
- 登出被別的程式擋下時繼續執行；C# 版在 Windows 詢問能不能登出時就結束了。
- 被拒的 PAT 用 `TokenIdentity` 記，不是 SHA-256。錯誤訊息夾著還沒存的 PAT 時，error.log 只寫種類。
