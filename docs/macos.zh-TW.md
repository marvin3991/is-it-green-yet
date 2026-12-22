# macOS 版

[English](macos.md) | 繁體中文

回到 [README](../README.zh-TW.md)。

選單列圖示加一個視窗，功能和 Windows 版相同：同一個監看引擎、同樣的篩選、通知、重跑與取消、雙語介面。[使用說明](usage.zh-TW.md)、[行為規格](behavior.zh-TW.md)與[認證與權限](authentication.zh-TW.md)都適用，這一頁只寫不同的地方。

## 需求與建置

- Apple Silicon 的 Mac，macOS 14 以上。實際執行過的只有 macOS 27.3。
- 目前沒有發行檔，要自己建置。需要 [.NET SDK 10](https://dotnet.microsoft.com/download/dotnet/10.0)（`10.0.401` 起）：

```bash
git clone https://github.com/marvin3991/is-it-green-yet.git
cd is-it-green-yet
tools/build-macos-app.sh
```

產生 `dist/IsItGreenYet.app`（約 105 MB，.NET 已經包在裡面），拖到「應用程式」資料夾就能用。預設用 gh CLI 登入，先執行過 `gh auth login` 即可。

這個 App 只有 ad-hoc 簽署，沒有 Apple Developer ID 簽章，也沒有公證：在自己建置的這台 Mac 可以直接打開，傳給別台 Mac 會被 Gatekeeper 擋下，所以只適合自己用。

## 和 Windows 版不同的地方

| 項目 | macOS 版 |
|---|---|
| 圖示 | 在螢幕上方的選單列。點一下打開選單，最上面直接寫進行中與失敗的數量；連線有問題時圖示右下角多一個「!」 |
| Dock | 有視窗打開時才出現在 Dock 與 `⌘Tab`；全部關掉後只剩選單列圖示 |
| 外觀 | 跟著系統的淺色與深色切換，用系統字型 |
| 提示視窗 | 在主螢幕右上角 |
| 快捷鍵 | `⌘R` 立即刷新、`⌘F` 搜尋、`⌘,` 設定、`⌘W` 關閉視窗、`⌘Q` 結束 |
| PAT | 存在登入鑰匙圈（服務名稱 `IsItGreenYet:github.com`） |
| 自動啟動 | 設定頁的「登入時自動啟動」，寫入 `~/Library/LaunchAgents/com.marvin3991.isitgreenyet.plist`，下次登入時生效 |
| 資料位置 | `~/Library/Application Support/IsItGreenYet` |
| gh 的位置 | 先照 `PATH` 找，再找 `/opt/homebrew/bin`、`/usr/local/bin`、`/opt/local/bin`、`~/.local/bin`：從 Finder 啟動的程式看不到終端機的 `PATH` |

## 已知限制

- 沒有 Intel 版，也沒有發行檔。新版本的提示照常出現，但 release 裡只有 Windows 的檔案，macOS 版要重新建置。
- 命令列（`IsItGreenYet-cli`）沒有打包進來。自己建置後 `status --json` 讀得到狀態；`--refresh` 只支援 Windows，在 macOS 會回 `app_not_running`。
- 用 PAT 登入時，每次重新建置之後，macOS 可能會再問一次要不要讓 IsItGreenYet 讀取鑰匙圈：ad-hoc 簽署的 App 每次建置都算不同的程式。按了「拒絕」時畫面只會顯示尚未登入，按「重新檢查」會再問一次。
- 在「系統設定 > 一般 > 登入項目」關掉自動啟動時，設定頁仍顯示已勾選。
- 點提示視窗會讓 IsItGreenYet 變成使用中的程式；提示出現時不會搶焦點。

## 解除安裝

1. 在設定頁取消「登入時自動啟動」並儲存，或刪除上表的 plist。
2. 從選單列圖示的選單選「結束」。
3. 有用 PAT 時，在「鑰匙圈存取」刪除 `IsItGreenYet:github.com`。
4. 刪除 `~/Library/Application Support/IsItGreenYet` 與 `IsItGreenYet.app`。
