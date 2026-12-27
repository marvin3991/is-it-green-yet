# Rust 版的架構與移植規則

IsItGreenYet 的 Windows 版用 Rust 重寫，目的是不依賴 .NET Runtime、常駐時少用記憶體。
**行為以 C# 版（`src/`）為準**：同樣的設定檔、`cache.db`、認證、命令列輸出、記錄格式與文字，換過去或換回來都不必重設。
macOS 版（`src/IsItGreenYet.Mac`）仍用 C#。

## 結構

| crate | 內容 | 對應的 C# |
|---|---|---|
| `crates/core`（`iigy-core`） | 監看引擎、GitHub API、`cache.db`、設定、通知、文字。不含任何作業系統專屬的呼叫 | `IsItGreenYet.Core` |
| `crates/win`（`iigy-win`） | Windows 的實作：WinHTTP、時鐘、認證管理員、執行 `gh`、具名核心物件、自動啟動 | App 的 `Services`、`Interop` 的一部分 |
| `crates/version`（`iigy-version`） | 版本字串（版本號加上 commit），App 與命令列共用 | 組件的 `InformationalVersion` |
| `crates/cli`（`iigy-cli`） | `IsItGreenYet-cli.exe` | `IsItGreenYet.Cli` |
| `crates/presenter`（`iigy-presenter`） | 畫面的邏輯，不含 UI 套件 | App 的 `ViewModels` |
| `crates/app`（`iigy-app`） | `IsItGreenYet.exe`：視窗、系統匣、提示 | App 的 `Views`、`Themes` |
| `crates/swash` | 原版 swash 加上一件事：打開字型提示；用 `[patch.crates-io]` 換掉 Slint 用的那一個 | 無 |
| `crates/test-support` | 測試共用的假物件 | `tests/*/TestSupport` |

## 移植規則

1. **一對一**：C# 的一個檔案對應一個 Rust 模組，名稱轉成蛇形。測試也一樣，檔名對應、測試名稱沿用中文。
2. **名稱機械式轉換**：方法名去掉 `Async` 後轉蛇形，`Get` 之類的字首保留（`GetRunsAsync` → `get_runs`）。屬性變成同名方法。
   沒有語言參數的多載讀目前語言，有語言參數的那一個加 `_in`，語言放最後一個參數。
3. **會碰到資料庫、檔案、網路的一律回傳 `Result`**；純函式不回傳。C# 只檢查 null 的例外不必移植。
4. **例外**：`catch (Exception)` 對應 `error::attempt`／`attempt_async`，不能只看 `Result`。索引超出範圍、時間溢位在 Rust 是 panic，
   漏掉就會讓引擎停住。
5. **時間**只用 `time.rs` 的 `TimeSpan`（有正負）、`DateTimeOffset`、`TimeProvider`。不用 `std::time::Duration`、`Instant` 做判斷：
   它們相減停在 0，「還沒到時間」會變成「已經到了」。
6. **取消**：操作拿 `&Cancel`，不可以靠丟掉 future 來取消一個操作，否則 `await` 之後的收尾（記錄、歸還名額、記下可能已經生效的寫入）不會執行。
   `cancel::race` 只包最底層的等待。
7. **鎖**用 `parking_lot`，不可以跨 `await`（clippy 設成 deny）。C# 的 `Lock` 可以重入，Rust 的不行。
8. **排序與集合**：C# `OrderBy` 是穩定排序，用 `sort_by`，不用 `sort_unstable`。`StringComparer.Ordinal` 比的是 UTF-16，
   一般字串用 `encode_utf16` 比較。會影響順序的地方不要走訪 `HashMap`／`HashSet`，用 `IndexMap`、`BTreeMap` 或先排序。
9. **SQLite**：寫入交易用 `TransactionBehavior::Immediate`（Microsoft.Data.Sqlite 的預設）；rusqlite 預設的 deferred 在兩條工作同時寫入時會失敗。
10. **機密**：含 token 的型別手寫 `Debug`，不可以 derive。token 只當參數傳，不放進全域或執行緒變數。
11. **註解**沿用 C# 版的繁體中文註解（型別名稱改成 Rust 的），講「為什麼」。不寫 magic number，數值放 `tuning.rs` 或具名常數。
12. **測試注入失敗**：C# 用呼叫堆疊判斷執行到哪裡，Rust 在同步函式開頭寫 `hook_scope!("方法名")`，測試用 `hooks::called_from`。
    正式建置沒有這段程式：`Cargo.toml` 的 `default-members` 只有 App 與命令列；加 `--workspace` 一起建時，`iigy-test-support` 會把它打開。
13. **相依套件**越少越好；新增之前先看 Windows 或標準函式庫有沒有。版本鎖在 `Cargo.lock`。

### 監看引擎裡容易弄錯的地方

改 `crates/core/src/engine` 之前先看；有些地方改錯了，一般的測試抓不到。

- **先後順序是規格的一部分**：已通知、靜音與強制納入、「完成時通知我」先寫 DB 再改記憶體；帳號、重跑、`save_state` 先改記憶體再寫 DB。看起來可以整理的都不要動。
- **`finally`**：先存結果、做收尾、再往外傳，收尾之前不可以用 `?`。停止中的取消用 `is_stopping` 分辨，照原樣往外傳，其他錯誤才回報。
- **同分**：`MaxBy` 取第一筆，Rust 的 `max_by_key` 取最後一筆，要寫 `.iter().rev().max_by_key(…)`；`min_by_key` 兩邊都取第一筆。
- **順序**：`GroupBy`、`Distinct` 保留第一次出現的順序，用 `IndexMap`／`IndexSet`，移除用 `shift_remove`。
  `StringComparer.OrdinalIgnoreCase` 比的是轉成大寫的碼位，不是 UTF-16，用 `filtering::ordinal_ignore_case`。
