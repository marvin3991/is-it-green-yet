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
    正式建置沒有這段程式。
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

## 刻意和 C# 版不同的地方

| 項目 | C# | Rust | 原因 |
|---|---|---|---|
| 網址解析 | `System.Uri` | `uri.rs`，看不懂就拒絕 | 主機判斷決定 token 送給誰，寧可嚴格。主機名稱含底線、結尾有點、空的埠號、帶帳號密碼、IPv6 都拒絕；`%7E`、`%2e%2e` 照原樣保留。記錄檔只會多遮、不會少遮 |
| HTTP | `SocketsHttpHandler` | WinHTTP | 用 Windows 的 TLS 與代理設定（含 PAC），不必自帶憑證與加密套件。不保留 cookie、允許 HTTP/2；GET 遇到對方沒回應就關閉連線時換一條連線重送 3 次，同 .NET，POST 一律不重送 |
| 轉址目標不是 http／https | 記下目標、不跟隨 | 當成目標不能用 | 同樣不跟隨 |
| 日期與數字的文字 | `DateTimeOffset.Parse` 很寬鬆 | 只接受程式自己會寫的格式與 GitHub 的格式 | 只有手改過的 `cache.db` 才碰得到 |
| 大小寫不分的搜尋 | .NET 的 Unicode 資料 | Rust 的 Unicode 資料，較新 | 多 31 組少見字母會互相符合（`golden/ignore_case.rs` 有清單） |
| error.log 的內容 | 例外型別、訊息、呼叫堆疊 | 錯誤種類與訊息，沒有堆疊 | Rust 的錯誤不帶堆疊；panic 另記檔名與行號。系統、SQLite 與「JSON 格式錯誤：」後面的說明文字由函式庫決定，也不同。每筆比較短，所以比較晚換檔 |
| 走訪集合的順序 | `Dictionary`、`HashSet` 把移除後的空格拿來重用 | 一律依放入的順序（`IndexMap`、`IndexSet`） | .NET 沒有保證順序。只影響同一刻、同一級、同時到期的目標誰先送，例如鎖定畫面後重新排程的幾個 repo；送到一半剛好被限流時，排在後面的要等恢復才送，結果與提示也跟著晚 |
| 不到 1 毫秒的等待 | `Task.Delay` 捨去，提早醒來再空轉到那一刻 | 進位，多等不到 1 毫秒 | 各自的執行階段。間隔不是整數毫秒時才有（安靜的 repo、額度不足時拉長的間隔） |
| 別的程式鎖住 `cache.db` 不放 | 步驟卡在寫入時，使用者操作與每秒的 `Tick` 在別的執行緒照常進行 | 引擎只有一條執行緒，每次寫入最多等 30 秒，這段期間全部停住：複製 log 之類的操作等到那一步結束，進行中的請求可能因此算成逾時；一步卡住超過 2 分鐘會當成剛從睡眠喚醒，多做一次全量刷新 | 多一條執行緒會多用記憶體，先後也不再固定。命令列只讀，所以只有用別的工具打開 `cache.db` 寫入、又一直不結束才碰得到 |
| 電腦睡眠時的計時器 | 睡眠的時間不算 | 睡眠的時間也算 | 睡前還在排隊的寫入，醒來時算「排隊太久」、不送出；C# 版醒來之後才送，可能離按下已經好幾個小時。進行中的請求與 `gh` 醒來時立刻算逾時，C# 版會再等完剩下的時間 |
| 一次性提示的識別碼 | 行程內遞增 | 相同，但不保證同一則的號碼和 C# 版一樣 | App 只用它分辨是不是同一則 |
| run 網址不合法的提示行 | `about:blank` | `None` | 同樣不會開啟 |
| 找不到 LocalAppData | 資料夾變成目前資料夾底下的相對路徑 | 回報錯誤 | 不把資料寫到不明的地方 |
| 找 `gh` | 靠啟動時把目前資料夾設成 System32，避免執行到旁邊的同名檔案 | 標準函式庫本來就不找目前資料夾 | 結果相同 |
| `SHA-256` 的 token 識別 | 雜湊後比較 | 標準函式庫的雜湊加上每次執行不同的亂數鍵 | 只在記憶體比較，不必為此多一個套件 |
| 網路恢復的通知 | 任何一張網路卡從不通變成通 | Windows 判斷的連線程度變好 | 裝了 Hyper-V 或 WSL 的電腦有虛擬網路卡，C# 版可能永遠不通知。Windows 10 2004 之前沒有這個 API，會記一筆訂閱失敗，其他照常 |
| 系統匣圖示加不進去 | 不檢查 | 每 3 秒重試，共 10 次；Explorer 重新啟動時再來一次 | 登入時 Explorer 可能還沒準備好，C# 版會沒有圖示 |
| 系統匣角標的圓 | GDI+ 的折線 | 真的圓 | 自己畫，不用 GDI+。邊緣像素的顏色會不同（`tray_image` 的測試記了容許的差距） |
| 開啟資料夾 | 直接交給 Shell | 路徑結尾補 `\` | 旁邊有同名的 `.exe` 時不會變成執行它 |
| 記憶體配置失敗 | 丟出 `OutOfMemoryException`，可以攔 | 行程直接中止，不會寫 error.log | 穩定版的 Rust 沒有攔截的方法 |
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
Rust 的測試（`tests/suite/golden/`）逐行比對。改了 C# 版的規則時重新產生：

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
