# 自行建置

[English](building.md) | 繁體中文

回到 [README](../README.zh-TW.md)。

## 建置

需求：.NET SDK 10（`global.json` 指定 `10.0.401` 起、允許較新的 feature band）、PowerShell 7。開發與測試環境是 Windows 11（x64）。

```powershell
git clone https://github.com/marvin3991/is-it-green-yet.git IsItGreenYet
cd IsItGreenYet
pwsh -File tools/publish.ps1
```

腳本會先跑完整單元測試，測試沒過就不產生輸出；接著重新產生圖示，最後一次輸出兩個 win-x64 單一執行檔到 `dist\`：

## 兩個執行檔

| 檔案 | 是什麼 | 大小 | 需要什麼 |
|---|---|---|---|
| `IsItGreenYet.exe` | App | 3,699,200 bytes（約 3.53 MiB） | 電腦需已安裝 [.NET 10 Desktop Runtime](https://dotnet.microsoft.com/download/dotnet/10.0) |
| `IsItGreenYet-cli.exe` | [命令列](cli.zh-TW.md) | 3,392,012 bytes（約 3.23 MiB） | 電腦需已安裝 .NET 10 Runtime（裝了 .NET 10 Desktop Runtime 就有：Desktop Runtime 的安裝程式包含 .NET Runtime） |

大小是版本 `0.5.0` 某一次建置的值（MiB 以 1024² bytes 換算），每次建置都可能不同。兩個都是相依框架版（framework-dependent），不含 .NET Runtime；release 不發自封式（self-contained），和規格不同的地方見[和設計規格的差異](spec-deviations.md)。自己用的話可以[建成自封式](#自封式自己用)。安裝 Runtime 的指令與缺 Runtime 時的提示見 [README 的系統需求](../README.zh-TW.md#系統需求)。`dist\` 只會有這兩個檔案。命令列的 `status --json` 只讀 App 寫的狀態，命令列自己不打 GitHub API，所以 `status --json` 要搭配執行中的 App 使用（見[命令列](cli.zh-TW.md)）。

## 自封式（自己用）

不想安裝 .NET Runtime 時，可以把它包進 exe：

```powershell
pwsh -File tools/publish.ps1 -SelfContained
```

- 兩個檔名不變，大小變成約 152 MiB（App）與 73 MiB（命令列）。執行時的記憶體和一般版本差不多。
- App 啟動時還會解壓 WPF 的原生 DLL：每次建置合計約 10 MiB，位置同[下一節](#執行檔的注意事項)的 `e_sqlite3.dll`，舊的不會自動清除。
- .NET 的安全性更新不會套用到已經建好的 exe：要更新 .NET SDK，再重新建置、換掉 exe。
- 只給自己用，不要散布：exe 裡多了 .NET 與 WPF 的執行階段，[THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) 沒有涵蓋。
- App 的新版本通知指的是 release 的一般版本，那個版本要安裝 Runtime。
- 只在有安裝 .NET 的電腦上執行過，確認 App 沒有載入安裝的 Runtime；還沒在沒有 .NET 的電腦上試過。

## 執行檔的注意事項

- 單一執行檔、沒有安裝程式，程式本身不寫 Program Files：裝好 Runtime 之後，把 exe 複製到資料夾直接執行。不要放在別人或瀏覽器能寫入的資料夾（例如下載資料夾），exe 旁邊的同名 DLL 或 `gh.exe` 會被載入（[已知限制第 37 項](known-limitations.zh-TW.md)）。程式自己的資料只寫在 `%LOCALAPPDATA%\IsItGreenYet`、HKCU 的開機自啟值與 Windows 認證管理員（使用 PAT 時），所以 exe 本身依設計不需要系統管理員權限（以一般權限執行還沒有實測）；安裝 Runtime 可能需要（見 [README 的系統需求](../README.zh-TW.md#系統需求)）。
- 需要的原生 DLL（SQLite 的 `e_sqlite3.dll`）已包進 exe，啟動時解壓到 `%TEMP%\.net\<執行檔名稱>\<雜湊>\`。每換一個版本就多一個雜湊子資料夾，舊的不會自動清除；程式沒在執行時，可以手動刪掉 `%TEMP%\.net\IsItGreenYet*\` 底下的舊資料夾。
- 建議把執行檔放在固定位置：Windows 11 依執行檔路徑記住系統匣圖示的釘選位置（第三方文件的說法，未經官方確認）。
- 系統匣圖示第一次出現時在 Windows 11 的「隱藏的圖示」區，要不要釘到工作列由你決定。「設定 > 個人化 > 工作列 > 其他系統匣圖示」裡顯示的名稱是 `IsItGreenYet`。
- 執行檔沒有程式碼簽章，見下一節。

## 沒有程式碼簽章

發行的 exe 沒有程式碼簽章。SmartScreen 的信譽看檔案雜湊與憑證，沒有簽章時每個新版本都從零開始（[微軟文件](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)），所以每一版都可能跳警告。使用者的處理順序如下，指令見 [README](../README.zh-TW.md#沒有程式碼簽章)：

1. 只從本專案的 Releases 下載。
2. Edge 攔下下載時，確認網址之後在下載清單選擇保留（確切的按鈕文字還沒有驗證）；Edge 明白說檔案有害時不要保留。
3. 比對 zip 的雜湊。這只防下載損毀，不防掉包。
4. 解壓縮到自己專用的資料夾，不要留在下載資料夾。
5. 雙擊 `IsItGreenYet.exe`；`IsItGreenYet-cli.exe` 要在 PowerShell 裡執行。
6. 只有畫面寫的是無法辨識的應用程式、發行者不明，才按「仍要執行」。
7. 紅色封鎖，或 Microsoft Defender 把檔案隔離時，停下來開 issue。

開著 [Smart App Control](https://learn.microsoft.com/en-us/windows/apps/develop/smart-app-control/overview) 的電腦可能完全跑不起來（沒有實測），公司政策也可能擋下。文件不教關閉 SmartScreen、不用萬用字元的 `Unblock-File`、不教繞過公司政策。SmartScreen 的畫面在 0.3.0 的[發版流程](#發版流程)第 4 步看過，文字補在 README；Edge 的下載畫面還沒看到。

## `publish.ps1` 的參數

| 參數 | 說明 |
|---|---|
| `-SkipTests` | 略過單元測試（會顯示警告） |
| `-SelfContained` | 輸出包含 .NET Runtime 的[自封式](#自封式自己用)，只給自己用 |
| `-OutputDirectory <路徑>` | 輸出資料夾，預設 `dist\`。會整個刪掉重建（不經過資源回收桶），所以不能指到磁碟根目錄、repo 根目錄或 repo 的上層資料夾；路徑是檔案，或資料夾裡有兩個發行檔以外的項目（包括隱藏檔與子資料夾，舊版留下的 `-selfcontained` exe 也算，要先手動刪除）時，跑測試之前就中止並列出第一個不符的名稱，什麼都不刪 |

## 開發時的一般指令

```powershell
dotnet build IsItGreenYet.slnx
dotnet test IsItGreenYet.slnx
dotnet run --project src/IsItGreenYet.App
dotnet run --project src/IsItGreenYet.Cli -- status --json
```

## 只重新產生圖示

只重新產生圖示（`-PreviewPath` 另外輸出 256／32／16 的放大預覽圖）：

```powershell
pwsh -File tools/generate-icon.ps1 -PreviewPath docs/icon-preview.png
```

## 發版流程

`.github/workflows/release.yml` 在推送 `v*.*.*` tag 時，把發行檔建成 **draft** release；專案作者確認內容之後，才手動發佈。.NET 版與 [Rust 版](rust.zh-TW.md)放在同一個 release，各一個 zip，版本號相同。Rust 版的發行檔只用這個 workflow 在 GitHub 的機器上建的：自己電腦建的 exe 裡有 Windows 使用者名稱。

1. 改 `src/IsItGreenYet.App/IsItGreenYet.App.csproj` 與 `src/IsItGreenYet.Cli/IsItGreenYet.Cli.csproj` 的 `<Version>`，兩個要相同；`src/IsItGreenYet.Mac/IsItGreenYet.Mac.csproj` 也改成同一個版本，否則 PR 的「macOS 版」job 會失敗（發行檔不含 macOS 版，下面的檢查不看它）。`rust/Cargo.toml` 的 `[workspace.package]` 的 `version` 也改成同一個版本，再到 `rust` 資料夾執行 `cargo update --workspace`，讓 `Cargo.lock` 裡這個工作區的套件跟上（CI 用 `--locked`，沒跟上會失敗）。
2. 開 PR、合併。
3. 在 `main` 上打 tag 並推送，tag 是 `v` 加上版本（例如 `v0.3.0`）：`git tag v0.3.0`、`git push origin v0.3.0`。
4. workflow 跑完後，到 Releases 頁面確認 draft 內容：`IsItGreenYet_dotnet.zip`、`IsItGreenYet_rust.zip`、`SHA256SUMS.txt`，以及 release notes（開頭是 `tools/release-notes.md` 的下載說明與 Slint 的標章，後面是自動產生的）。兩個 zip 裡各有 `IsItGreenYet.exe`、`IsItGreenYet-cli.exe`、`LICENSE` 與那個版本的 `THIRD-PARTY-NOTICES.md`。接著親手驗 CI 建的 exe：
   - 看「Rust 版（測試、建置、檢查）」job 的「檢查發行的 exe」步驟（`rust/tools/check-release.ps1`）。它確認兩個 exe 只匯入 Windows 內建的 DLL、大小沒有超過上限、版本資訊是這次的版本與 commit、裡面有 `LICENSE` 與 [rust/THIRD-PARTY-NOTICES.md](../rust/THIRD-PARTY-NOTICES.md) 的全文，而且 exe 裡的使用者資料夾路徑只有 runner 的帳號；不符時 workflow 就中止，不會有 draft。把它印出的兩個 exe 的雜湊記到 [testing/acceptance.md](testing/acceptance.md)。
   - 看「.NET 版（檢查、建置）」job 的「檢查發行的 exe」步驟（`tools/check-release-exes.ps1`）。它確認 bundle 清單、`e_sqlite3.dll` 的雜湊、host 區段（包括 apphost 的版本字串）與著作權欄位都符合 [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md) 的依據，不符時 workflow 就中止，不會有 draft。把它印出的 SDK 版本、apphost 的來源與版本字串，和上一版與聲明檔比對，連同兩個 exe 的雜湊記到 [testing/acceptance.md](testing/acceptance.md)。不一樣時先查原因；還沒 Publish 的 draft 可以刪掉，刪掉 tag 再重來。apphost 的版本字串不在聲明檔待確認第 4 項列的版本裡時，這一步會失敗、不會有 draft：先重查第 4 項並改聲明檔，再把新的版本字串加進腳本 `-AllowedHostVersions` 的預設值（單元測試會比對兩邊）；聲明檔內嵌在 exe，改了就要刪掉 tag（有 draft 的話一起刪），合併之後重打 tag。
   - 用瀏覽器下載 draft 的兩個 zip 與 `SHA256SUMS.txt`。要用瀏覽器才有網路標記（`Zone.Identifier`）：`curl.exe` 與 `Invoke-WebRequest` 不寫（2026-11-05 本機實測），`gh release download` 也不寫（2026-11-06 實跑）。
   - 照 [README](../README.zh-TW.md#沒有程式碼簽章) 的指令驗 SHA256。
   - 用檔案總管把兩個 zip 各自解壓縮到自己專用的資料夾，不要留在下載資料夾，也不要解到同一個資料夾（檔名相同）。檔案總管會把 zip 的網路標記帶到解出來的檔案上，`Expand-Archive` 不會（2026-12-27 在 Windows 11 用假檔案實測）。
   - 下面的執行與網路標記測試，兩個版本各做一次。
   - 先從系統匣結束正在跑的 App：App 是單一實例，第二份只會叫出第一份就結束，看到的會是舊版。啟動 draft 的 App，等主視窗出現後再跑命令列（`IsItGreenYet-cli.exe status --json`），確認 `appVersion` 是這次 tag 的版本，而且 `reason` 不是 `app_not_running` 或 `stale`。這兩個 `reason` 代表 `appVersion` 是上一份 App 留下的值：新的 App 還沒寫入或沒有跑起來，等幾秒再跑一次。記下 SmartScreen 與 Edge 的畫面，把實際的文字補進 README 與上面的[沒有程式碼簽章](#沒有程式碼簽章)。
   - 網路標記測試：用下面的指令把 exe 複製兩份，分別寫入 `ZoneId=2`、`ZoneId=3` 的 `Zone.Identifier`，從檔案總管雙擊，比較兩份跳不跳警告；App 是單一實例，換另一份之前先結束正在跑的那一份。電腦要連網。Zone 3 也沒跳警告時，這次比較不算數，不能拿來判斷 Zone 2；同一個雜湊先前按過「仍要執行」會不會影響結果，沒有資料。結果記下來：winget 裝的檔案會標成 Zone 2（讀 winget-cli 原始碼，要雜湊相符而且來源受信任），所以 Zone 2 仍跳警告時，winget 套件消不掉警告（推論）。測完刪掉這兩份與 `%TEMP%\.net\IsItGreenYet-zone*`（只有 .NET 版會解壓到那裡）。

     ```powershell
     Copy-Item .\IsItGreenYet.exe .\IsItGreenYet-zone2.exe
     Copy-Item .\IsItGreenYet.exe .\IsItGreenYet-zone3.exe
     Set-Content -LiteralPath .\IsItGreenYet-zone2.exe -Stream Zone.Identifier -Value "[ZoneTransfer]`r`nZoneId=2"
     Set-Content -LiteralPath .\IsItGreenYet-zone3.exe -Stream Zone.Identifier -Value "[ZoneTransfer]`r`nZoneId=3"
     ```

   - 把 release notes 裡自動產生的部分換成手寫的中英短版。開頭的下載說明（要下載哪個檔、沒有簽章、聲明在哪裡）與 Slint 的標章要留著：Rust 版用的 Slint 授權要求把標章放在下載頁。
5. 按 Publish。

tag 含 `-`（例如 `v0.3.0-beta.1`）時會標成 prerelease。`/releases/latest` 不回 prerelease，所以 App 不會通知這種版本。

發佈之後不撤下、不刪除 release，有問題就發更新的修正版。App 只記一個通知過的版本，撤下之後，比它舊而沒通知過的版本不會跳提示（[已知限制](known-limitations.zh-TW.md)第 45 項）。

以下任一項不符時，workflow 中止，不會產生 release：

- tag 去掉 `v` 之後，要等於兩個 csproj 的 `<Version>`，而且是合法的 SemVer。`rust/Cargo.toml` 的版本也要和 csproj 相同。
- tag 指向的 commit 要在 `main` 上，而且建立 release 時 tag 還指向這次建置的 commit（建置期間被移動就中止）。
- `THIRD-PARTY-NOTICES.md` 不能有 `RELEASE-BLOCKER` 標記。這個標記表示第三方聲明還有待辦：有新的待辦時加上，確認之後刪掉那一行。
- `tools/check-release-exes.ps1` 的檢查要全部通過，包括 apphost 的版本字串要是聲明檔待確認第 4 項列的版本（見第 4 步）。
- Rust 版的測試要全部通過，`rust/THIRD-PARTY-NOTICES.md` 要和相依套件一致（`rust/tools/notices.ps1 -Check`），`rust/tools/check-release.ps1` 的檢查要全部通過（見第 4 步）。
- 不能有同名的 release（包括 draft），不會覆蓋。

打 tag 之前可以先跑 dry-run：到 Actions 頁面手動執行 Release，或執行 `gh workflow run release.yml --ref main`（`--ref` 也可以是分支）。它會檢查兩個 csproj 與 `rust/Cargo.toml` 的版本一致、跑兩個版本的完整測試、建置並檢查兩個版本的 exe、包成兩個 zip 並產生雜湊，把產物上傳成 artifact `release-files`（保留 7 天），不建 release；有 `RELEASE-BLOCKER` 標記只顯示警告。