- **還沒到的時間點**，`elapsed_since` 是負的，直接比 `< TimeSpan::ZERO`，不要先取 0。
- **看起來只是計算的也會讀 DB**（`runs_priority`、`schedule`、`normal_interval`），所以會失敗，要照 C# 的位置接錯誤。
- **鎖的暫存值活得比想像久**：`while let Some(x) = queue.lock().pop_front() { … }` 整個迴圈主體都拿著鎖，裡面再排進新的就鎖死；
  `if let`、`match` 也一樣，先用 `let` 取出來。拿著 `banners` 時不可以呼叫 `set_notice`、`report_unexpected`。
- **送請求**寫成 `async |token: Token| …`，要標 `Token` 型別。改成借用 `&str` 會讓整個引擎的 future 不能 `Send`，編譯器的訊息指不到原因；
  `tests/engine/harness.rs` 檢查公開方法都能 `Send`。
- **有期限的等待**用 `cancel_after`：到期時取消，讓等待自己收尾。用 `race` 包住整段會丟掉 future，後面的收尾就不會執行。
- **測試**：C# 的 async 方法一呼叫就開始跑，Rust 的 future 要 poll 才跑，先呼叫、再推進時間的要 `tokio::spawn` 再 `settle().await`。
  `HTTP_TIMEOUT` 與 `PROBE_INTERVAL` 都是 30 秒，卡住請求的期間推進的時間要少於 30 秒。用過 `start` 的測試結束前呼叫 `dispose().await`。

## 執行緒

- 引擎跑在自己的執行緒上，用 tokio 的單一執行緒執行環境。`MonitorEngine` 是 `Send + Sync`，UI 執行緒可以直接呼叫
  `tick`、`post` 與讀快照。
- 引擎的步驟專用狀態放在 `StepState`，由步驟的閘門（`tokio::sync::Mutex<StepState>`）保護，用 `&mut StepState` 傳給每個步驟的方法。
  C# 版靠註解約定的「步驟專用」，在這裡由編譯器檢查。
- 使用者操作（複製 log、檢查連線、寫入）是另一條工作，要改步驟狀態時排進佇列，由下一步套用。
- 事件在引擎的執行緒上呼叫；`AppHost`（`crates/presenter`）轉到 UI 執行緒，並讓引擎的執行緒自己每秒呼叫 `tick`。

## 畫面邏輯

`crates/presenter` 對應 App 的 ViewModels 與視窗後置程式碼，不含 UI 套件，也不依賴 `iigy-win`。UI 層要呼叫什麼、怎麼處理結果，
寫在 [`crates/presenter/README.md`](crates/presenter/README.md)，刻意和 C# 版不同的地方也在那裡。

## App（`crates/app`）

薄薄的一層：把使用者與系統的事轉給畫面邏輯，執行它要的動作，把 `view()` 畫出來。會寫出「如果…就…」的業務規則時，先看畫面邏輯是不是已經有了。

| 部分 | 內容 |
|---|---|
| `src/startup.rs`、`setup.rs` | 啟動到結束的順序；資料夾、名稱、網路等外部環境（測試與 `preview` 建置換掉的就是它） |
| `src/app.rs`、`runtime.rs`、`events.rs`、`outside.rs` | 一個 `App` 擁有全部狀態；事件佇列；自己會跑訊息迴圈的動作（系統匣選單、訊息框） |
| `src/shell.rs` | 視窗、系統匣、提示與計時器的主人 |
| `src/app_window.rs`、`platform.rs`、`fonts.rs` | 一個真的視窗：建立、擺位置、藏好再露出來、模態；Slint 的設定；字型 |
| `src/windows/` | 每個視窗一個模組 |
| `src/rows.rs`、`row_geometry.rs` | 清單的列：沒變的不動；高度不同的列的位置 |
| `src/arrow_keys.rs` | 方向鍵把焦點移到那個方向的控制項：WPF 內建、Slint 沒有的行為，照 WPF 的算法 |
| `ui/theme.slint`、`ui/controls/` | 顏色、尺寸，以及所有控制項（不用 Slint 現成的控制項：它們跟著 Windows 的強調色，樣子不同） |
| `ui/*.slint`、`ui/main/` | 每個視窗的版面 |

和 Windows 直接有關的（外框、縮放、最大化、輸入法、記憶體防護）在 `crates/win`；`crates/app` 沒有 `unsafe`。

### 為什麼用 Slint 的軟體繪圖器

2026 年 12 月用同一份假資料各做一個原型，在同一台電腦上量的（私有位元組，MB；合計整個行程樹，三輪的中位數）：

| | 常駐（用過之後） | 視窗開著 | 其他 |
|---|---|---|---|
| Tauri，收起來時關掉網頁元件 | 4.2 | 187.3 | 視窗或提示開著時是 7 個行程；要有 WebView2 Runtime |
| egui，收起來時關掉視窗 | 6.4 | 8.6 | CPU 繪圖器的套件跟不上 egui 的版本，要自己維護 |
| Slint（Skia），收起來時關掉視窗 | 6.8 | 9.2 | exe 旁邊要放三個 Visual C++ 的 DLL |
| Slint（軟體繪圖器），視窗留著 | 9.8 | 8.1 | 一個 exe，沒有其他檔案 |

- **記憶體**分不出 Slint 與 egui：差別在收起來時有沒有關掉視窗，不在套件。C# 版用過之後大約 170 MB，改善之後 96 MB。
  原型沒有引擎、資料庫與網路，完整的 App 會再多一些。
- **要自己維護多少**才是關鍵：Slint 的 CPU 繪圖器由 Slint 維護；egui 的要自己帶著三千多行繪圖程式。
  Tauri 的提示視窗每次都要多開六個行程，或另外用 Windows 的 API 寫一套。
