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
| error.log 的內容 | 例外型別、訊息、呼叫堆疊 | 錯誤種類與訊息，沒有堆疊 | Rust 的錯誤不帶堆疊；panic 另記檔名與行號 |
| `SettingsChanged` | 和 App 共用同一個物件 | 帶一份複本 | Rust 不允許這種共用 |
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

翻譯過來的測試不夠：評估時故意放進 12 個移植錯誤，翻譯的測試抓到 4 個，拿兩邊輸出比對抓到 10 個。
