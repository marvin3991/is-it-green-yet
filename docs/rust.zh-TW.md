# Rust 版（Windows）

[English](rust.md) | 繁體中文

回到 [README](../README.zh-TW.md)。

同一個 Windows App 用 Rust 重寫的版本，不需要安裝 .NET Runtime，常駐時用的記憶體也少很多。功能、文字、快速鍵、設定檔、快取與命令列的輸出都和 .NET 版相同，所以[使用說明](usage.zh-TW.md)、[命令列](cli.zh-TW.md)、[行為、資料位置與例外處理](behavior.zh-TW.md)與[認證與權限](authentication.zh-TW.md)都適用。這一頁只寫不同的地方。

[Releases](https://github.com/marvin3991/is-it-green-yet/releases/latest) 裡的 `IsItGreenYet_rust.zip` 就是這個版本；下載、比對雜湊與第一次執行的步驟照 README 的[下載與安裝](../README.zh-TW.md#下載與安裝)。`v0.4.1` 與更早的 release 只有 .NET 版，那些版本的 Rust 版要自己[建置](#建置)。

## 差多少

| 兩個版本同時收在系統匣 | .NET 版 | Rust 版 |
|---|---|---|
| 記憶體，工作管理員的數字 | 51 MB | 16 MB |
| 記憶體，私有位元組 | 99 MB | 20 MB |
| CPU，佔一個核心 | 0.9% | 0.3% |
| App 執行檔 | 152 MB（內含 .NET）；Releases 的約 3.5 MB，要另外安裝 .NET Desktop Runtime | 15.4 MB |

記憶體是 2026-12-24 19:57～20:55 每分鐘取樣一次、共 58 次的中位數，CPU 是同一段時間的平均：同一台 Windows 11 電腦、同一個帳號（約 80 個 repo、700 筆 run），兩個都開過主視窗再收起來。.NET 版是從 `main` 自己建置、內含 .NET 的版本，已經執行約 20 小時，Rust 版才剛啟動。Rust 版反覆操作兩小時之後另外量過一次，工作管理員 9 MB、私有位元組 23 MB。0.4.1 與更早的 .NET 版還沒有上面量的那一版裡減少記憶體的修改（0.5.0 才有），用過視窗之後會占更多。

Rust 版另外用 500 筆假資料量過：視窗開著時工作管理員約 18 MB、私有位元組約 20 MB，收進系統匣之後約 16 MB 與 18 MB，主視窗 0.3～0.7 秒出現。要重量一次，在 `rust` 資料夾執行 `pwsh -File tools/measure.ps1 -Runs 500`。

## 建置

不下載 zip、想自己建置時才需要：

- [rustup](https://rustup.rs/)。Rust 的版本由 `rust/rust-toolchain.toml` 決定，第一次建置時自動安裝。
- Visual Studio 2022 或 Build Tools 的「使用 C++ 的桌面開發」（連結器、C 編譯器與 Windows SDK）。

```powershell
git clone https://github.com/marvin3991/is-it-green-yet.git IsItGreenYet
cd IsItGreenYet\rust
cargo build --release --locked
```

兩個執行檔在 `rust\target\release\`，各自只有一個檔案，不必帶其他 DLL：

| 檔案 | 是什麼 | 大小 |
|---|---|---|
| `IsItGreenYet.exe` | App | 15.4 MB |
| `IsItGreenYet-cli.exe` | [命令列](cli.zh-TW.md) | 1.7 MB |

## 從 .NET 版換過來

1. 在系統匣圖示按右鍵，選「結束」。
2. 把 Rust 版的 `IsItGreenYet.exe`（`IsItGreenYet_rust.zip` 裡的，或自己建置的）放到原本的位置，換掉 .NET 版的 exe；有用命令列的話，`IsItGreenYet-cli.exe` 也一樣換掉。開機自動啟動記的是路徑，位置不變就不必重設。
3. 啟動它。設定、靜音、登入與快取都沿用。

換回去也是同樣的步驟。兩個版本用同一個資料夾與同一個單一實例名稱，所以一次只會有一個在執行。

想先和安裝的那一份同時開著比較，建置時加上 `preview`：

```powershell
cargo build --release --locked -p iigy-app --features preview --target-dir target/preview
```

執行檔在 `rust\target\preview\release\IsItGreenYet.exe`，不會蓋掉上面建好的那一個。主視窗的標題是 `IsItGreenYet (preview)`，系統匣圖示與提示則和正式版一樣。它用自己的資料夾（`%LOCALAPPDATA%\IsItGreenYet-preview`）、認證名稱與開機啟動項目。它不會更新 `IsItGreenYet-cli.exe` 讀的狀態。

## 和 .NET 版不同的地方

| 項目 | Rust 版 |
|---|---|
| 執行時的檔案 | 不解壓任何東西到 `%TEMP%\.net` |
| 視窗裡的下拉、選單與滑鼠停留提示 | 不會超出視窗；放不下時翻面、往內移或捲動 |
| 英文字母 | 大約窄 4%，少數文字換行的位置不同 |
| 表情符號 | 彩色（.NET 版是單色） |
| 滾輪 | 每個地方都照 Windows 的滾輪設定捲動 |
| 提示 | 系統匣選單開著，或正抓著視窗移動、縮放時，等那件事結束才出現 |
| 代理伺服器 | 用 Windows 的代理設定，包括自動設定指令碼（PAC）；環境變數 `HTTPS_PROXY`、`ALL_PROXY`、`NO_PROXY` 優先，但只支援不用帳號密碼的 HTTP 代理，位址是名稱或 IPv4。其他寫法（帶帳號密碼、SOCKS、`https://`、IPv6，.NET 版都可以用）會被略過，改用 Windows 的設定 |
| exe 旁邊的檔案 | 只從 Windows 的系統資料夾載入 DLL，只在 `PATH` 裡找 `gh`；旁邊的同名檔案不會被載入或執行（.NET 版的[已知限制](known-limitations.zh-TW.md)第 37 項） |
| 報讀軟體 | 連結與選單項目會讀成按鈕（可以勾選的是核取方塊）；捲到畫面外的項目，要捲進來或把焦點移過去才讀得到 |
| `error.log` | 沒有呼叫堆疊 |
| 記憶體不足 | 先等一下再試，一次最多等 30 秒；還是不夠時程式直接結束，不會跳訊息，也不會寫 `error.log` |

逐項的清單與原因在 [rust/ARCHITECTURE.md](../rust/ARCHITECTURE.md#刻意和-c-版不同的地方)，畫面邏輯的部分在 [rust/crates/presenter/README.md](../rust/crates/presenter/README.md#刻意和-c-版不同的地方)。

## 已知限制

- 執行檔沒有程式碼簽章，Windows 可能跳出警告，見 README 的[沒有程式碼簽章](../README.zh-TW.md#沒有程式碼簽章)。
- 自己建置的 exe 裡有建置時的資料夾路徑，包含你的 Windows 使用者名稱。Releases 的是在 GitHub 的機器上建的，發行檢查發現 exe 裡有其他使用者的資料夾就會中止。
- 少數罕用的符號（例如 ㍿、㌔）畫成空白。

## 授權

程式本身是 MIT。exe 裡的第三方元件見 [rust/THIRD-PARTY-NOTICES.md](../rust/THIRD-PARTY-NOTICES.md)，App 的設定頁與 `IsItGreenYet-cli.exe notices` 顯示的是同一份。

畫面用 [Slint](https://slint.dev/) 做的，依 Slint Royalty-free 2.0 授權使用：

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/v1.19.1/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev/)