- **記憶體不夠時**（限制行程能用的記憶體，45 秒後放開）：Slint 加上防護，常駐中 4 次都活著，大量使用中 4 次活 2 次；
  egui 加上防護是 4 次活 1 次與 4 次活 3 次；Tauri 是 4 次與 0 次。沒有加防護的 Slint 與 egui 每次都結束。
  完整的 App（2026-12-24，release，200 筆，每種 4 次）：常駐中只剩 1 MB、正在打開主視窗時不夠，45 秒後放開都是 4 次都活著，之後照樣打得開；
  一直改大小、限制降到比平常少 14 MB 時，10 秒後放開 4 次都活著，45 秒後放開 4 次活 1 次（超過等待的上限 30 秒）。
- **轉圈的圖示**：Slint 用一個核心的 2.6%，egui 13.2%，Tauri 7.3%。
- **字的清晰度**：14 px 的同一行標題，夠亮的像素 WPF 是 18.1%，Slint 的軟體繪圖器只有 7.4%，中文看起來很淡。
  原因是它畫字時沒有打開字型提示（hinting），也沒有開關；`crates/swash` 換掉它用的字型套件、把提示打開之後是 17.8%。
  所以不必用 Skia，也就不必帶 DLL。

Slint 的版本用 `=` 固定，因為用到兩個標成 unstable 的功能（視窗控制代碼、後備字型）。升級時要看的：`cargo tree -i swash@0.2.99`
（字型提示還有沒有生效，測試也會抓到）、`src/platform.rs`、`src/app_window.rs`，以及 `crates/win/src/custom_frame.rs`。

### 重入：為什麼每件事都先排進佇列

移動視窗、開選單、系統訊息框都會在裡面跑另一個訊息迴圈，這時別的處理常式會在目前這一個還沒做完時執行。
直接呼叫的話，同一份狀態會被借用兩次。規則只有三條：

1. `.slint` 的 callback、計時器與系統訊息的處理常式**只做 `events.send(…)`**。不碰 `App` 的可以當場做（方向鍵移動焦點、畫不下一格時重試）。
   登出與關機是例外：返回之後行程隨時會被結束，所以當場取出 `App` 收尾（`runtime` 的 `end_session`）。
2. `App::handle` 一次處理一件事，做完才重讀 `view()`、更新畫面、依 `next_tick()` 設計時器。沒有要等的時間就沒有計時器。
   收在系統匣時，UI 執行緒只被引擎的快照叫醒，每秒一到兩份（2026-12-24 量 165 秒，整個行程用掉 0.22 秒 CPU）。
3. 會跑訊息迴圈的動作放進 `Outside`，等 `App` 還回去之後才做，結果再當成一個事件排回來。

唯一當場回答的是按鍵（`key_down`）：畫面邏輯要先說「這個鍵我處理了嗎」。它只回答，動作一樣排進佇列；`App` 被佔用時當成沒處理。
主視窗的清單另外在捲動時當場決定要建立哪些列（下面的「run 清單」），那份狀態和 `App` 分開，不會借用兩次。

每個處理常式都包在 `attempt` 裡，錯誤與 panic 都變成一個事件，由錯誤回報決定要不要跳對話框。重畫（`App::refresh`）的錯誤只寫記錄、用橫幅提示一次：
每個事件之後都會重畫，跳對話框的話關掉又跳。Slint 畫圖途中的 panic 由 `platform.rs` 攔下，照平常跳對話框；一分鐘內 5 次就當成畫面引擎壞了，收尾後結束程式。攔不到的只有 Slint 自己排的工作（報讀軟體按下元件也走那裡）：panic 時訊息迴圈會結束，
App 收尾、通知使用者後離開，所以那裡的 callback 也只排事件。

### 主視窗收起來就是丟掉

收到系統匣時主視窗整個丟掉，再打開時重新建立；篩選與選取在畫面邏輯裡，捲動的位置與焦點由各區的 `state()`／`restore()` 記下來。
切到別的視窗時 Slint 把每個元件的 `has-focus` 都關掉，所以從工作列關掉沒在用的主視窗時，要先用 `AppWindow::show_logical_focus`
才問得到焦點原本在哪裡。
其他視窗只在開著時存在。顯示之前先藏好（DWM cloak）：建立、最大化與移到定位都做完、畫好第一格才露出來。

### run 清單

`src/windows/main_list/state.rs` 決定捲到哪裡、建立哪幾列，`ui/main/list.slint` 照著畫。不用 Slint 內建的清單：它用看得見的列的平均高度
估全部的高度，視窗變窄、列高不同時，捲軸會忽長忽短，從系統匣再打開時也回不到原本那一列。這裡每一列的高度都算得出來（`second_line`），
位置是準的。

- 建立的只有看得見的列、上下各一列，以及有鍵盤焦點的那一列（捲出去也留著，它的按鈕才不會失去焦點）。
- 內容更新時捲過的距離不變，選取與焦點照 run id 走，和 C# 版相同（2026-12-24 在看不到的桌面上操作 C# 版的視窗，比對過 Tab 的順序、
  Page Up／Page Down、點只露出一部分的列、插入與重排之後的位置，以及用鍵盤打開的選單在哪裡）。
- 焦點平常在整個清單上，用 `accessible-delegate-focus` 告訴報讀軟體是哪一列。列上的按鈕只有在有焦點的那一列才是 Tab 停駐點，
  順序同 WPF 的 `ListBox`：那一列、repo、觸發連結、分支、⋯，再走出清單。repo 與觸發連結有焦點時不畫框，只出現提示（同 C# 版，
  那兩種連結的 `FocusVisualStyle` 是空的）。
- 時間欄每一列一樣寬：Rust 挑出最長的那段文字，由 Slint 量。

三個寬度斷點沿用 C# 版的值（`tuning::HIDE_…_BELOW`）。用 Slint 重量同一份偏長的資料（2026-12-24），第二行不截斷需要的列內容寬度，
中文是 912／833／662、英文是 924／845／674，都比斷點 980／890／710 小；`tests/run_list/breakpoints.rs` 每次都會重量。

### 加一個視窗，或在視窗裡加東西

照 `src/windows/main_list.rs` 與 `ui/main/list.slint` 寫，每個模組都是同樣的三段：

1. **畫**：`refresh()` 比對上一次的 `view()`，只設變了的屬性。清單用 `KeyedRows`：`Rc` 沒換的列完全不動，那一列上的焦點與提示才會留著。
2. **事件**：一個 `…Event` 列舉；`connect()` 把 callback 接成 `events.send(…)`。
3. **處理**：`impl App` 的 `on_…`。畫面邏輯回傳的動作交給 `run_…`，結果用 `finish_…` 還給它。

視窗建不起來或顯示不出來時（`AppWindow::new`、`on_notice` 回錯誤），呼叫端要丟掉它並回報：留著的話看不到，模態的還停用著其他視窗。
Slint 自己建立視窗失敗會結束整個訊息迴圈，所以 `AppWindow::new` 先試建幾個看不到的視窗（`window_control::check_creation`），建不了就回錯誤；擁有者到顯示之前才接上，中間它可能已經關掉了。

新的視窗另外要：`WindowId` 多一個、`ui/app.slint` 匯出、`frame_component!` 登記、`WindowSpec` 寫外框與位置，`App::handle` 多一條。

`.slint` 檔常踩到的：

- 自己的元件不放在版面裡又沒寫大小時是 0，畫面看不出來，但點不到。`tests/windows.rs` 會檢查每個視窗。
- `Timer.restart()` 對沒在跑的計時器沒有作用，要用 `start()`。
- 會換行的內容，高度看寬度；捲軸要不要出現不能直接綁在高度上（繞成一圈），用 `ScrollArea`。
- 輸入框的內容會交給 UI 自動化，密碼也是；PAT 用 `PasswordField`，它不交出去、不能複製，刪光時連復原紀錄一起清掉。
- 用 Tab 走進單行的 `TextInput` 時它會全選，WPF 不會；`TextField` 已經擋掉。
- `Flickable` 自己的滾輪固定一格 60，不管系統的設定：會捲動的地方都接 `Wheel`（`controls/scroll.slint`）。
- `ListView` 的 `for` 要直接放在 `Flickable` 底下，中間不能有別的元件，所以滾輪由每一列轉交（`ListView.wheel`）。
- `Window` 底下只拿來量大小、看不見的元件要寫 `x`、`y`，否則它的大小會算進視窗想要的大小，視窗一打開就是最小的。
- `WindowMoveArea` 要墊在內容下面，不能包住內容：包住的話，在文字上拖曳會變成移動視窗。
- `TextInput` 一定是 Tab 停駐點，除非停用（`MessageText` 的做法）。
- 清單只建立看得見的列，Tab 走到邊緣時 Slint 找不到下一列，會跳出清單：自己移（`ui/repo_manager.slint` 的 `go`）。
- `Path` 會把整個 viewbox 縮進「元件扣掉筆畫寬度」的範圍，圖形會變小；圖示用 `Icon`，已經扣掉同樣多，比例是 1:1。
- 被 `clip` 切掉、完全看不見的元件，遇到按鍵時會失去焦點；被 `Flickable` 切掉的不會。
- 會換行的版面（`FlexboxLayout`）放在另一個裡面時，不會自己說「排成一行要多寬」，要寫出 `width`（`ui/main/header.slint` 的 `FilterBar`）。
- 不透明度是每一塊各自疊上去，不是整個畫好再疊：重疊的地方（填色上的框線、勾）顏色會不對，要自己算好。
- 不想讓報讀軟體看到的文字用 `Silent…`（`controls/text.slint`）：在使用端寫 `accessible-role: none` 蓋不掉元件自己的角色，會變成沒有角色的元件留在樹裡。
- 一共幾列（`accessible-item-count`）寫在清單上，第幾列寫在每一列上：寫錯地方時報讀軟體只會唸出不對的數字，沒有任何錯誤。
- 報讀軟體把焦點放到自己的控制項上時，Slint 當成滑鼠點了它，會跑到後面的輸入框去：放一個 `FocusCatcher`（`controls/input.slint`）。
  不想讓 Tab 停的用 `tab-stop: false`，不要用 `focusable: false`，那樣報讀軟體也放不過去。
- 選單這種「焦點在外層、裡面有一項是目前的」，用 `accessible-delegate-focus` 說是哪一項，不然按方向鍵時報讀軟體沒有聲音。
- `TextInput` 說自己是不是密碼時，看的是 `input-type` 上次算出來的值，自己不去算（`fields.slint` 的 `announce-kind`）。
- `TextInput` 只要設過選取的範圍，插入點就開始計時，直到元件不在為止：量東西用的放在用完就丟的視窗裡（`TitleBreaker`）。
- `TextInput` 復原之後又打了新的字，不會丟掉重做的紀錄，再重做就 panic：`TextField` 自己數能重做幾次。
- 自己有綁定的屬性一設值，綁定就斷了：要讓使用端決定的值用 callback 回報（`ScrollBar` 的 `scrolled`）。
- 焦點移到看不見的元件時，Slint 自己會捲過去；捲動的動畫關掉了（`platform::scroll_at_once`），所以馬上就是最後的位置。

### 測試

| 檔案 | 測什麼 |
|---|---|
| `tests/controls.rs`、`tests/windows.rs` | 沒有視窗：滑鼠、鍵盤、焦點、報讀的名稱與狀態、事件 |
| `tests/dialogs.rs`、`tests/dialogs_english.rs` | repo 管理頁、對話框與提示：每一個操作與結果，鍵盤的順序和 C# 版實測的相同；換語言 |
| `tests/run_list.rs`、`tests/run_list_english.rs` | run 清單與選單：捲動、選取、鍵盤、連結、提示、斷點，以及更新與重建之後位置與焦點還在 |
| `tests/header.rs`、`tests/header_language.rs` | 主視窗的其他部分，以及和清單之間的鍵盤與選單，接上真的 `App`（`support/app_stage.rs`）：從滑鼠、鍵盤到設定檔，再回到畫面 |
| `tests/settings.rs`、`tests/settings_language.rs` | 設定頁，接上整個 App：假的 GitHub、記憶體裡的登錄檔與認證管理員，沒有視窗 |
| `tests/drawing.rs` | 畫進記憶體：字夠不夠亮、行高、大小 |
| `tests/dll_search.rs` | exe 旁邊放著和系統同名的 DLL 時不載入它 |
| `tests/end_to_end.rs` | 使用者會遇到的事，從啟動到結束：真的視窗、`AppHost` 與引擎，假的 GitHub 與工作列。每一段是另一個行程，所以「重新啟動」「第二個實例」是真的 |
| `tests/real_*.rs` | 同上，每個視窗在 Windows 上的細節：位置、模態、焦點、拖曳與縮放的範圍、最大化、輸入法、啟動失敗的對話框 |
| `tests/real_accessibility.rs` | 真的 UI 自動化用戶端從外面讀與操作：名稱、第幾個、焦點移動的通知、PAT 是密碼而且讀不到內容 |
| `tests/real_scaling.rs` | 送一則假的 WM_DPICHANGED：100% 到 200% 之間來回換，邏輯大小不變。真的移到另一個螢幕沒有測到 |

從 `tests/end_to_end.rs` 起的幾種在看不到的桌面（`CreateDesktopW`）上跑，不會打擾使用電腦的人。例外是真的移動視窗或打開系統選單的幾個測試（最久約 3 秒）：
這時 Windows 把整個工作階段的滑鼠訊息送給測試的視窗，使用者那時點的那一下可能沒有作用。螢幕保護程式在跑的時候不要跑測試：縮小與最大化視窗的會等到它結束，超過 5 分鐘算失敗。語言是整個行程共用的，所以換語言的測試自己一個執行檔。

```powershell
cargo run -p iigy-app --example shots -- <資料夾>      # 不開視窗，把每個視窗畫成 PNG；IIGY_REFERENCES 設成參考圖的資料夾時順便比較
pwsh -File tools/measure.ps1     # 啟動時間、記憶體與 CPU，用假的 GitHub 跑完整的 App（examples/demo.rs）；電腦閒著時才準
pwsh -File tools/check-exe.ps1   # 建好的 exe：大小、匯入的 DLL、版本、圖示；加 -Start 時在看不到的桌面上執行一次（只收 preview 建置）
pwsh -File tools/check-release.ps1   # 發行前：兩個 exe 各跑一次 check-exe.ps1，再看大小上限、版本與 commit、內嵌的聲明、路徑裡的使用者名稱（CI 與發版會跑；自己電腦建的過不了最後一項）
```

`preview` 功能（`--features preview`）建出來的 App 用另一個資料夾、另一組名稱與認證，標題會標出來，可以和安裝的那一份同時開著。用 release 跑測試時要自己設環境變數
`SLINT_EMIT_DEBUG_INFO=1`，不然測試找不到畫面上的元件。

## 刻意和 C# 版不同的地方

| 項目 | C# | Rust | 原因 |
|---|---|---|---|
| 網址解析 | `System.Uri` | `uri.rs`，看不懂就拒絕 | 主機判斷決定 token 送給誰，寧可嚴格。主機名稱含底線、結尾有點、空的埠號、帶帳號密碼、IPv6 都拒絕；`%7E`、`%2e%2e` 照原樣保留。記錄檔只會多遮、不會少遮 |
| HTTP | `SocketsHttpHandler` | WinHTTP | 用 Windows 的 TLS 與代理設定（含 PAC），不必自帶憑證與加密套件。不保留 cookie、允許 HTTP/2；GET 遇到對方沒回應就關閉連線時換一條連線重送 3 次，同 .NET，POST 一律不重送。代理伺服器用 4xx、5xx 拒絕建立通道時是 `ProxyTunnelError`，同 .NET；用其他狀態碼拒絕（少見）時是 `ResponseEnded` |
| 代理伺服器的環境變數 | `HTTPS_PROXY`、`ALL_PROXY`、`NO_PROXY` 優先於 Windows 的設定，帳號密碼、SOCKS、IPv6 位址與 `https://` 的代理也行。只設了 `HTTP_PROXY` 時直接連線 | 同樣優先（`environment_proxy.rs`），但只支援沒有帳號密碼的 HTTP 代理，位址是名稱或 IPv4；其他寫法與只設了 `HTTP_PROXY` 時用 Windows 的設定（那裡的代理要登入時，兩個版本都連不上） | WinHTTP 不看環境變數，也沒有 SOCKS |
| 轉址目標不是 http／https | 記下目標、不跟隨 | 當成目標不能用 | 同樣不跟隨 |
| 日期與數字的文字 | `DateTimeOffset.Parse` 很寬鬆 | 只接受程式自己會寫的格式與 GitHub 的格式 | 只有手改過的 `cache.db` 才碰得到 |
| 大小寫不分的搜尋 | .NET 的 Unicode 資料 | Rust 的 Unicode 資料，較新 | 多 33 組少見字母會互相符合（`golden/ignore_case.rs` 有清單） |
| error.log 的內容 | 例外型別、訊息、呼叫堆疊 | 錯誤種類與訊息，沒有堆疊 | Rust 的錯誤不帶堆疊；panic 另記檔名與行號。系統、SQLite 與「JSON 格式錯誤：」後面的說明文字由函式庫決定，也不同。每筆比較短，所以比較晚換檔 |
| 走訪集合的順序 | `Dictionary`、`HashSet` 把移除後的空格拿來重用 | 一律依放入的順序（`IndexMap`、`IndexSet`） | .NET 沒有保證順序。只影響同一刻、同一級、同時到期的目標誰先送，例如鎖定畫面後重新排程的幾個 repo；送到一半剛好被限流時，排在後面的要等恢復才送，結果與提示也跟著晚 |
| 不到 1 毫秒的等待 | `Task.Delay` 捨去，提早醒來再空轉到那一刻 | 進位，多等不到 1 毫秒 | 各自的執行階段。間隔不是整數毫秒時才有（安靜的 repo、額度不足時拉長的間隔） |
| 別的程式鎖住 `cache.db` 不放 | 步驟卡在寫入時，使用者操作與每秒的 `Tick` 在別的執行緒照常進行 | 引擎只有一條執行緒，每次寫入最多等 30 秒，這段期間全部停住：複製 log 之類的操作等到那一步結束，進行中的請求可能因此算成逾時；一步卡住超過 2 分鐘會當成剛從睡眠喚醒，多做一次全量刷新 | 多一條執行緒會多用記憶體，先後也不再固定。命令列只讀，所以只有用別的工具打開 `cache.db` 寫入、又一直不結束才碰得到 |
| 電腦睡眠時的計時器 | 睡眠的時間不算 | 睡眠的時間也算 | 睡前還在排隊的寫入，醒來時算「排隊太久」、不送出；C# 版醒來之後才送，可能離按下已經好幾個小時。進行中的請求與 `gh` 醒來時立刻算逾時，C# 版會再等完剩下的時間 |
| 一次性提示的識別碼 | 行程內遞增 | 相同，但不保證同一則的號碼和 C# 版一樣 | App 只用它分辨是不是同一則 |
| run 網址不合法的提示行 | `about:blank` | `None` | 同樣不會開啟 |
| 找不到 LocalAppData | 資料夾變成目前資料夾底下的相對路徑 | 回報錯誤 | 不把資料寫到不明的地方 |
| 找 `gh` | 交給 Windows：先找 exe 的資料夾，再找目前資料夾（啟動時設成 System32）與 `PATH` | 只找 `PATH` 裡的絕對路徑（`process_runner::find_program`） | 在「下載」裡執行時，不會把旁邊的 `gh.exe` 當成 gh 執行（C# 版的[已知限制](../docs/known-limitations.zh-TW.md)第 37 項） |
| 載入 DLL | exe 匯入的只從 System32 找；之後載入的照 Windows 的預設，先找 exe 的資料夾 | 兩種都只從 System32 找（連結設定與 `process_info::load_system_libraries_only`） | Rust 版匯入的 DLL 比較多，在「下載」裡執行時不能載入旁邊同名的檔案 |
| `SHA-256` 的 token 識別 | 雜湊後比較 | 標準函式庫的雜湊加上每次執行不同的亂數鍵 | 只在記憶體比較，不必為此多一個套件 |
| 網路恢復的通知 | 任何一張網路卡從不通變成通 | Windows 判斷的連線程度變好 | 裝了 Hyper-V 或 WSL 的電腦有虛擬網路卡，C# 版可能永遠不通知。Windows 10 2004 之前沒有這個 API，會記一筆訂閱失敗，其他照常 |
| 系統匣圖示加不進去 | 不檢查 | 每 3 秒重試，共 10 次；曾經加進去過、後來不見的共 60 次；Explorer 重新啟動時再來一次。都不行才改成一般視窗 | 登入時 Explorer 可能還沒準備好，C# 版會沒有圖示；Explorer 當掉之後可能要一分鐘才回來 |
| 系統匣角標的圓 | GDI+ 的折線 | 真的圓 | 自己畫，不用 GDI+。邊緣像素的顏色會不同（`tray_image` 的測試記了容許的差距） |
| 開啟資料夾 | 直接交給 Shell | 路徑結尾補 `\` | 旁邊有同名的 `.exe` 時不會變成執行它 |
| 記憶體配置失敗 | 丟出 `OutOfMemoryException`，可以攔 | App 先等一下再試，一次短缺合計最多等 30 秒；還是不夠時行程直接中止，不會寫 error.log。畫面放不下時另外處理：主視窗先不打開，每秒再試，還回來就自己打開；一格畫不下就跳過，半秒後再畫 | 穩定版的 Rust 沒有攔截的方法 |
| 下拉、選單與滑鼠停留提示 | 獨立的彈出視窗，可以超出視窗 | 畫在視窗裡，放不下時翻面、往內移或捲動 | Slint 沒有不搶焦點的彈出視窗 |
| 收到系統匣 | 視窗藏起來 | 視窗丟掉，再打開時重新建立 | 常駐時少用記憶體 |
| 系統匣選單、系統訊息框開著，或正抓著視窗移動、縮放時 | 提示與新的視窗馬上出現 | 等那件事結束才出現，提示那時才開始倒數 | Slint 要回到自己的訊息迴圈才建得了視窗 |
| repo 管理頁用 Tab 移到一列 | 焦點過去了，畫面上看不出來 | 順便選取那一列 | 只用鍵盤的人才知道焦點在哪裡；選取只影響外觀 |
| 英文字寬 | WPF 對齊成整數像素 | 照字型，大約窄 4%；英文的 repo 管理頁因此在視窗寬 613 就換成寬版（C# 版 627） | Slint 沒有這個選項 |
| 表情符號 | 單色 | 彩色 | WPF 不支援彩色字型 |
| 少數罕用的符號（例如 ㍿、㌔） | WPF 內建的後備字型清單 | 只有三個後備字型（`fonts.rs`），都沒有的字畫成空白 | Slint 只用指定的後備字型，也不畫方框 |
| run 清單裡有焦點的列換了順序 | 焦點掉到清單本身，再按「下」會捲到最底、焦點跳到標題列 | 焦點留在同一筆 run | WPF 移動列時會重新建立它 |
| 用 Tab 走進 run 清單 | 焦點在第一列，但沒有選取，畫面上看不出來 | 同時選取那一列 | 看得到焦點在哪裡 |
| run 清單的時間欄 | 跟著附近幾列裡最寬的文字，捲動時會變 | 跟著整個清單裡最寬的文字 | 捲動時右邊的東西不會左右移動 |
| 滾輪與觸控板 | 每個滾輪訊息都捲一格，不管轉了多少 | 照轉的量捲 | 觸控板與高解析度滾輪一次送的不到一格 |
| run 清單與 repo 清單的其他操作 | Ctrl＋方向鍵只移焦點、Ctrl＋點取消選取、打字跳到那一列、在 repo 清單按住拖曳選取 | 沒有 | 都是 `ListBox` 內建的，單選的清單用不到；打字比對的是類別名稱，本來就跳不到 |
| 設定頁、對話框與下拉的滾輪 | 固定一格 48 | 照系統的設定，同兩個版本的清單（預設 3 行也是 48） | 改過系統設定的人，每個地方捲的距離相同 |
| 清單沒有列時的方向鍵 | 先找空的清單，有些按鍵因此停在原地 | 直接找下一個控制項 | 空的清單本來就停不住焦點 |
| 連結與選單項目的報讀角色 | 連結、選單項目 | 按鈕（可以勾選的是核取方塊） | Slint 沒有這兩種角色 |
| 捲到外面的元件 | 報讀軟體找得到 | 捲進來或焦點移過去才找得到 | Slint 把看不見的元件標成隱藏 |
| 滑鼠停留提示與停用的原因，報讀軟體從哪裡讀 | `HelpText` | `FullDescription` | accesskit 的對應，沒有別的選擇 |
| 報讀軟體把焦點放到單選鈕上 | 可以 | 沒有作用；選取它可以，用鍵盤移過去也可以 | Slint 的單選鈕角色沒有這個動作 |
| 用滑鼠點過的按鈕、核取方塊與單選鈕 | 畫粗框（有鍵盤焦點） | 不畫，用鍵盤移過去才畫 | 點完就留著框，看起來像還選著它 |
| 縮放比例不同的螢幕 | 移過去之後由 Windows 放大，會糊 | 照新的比例重畫 | `app.manifest` 宣告每個螢幕各自的 DPI |
| 捲軸的右鍵選單（捲到這裡、頂端等） | 有，WPF 內建 | 沒有 | 滾輪、拖曳、點軌道與鍵盤都做得到 |
| workflow 名稱裡的換行 | 那一列變高 | 換成空白，還是一行 | 每一列的高度要先算得出來；選單與提示裡也一樣 |
| 貼上好幾行到單行的輸入框 | 只留第一行 | 接成一行，中間是空白 | Slint 的行為。PAT 前後的空白本來就會去掉 |
| 輸入框插入點的顏色 | 強調色 | 和文字同色 | Slint 沒有這個屬性 |
| SQLite 連線池 | 結束行程時自動收 | 結束前要呼叫 `data::clear_all_pools()` | Rust 不會解構靜態變數；漏掉時 `-wal` 檔會留著，資料不會少 |

## 建置與測試

```powershell
cd rust
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release
```

## 和 C# 版比對

`rust/tools/golden` 是一個小的 C# 程式：把固定的輸入交給 C# 版的 Core，輸入與結果寫成 `rust/crates/core/tests/golden/*.jsonl`，
Rust 的測試逐行比對：大部分在 `crates/core/tests/suite/golden/`，引擎的在 `crates/core/tests/engine/golden/`，命令列、`iigy-win` 與畫面邏輯的在各自的 `tests/`。
改了 C# 版的規則時重新產生：

```powershell
dotnet run --project rust/tools/golden -c Release -- rust/crates/core/tests/golden
dotnet run --project rust/tools/golden -c Release -- rust/crates/presenter/tests/golden
dotnet run --project rust/tools/golden-shell -c Release -- rust/crates/presenter/tests/golden
```

第二行是 App 的 ViewModels（不用 WPF 就能編譯）；第三行是系統匣、提示、視窗位置與錯誤處理，用假的 WPF 型別編譯同一份原始碼，不會開視窗。

### 引擎的情境比對

上面的比對是一個函式一個輸入。監看引擎的結果要看前面發生過什麼，所以另外拿同一份**情境**跑兩個版本真的背景迴圈，逐行比對看得到的每一件事。

- 情境與 C# 版的結果由 `rust/tools/engine-diff` 產生，Rust 版在 `crates/core/tests/differential`。假的 GitHub、時鐘與執行步驟的程式兩邊各寫一份，要一起改。
- 放進 repo 的是 `crates/core/tests/golden/engine_scenarios_*.jsonl`，一行一個情境：`{"scenario":…,"trace":[…]}`，共 55 個，跑一次幾秒。
  第 1 個檔是整個種子；第 2、3 個檔是縮小到剛好碰得到某一條規則的情境，第 4 個檔是手寫的，名稱寫著那條規則。
  挑選的依據：故意放進引擎的 87 個移植錯誤（差一秒、同分取錯、漏寫、順序對調、漏清除、標頭錯）抓得到 85 個，其他 2 個沒有看得到的影響。

```powershell
# 改了 C# 版的引擎：情境不變，重新產生結果
dotnet run --project rust/tools/engine-diff -c Release -- golden rust/crates/core/tests/golden

# 跑大量的種子（一個種子約 0.5 到 1 秒，可以同時開好幾個行程）
dotnet run --project rust/tools/engine-diff -c Release -- seeds C:\Temp\seeds.jsonl 1 500
$env:IIGY_ENGINE_DIFF = 'C:\Temp\seeds.jsonl'   # 好幾個檔案用分號隔開
cd rust; cargo test -p iigy-core --test differential 指定 -- --nocapture

# 看一個種子的情境與 C# 版的結果
dotnet run --project rust/tools/engine-diff -c Release -- show 1
```

失敗時印出第一個不同的地方：`C` 開頭是 C# 版，`R` 開頭是 Rust 版。同一個種子永遠是同一個情境；改了 `ScenarioGenerator.cs` 之後種子對應的情境會變，
要留下來的情境存成檔案，用 `run <情境檔> <輸出檔>` 重跑。

**結果有什麼**：每個請求（方法、網址、哪一把 token、If-None-Match；其他標頭和平常不同時才寫）、快照與上一份不同的項目、提示、寫回設定的紀錄、
使用者操作的結果、迴圈下一次醒來的時刻（`due`）、api.log 與 error.log、狀態表的那一列，最後是資料夾裡的檔案與每一張資料表的每一列。
`@ 秒數` 是從情境開始經過的時間，`# 編號` 是第幾個步驟。

**刻意藏起來的差異**只在 `Canonical.cs`／`canonical.rs`，每一條在上面的表都有一列：error.log 的例外只留種類與 SQLite 錯誤碼、一次性提示的識別碼、
沒有連結的提示行。還有一條不是兩個版本的差異：刪除損毀資料庫的紀錄不比檔案大小，因為連線池是整個行程共用的，
同時跑的另一個情境清空它時會讓 WAL 提早寫回主檔。另外，Rust 的測試時鐘照 .NET 捨去不到 1 毫秒的等待。走訪順序的不同**不藏**，大約每 50 個種子會遇到一個；
`rust/tools/engine-diff-ordered` 是同一份 C# 原始碼換上依放入順序走訪的集合，用它的 `run` 重跑，變成相同就是這個原因。

**先後怎麼固定**：C# 版的執行緒池限制成一條，兩邊都是一件工作做到要等待才換下一件；到期的計時器一次觸發一個，等它引起的事都做完才觸發下一個；
使用者操作一次一個，前一個還沒結束時步驟寫成 `busy`（最後加上 `"together"` 的除外）。真的程式裡兩條工作同時就緒時，C# 版沒有固定的先後，不比；
結束時同時被取消的兩個請求，api.log 的兩行也因此排好再比。

#### 情境的格式

時間都從情境開始起算（2026-10-24 02:00 UTC，台北 10:00）。步驟、`t`、`delay`、`from`、`to`、`after` 是毫秒，GitHub 的時間（`cr`、`up`、`sa`、`push`、`reset`、`lastCheck`）是秒。

| 欄位 | 內容 |
|---|---|
| `app`、`settings` | App 的版本；和預設值不同的設定（`lang`、`mode`、`forks`、`collab`、`writes`、`updates`、`auth`、`tail`、`lastCheck`…） |
| `tokens` | 依序給引擎的 token：`t` 是名稱（null 是沒有登入）、`fail` 是取得時出錯、`delay` 是 gh 要跑多久、`src` 是來源。用到最後一個之後重複它 |
| `db` | 啟動前先執行的 SQL |
| `logs` | 啟動前 `api`、`error` 兩個記錄檔已經有多少位元組（快滿或剛超過上限） |
| `throws` | App 的處理常式出錯：`snapshot`、`toast`、`record` 各在第幾次丟例外 |
| `world` | GitHub 的內容：`users`（token → 帳號）、`bad`（被拒的 token）、`scopes`、`rate`、`release`、`pageSize`、`moved`、`repos`，以及寫入受理之後的變化 `rerun`、`cancel`、`force-cancel` |
| `world.repos[]` | `name`、`owner`、`list`（A 是自己與組織的清單，B 是協作）、`push`、`perm`、`fork`…；`wf` 是 `[id, 名稱, 路徑, 狀態]`；`runs`、`prs`、`jobs`、`logs` |
| run | `id`、`n` 編號、`a` 第幾次、`st`、`con`、`wf`、`nm`、`ev`、`br`、`sha`、`cr`、`up`、`sa`、`prs`、`head`、`actor`；`old` 是不在第 1 頁；`x` 裡的欄位照原樣蓋過 GitHub 的 JSON |
| `events[]` | `t` 到了就套用的改變 `do`，寫法同步驟的 `world` |
| `rules[]` | 符合 `m` 方法、`u` 網址片段、`from`／`to` 時間的請求，略過前 `skip` 個、最多用 `n` 次：先做 `do` 的步驟、等 `delay`、加上標頭 `h`（`"@60"` 是現在加 60 秒的 epoch），`then` 是 `error`、`raw`、`net`、`hang`、`cut` 時就不照平常回應 |
| `steps[]` | `run` 推進（第二個數字是每隔多久呼叫 Tick）、`jump` 直接跳過去、`wall`、`mono`、`zone`、`tick`、`cmd` 引擎的指令、`settings`、`copy`、`check`、`write`、`cancelUsers`、`world`、`rule`、`unrule`、`net`、`tokens`、`restart`、`corrupt` 資料表、`garbage` 檔頭、`hold`／`release` 佔住 cache.db（不讓別人改名）、`lock`／`unlock` 拿著它的寫入鎖（每次寫入真的等 30 秒，產生器不用）、`sql`、`batch` 一次做完好幾個 |

翻譯過來的測試不夠：評估時故意放進 12 個移植錯誤，翻譯的測試抓到 4 個，拿兩邊輸出比對抓到 10 個。
