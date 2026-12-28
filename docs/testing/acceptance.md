# 實機驗收紀錄

第一、二階段的實機驗收紀錄，2026-10-30 從 README 搬來，2026-10-31 補上第一階段的手動測試與第二階段的補測。使用者文件見 [README](../../README.zh-TW.md)；文中提到的「已知限制第 N 項」在[已知限制](../known-limitations.zh-TW.md)。已知的問題見[已知限制](../known-limitations.zh-TW.md)，和設計規格不同的地方見[和設計規格的差異](../spec-deviations.md)，測試步驟見[手動測試清單](manual-checklist.md)。測試環境要注意的事見最後的[測試環境：MSIX 檔案導向](#測試環境msix-檔案導向)。

## 第一階段的驗收

第一階段的驗收（[設計規格](../specs/2026-10-24-design.md) §18，2026-10-26）：

- 第 1 項：Core 有 1,207 個單元測試全部通過；`tools/publish.ps1` 先跑測試，再輸出兩個執行檔（當時是 `3,207,327` 與 `157,785,153` bytes；目前的大小見[自行建置](../building.zh-TW.md#兩個執行檔)）。
- 第 2 項：用真實帳號挑 2 個 repo，各 10 筆 run 和 GitHub 逐筆比對狀態、標題、分支、觸發者、開始時間、耗時與順序，0 筆不一致；另挑 3 筆比對耗時，差距 0 秒（標準 ≤ 5 秒）。比對表含私人 repo 內容，依規格不進版控。
- 第 4 項：發佈版執行 1 小時（04:47:56～05:47:56），`api.log` 共 317 個請求（每分鐘 5.28；扣掉前 5 分鐘的啟動期是 5.07），304 佔 315 個（99.4%），只有 `/user` 與 `/rate_limit` 各回一次 200；E5（預設分支補抓）2 次都回 304；各端點每分鐘：push 探測 1.95、runs 2.4、workflow 清單 0.45、開啟中 PR 0.4，和 §6.7 的估算（平常每分鐘 5.0～6.5）一致。這 1 小時沒有 run 在跑；「job 推進期間 runs 列表是否維持 304」在第 3 項的測試 PR 期間觀察到：維持 304（見下一項）。這次用的執行檔是最後兩個修正（結束時寫入佇列裡的選擇、資料庫復原橫幅可關閉）之前的建置，兩者都不影響請求。
- 第 3 項：在本 repo 加上只做建置與測試的 CI（`.github/workflows/ci.yml`），用新增它的 PR（#3，目標分支 feat/phase1）觸發 CI，發佈版 App 開著觀察。CI 在 14:47:10 建立，App 14:47:24 顯示「1 進行中」與這一列（「進行中 · 已執行 …」每秒更新）；14:49:24 完成（成功），App 14:49:37 改成「0 進行中」、這一列「成功 · 2m 14s」（和 GitHub 的耗時一致），14:49:43 跳出提示「成功：（本 repo 當時的完整名稱）· CI #1」，約 5 秒後自動消失。PR #3 合併進 feat/phase1 後，PR #2 的 CI（2m 47s）也一樣：進行中、轉綠、提示都正確。`api.log`：push 探測一偵測到 push，立即查 workflow 清單（只在 PR 分支上的 workflow 也列得出來）、runs、開啟中 PR；job 推進期間 runs 列表每 15 秒一次、全部 304；完成時回 200，之後回到 30 秒的安靜間隔。系統匣圖示收在「隱藏的圖示」區，沒有直接看圖示本身：系統匣與摘要列用同一份快照、同一套整體狀態判斷，由摘要列的「1 進行中 → 0 進行中、0 失敗」推得系統匣由黃轉綠（實際外觀列在手動測試 M6、M36）。
- 第 5 項的[手動測試清單](manual-checklist.md)：2026-10-30～31 做了不需要專案作者在場的部分，見下一節。
- §18 另列的實測：repo 改名後的 API 回應已在第二階段驗收時實測（見[第二階段的實測結果](#第二階段的實測結果)的 R15）。另外兩項沒有建沙盒，2026-11-05 改讀公開 repo 的 API 回應（`GET /repos/{owner}/{repo}/actions/runs`），樣本都很少：
  - fork PR 的 run：`dotnet/runtime` 最近 50 筆成功的 run 有 15 筆 `head_repository.fork` 是 true。看其中 2 筆（event 是 `pull_request_target`）：`pull_requests` 是空的，`head_branch` 有值。對照是 `cli/cli` 同 repo 的 PR 1 筆，`pull_requests` 有 1 個。
  - 待核准的 run：`microsoft/vscode` 的 `status=action_required` 看 5 筆（2 個分支，都來自 fork，event 是 `pull_request`）：`status` 是 `completed`，`conclusion` 是 `action_required`，`pull_requests` 是空的。`RunStateMapper` 把這個結論當成等待核准。`status=waiting` 查 `cli/cli`、`dotnet/runtime`、`microsoft/vscode` 都是 0 筆，所以沒看到這個狀態的欄位。
  - 沒驗證：App 面對這些 run 的實際畫面，只有單元測試。

App 端沒有自動化 UI 測試（§17），畫面與 Windows 整合的行為要照手動測試清單在實機確認。

## 第一階段的手動測試

2026-10-30～31 照[手動測試清單](manual-checklist.md)做了不需要專案作者在場的項目。App 是 main `c37402d` 建置的 0.2.0（之後的 `803f9da` 只改文件）。

- 操作者用桌面自動化操作 App 的視窗，對工作列只能左鍵點擊。所以系統匣右鍵選單、系統設定（縮放、時區、系統時間、專注輔助、動畫效果）、睡眠與鎖定、硬體（拔插螢幕、停用網卡）、建立或刪除 PAT 這些項目都沒做，留給專案作者在場時做。
- 要改資料夾或設定檔的項目（M25、M26、M33、M37、M40、M41、M44、M45），都在 Claude 桌面 App 的封裝環境之外做（見[測試環境：MSIX 檔案導向](#測試環境msix-檔案導向)）：檔案操作與命令列經 WMI 啟動，App 經檔案總管啟動。開始前把 `%LOCALAPPDATA%\IsItGreenYet` 改名保留並另外備份，測完改回原名，SHA256 和備份相同。
- 要讓 run 完成或寫入的項目（M15～M19、M48），經專案作者同意後對 private 沙盒 repo 觸發 run。
- 除非另外寫出次數，每一項都只做了 1 次（n=1）。判定方式同下面第二階段的「結果欄的判定」。
- 52 項的結果：通過 15、部分通過 15、沒做 21、這台電腦做不了 1（M28）。M38 第一次沒有量到結束時的數字，2026-11-03～05 重測後改判通過。M27 原本沒做，2026-11-05 用環境變數模擬後改判部分通過。
- 2026-11-06 專案作者決定不做：M1、M2、M3、M6、M8、M10、M12、M20、M23 的 (b)(c)、M51。表格保留當時的紀錄。

| # | 結果 | 紀錄 |
|---|---|---|
| M1～M8 | 沒做 | 要停用網卡、睡眠、鎖定、專注輔助、拔插螢幕、改縮放、重啟檔案總管、重開機。M1 的「離線時啟動」由 M25 用代理模擬涵蓋一部分 |
| M9 | 通過 | App 收在系統匣時再執行一次 exe：第二份退出碼 0，只留一份，主視窗被叫出來 |
| M10～M14 | 沒做 | 要釘選系統匣、改時區、開機自啟後鎖定、改系統時間、系統匣右鍵 |
| M15 | 部分通過 | 「2 筆執行有變化（2 成功）」的彙總提示：游標停在上面超過原本的消失時間仍在，期間又有一筆完成，併成「3 筆執行有變化（3 成功）」；點其中一行，瀏覽器開那筆 run、提示關掉；另一則點 ✕，提示關掉，前景視窗按前按後都是同一個。缺：因為新的一筆併入會重新計時，「停留時暫停、移開後只倒數剩下的時間」沒有單獨證明；單筆點內文、彙總點空白處、點的時候另一個程式在前景打字，沒做 |
| M16 | 通過 | 提示開著時開 repo 管理頁，點提示的一行沒有反應、提示照時間留著（已知限制第 2 項）；關掉 repo 管理頁後，同一則提示的 ✕ 可以按 |
| M17 | 通過 | 雙擊標題列最大化（不蓋工作列）再還原；縮窄時依序隱藏分支 chip（約 900 寬）、開始時間（約 700 寬），最小 600 寬時標題以省略號截斷、有全文 tooltip；`Ctrl+F`、`Esc`、`Shift+F10`、`Enter` 照預期；repo、commit、PR、分支 chip 與 ⋯ 選單的「開啟 PR」都開到對的頁面；複製的 run 網址和 GitHub 上那筆 run 相同；「複製失敗 log」複製到「=== 執行（失敗）===」加上那個 job 的 log；「這筆完成時通知我」出現小鈴鐺、完成時發通知；「靜音此 repo」後清單從 245 筆變 228 筆，到 repo 管理頁取消靜音後回來 |
| M18 | 部分通過 | 進行中：圓弧旋轉、已執行時間每秒更新、超過預估時細進度條變黃；排隊中：「排隊 8s」「排隊 46s」持續增加；開始時間「剛剛」→「1 分鐘前」。缺：關閉動畫效果後是靜態圓弧（要改 Windows 設定）；沒有看到未超過預估時的預估剩餘時間（沙盒成功樣本約 30 秒，這次設 180 秒，一開始就超過） |
| M19 | 通過 | 開著 ⋯ 選單的 25 秒內，摘要列多了 1 筆，清單不新增、不重排；關掉選單但游標還停在 ⋯ 按鈕上時仍不更新；游標移開後新的 run 才插到最上面 |
| M20 | 沒做 | 要在 GitHub 網頁建立 PAT |
| M21 | 部分通過 | gh token 按「檢查連線」：「看得到 N 個 repo（其中私有 M 個）」（實際數字不記）與「X-OAuth-Scopes 判讀：沒有需要提示的問題」。缺：PAT 的部分 |
| M22 | 沒做 | 要以服務身分執行，一般桌面多半重現不了 |
| M23 | 部分通過 | (a) 已有資料時從 `GH_TOKEN` 設成無效值的環境啟動：中文橫幅「token 來自環境變數 GH_TOKEN／GITHUB_TOKEN，更新後要重新啟動 IsItGreenYet。」、英文「The token comes from the GH_TOKEN/GITHUB_TOKEN environment variable. Restart IsItGreenYet after you update it.」，都有「重新檢查」「開啟設定」，既有清單保留，35 秒內只有一筆 `/user` 401。缺：(b) gh 登出再登入、(c) 刪除 PAT；系統匣角標與 tooltip |
| M24 | 沒做 | 要一個沒有任何 repo 的帳號 |
| M25 | 部分通過 | 資料夾不存在時第一次啟動：先「正在載入」，幾秒內出現資料，介面是繁體中文（Windows 顯示語言是中文）。離線（只給這個行程設 `HTTPS_PROXY` 指到本機沒有服務的埠）：`/user` 失敗 3 次後（約 94 秒）出現「離線 · 尚未更新」橫幅與空狀態「目前離線，還沒有任何資料。」，都有「立即重試」。篩選到沒有結果：「目前的篩選條件沒有符合的執行。」與「清除篩選」。缺：「正在載入（已完成 x／y 個 repo）」的中間狀態太快，沒截到 |
| M26 | 通過 | `cache.db` 換成文字檔：改名為 `cache.db.corrupt-<時間戳>.bak` 並重建（新檔 4,096 bytes，重新抓資料），橫幅寫明 repo 的靜音與強制納入設定已遺失，「開啟 repo 管理」與 ✕ 都能用。`settings.json` 改成不合法的 JSON：改名為 `settings.json.broken-<時間戳>.bak`，橫幅「設定檔損毀，已改名保留並回復成預設值。」。error.log 都沒有新紀錄 |
| M27 | 部分通過 | 2026-11-05 用模擬做，沒有真的解除安裝（`2834a78` 建置的 0.2.0，apphost 10.0.14，n=1）。**`DOTNET_ROOT` 指空資料夾：** App 跳對話框，標題 `IsItGreenYet.exe`，按鈕 `Download it now` 與關閉（`關閉(&C)`，依系統語言），內文英文；對話框主文字是自訂控制項讀不到，由 exe 字串推得。命令列印英文錯誤與下載連結，退出碼 `-2147450749`。同一天用 `3fa5841` 的建置再跑一次命令列：退出碼相同，stdout 0 bytes，錯誤訊息在 stderr。**`DOTNET_ROOT` 指只有 `host\fxr` 與 `shared\Microsoft.NETCore.App` 的資料夾（只有 .NET Runtime）：** 命令列能跑（App 當時沒在執行，退出碼 4、`stale`；`3fa5841` 的建置 `--help` 退出碼 0）；App 跳同樣的對話框，提示缺 `Microsoft.WindowsDesktop.App` 10.0.0。缺：實際安裝（真的沒有 Runtime 的電腦、只裝 .NET Runtime、`winget` 指令、有沒有跳 UAC）；連結開到的頁面；只裝 Runtime 時 zh-Hant 的右鍵選單文字在不在 |
| M28 | 做不了 | 測試機沒有標準使用者權限的環境 |
| M29、M30 | 沒做 | 要結束檔案總管、系統匣右鍵 |
| M31 | 通過 | 「包含 fork」「包含協作 repo」各儲存一次：重抓 repo 清單，repo 管理頁的監看中與略過數跟著變；「忽略 GH_TOKEN／GITHUB_TOKEN」勾與不勾各儲存一次：各重新驗證一次（`GET /user`）。整段沒有 POST，測完設定還原 |
| M32 | 通過 | repo 管理頁：`Ctrl+F` 進搜尋框，有字時 `Esc` 清空、再 `Esc` 關閉。設定頁：焦點在欄位時 `Esc` 等於取消；PAT 輸入框按 `Enter` 觸發「儲存」 |
| M33 | 通過 | 資料夾位置換成同名空檔案：對話框「無法建立資料夾「…\IsItGreenYet」，程式無法儲存資料。原因：…」，按確定後程式結束 |
| M34 | 部分通過 | 設定頁的「開啟資料夾」：檔案總管開 `%LOCALAPPDATA%\IsItGreenYet`。缺：系統匣右鍵那一個 |
| M35 | 通過 | `api.log`、`error.log` 搜 `gh[opusr]_`、`github_pat_` 都沒有結果，也沒有簽名網址的查詢字串；`api.log` 有 `/user` 這一行 |
| M36 | 沒做 | 要看工作列、淺色工作列上的圖示 |
| M37 | 部分通過 | 「關閉時收到系統匣」關掉、用 ✕ 結束（和系統匣「結束」同一條關閉路徑）。剛靜音某個 repo 就結束，重新啟動後仍是靜音。結束後立刻再執行 exe：舊行程已經結束，新的一份正常出現，已知限制第 5 項沒有重現（兩次操作之間隔了幾秒） |
| M38 | 通過 | 2026-11-03 22:32 起重測，同一個行程連續執行 26.5 小時（`1de67f1` 建置的 0.2.0，約每 15 分鐘取樣，共 108 列）；一般使用，沒有安排反覆開關視窗或切換語言。**結果：**「記憶體（使用中的私人工作集）」74.6 → 41.7 MiB（範圍 21.4～80.9），控制代碼 993 → 989（898～1,034），執行緒 31 → 26（23～32），GDI 40 → 55（40～60），USER 50 → 54（49～56），沒有持續上升。**Private Bytes** 119 → 196.6 MiB（最高 197.8）不是一路上升：11-04 00:45～09:00 持平約 166～169，09:00～11:00 降到約 134，15:30～21:15 持平約 139～142，22:00～22:30 升到約 195，之後持平到結束，這次上升沒有看到回落。結束前做了兩次完整 GC：受管理堆積 10.6、11.1 MB（工具警告資料可能不完整），GC 已認可 28～32 MB，Private Bytes 只降 8、2 MiB，所以大部分不在受管理堆積，是誰配置的沒有查。沒有找到洩漏的證據，但主視窗開著、長時間轉圈的情況只有這幾段，排除不了。**CPU：** 閒置約 0.2% 單核（11-04 00:45～09:00），最高是第一晚 23:15～00:30 平均約 21%（最高一格 24.7%；這台有 20 個邏輯處理器，約全機的 1.2%）。結束前有 2 筆 run 進行中時分開測（各 4.5～11 分鐘，n=1）：收在系統匣 0.14%、0.21%；主視窗開著、進行中的圖示在轉 13.35%；同一個視窗用 Status 篩選藏起進行中的列 0.27%，所以是進行中的旋轉圖示造成的，主視窗本身不貴。圖示改成每秒最多 30 幀（#24）之後，主視窗開著、圖示在轉約 3.93%（5 分鐘，n=1；2 筆 run 時 4.51%，1 筆時 3.70%），目視一樣順。不確定的有兩點：第一晚約 25%、這次 13% 的差距原因；第一晚 22:55～約 23:21 也有 run 進行中、當時的紀錄寫主視窗開著，CPU 卻很低，圖示有沒有在畫面上沒有紀錄。**其他：** `api.log` 10,621 個請求：304 有 10,370、200 有 249、500 有 1、401 有 1（換 gh token 的時段，約 85 秒後 `/user` 成功，之後正常）；`error.log` 只多 1 筆（那個 500），沒有資料庫錯誤。**第一次量測：** 2026-10-31 01:01 起（起點：私有記憶體 115.9 MiB、控制代碼 1,008、執行緒 35），App 最後一次寫入資料是當天 23:33（約 22.5 小時），11-01 15:06 查的時候已不在。時間吻合 10-31 23:33:48 Windows Update 要求的重新啟動（系統事件 1074），事件記錄沒有這個程式當掉的紀錄，App 也沒有設開機自啟；沒有直接證據。沒有量到結束時的數字 |
| M39 | 沒做 | 要改登錄檔的開機自啟值 |
| M40 | 部分通過 | (a) 沒有快取、`GH_TOKEN` 是無效值：空狀態「尚未登入 GitHub」與 token 來自環境變數的說明，有「重新檢查」「開啟設定」；`/user` 401 一次後沒有請求。缺：(b) gh 登出 |
| M41 | 通過 | `cache.db` 換成文字檔並被另一個程式開著（不允許改名）：對話框「無法建立或開啟快取資料庫：」加上路徑與原因（檔案被另一個程式使用），按確定後程式結束；`cache.db` 沒有被改名；error.log「快取資料庫初始化失敗」。放開後再啟動，同 M26 改名並重建 |
| M42 | 部分通過 | (c) 錯誤對話框：剛出現時「確定」看起來沒有白框（截圖較小），按 `Tab` 後出現；`Ctrl+C` 複製到標題加整段訊息；選取訊息後右鍵是深色選單，只有「複製」可用。缺：(a) 系統匣右鍵、(b) 主畫面的滑鼠停留與選單方向鍵（部分在 M17 看到）、(c) 的錯誤音效與 `Esc`、(d) 縮放、(e) Windows 10 |
| M43 | 部分通過 | 關掉「設定檔損毀」橫幅、開過一次 Status 篩選後換成 English：摘要列、篩選列與選項、時間、標題列 tooltip 立即換成英文，關掉的橫幅沒有再出現；換回繁體中文也立即換回；重新啟動後仍是繁體中文，`settings.json` 有 `language`。缺：repo 管理頁開著時換語言（要從系統匣開設定頁）、系統匣選單與 tooltip |
| M44 | 部分通過 | `settings.json` 存在但沒有 `language`：繁體中文（這台 Windows 顯示語言是中文，和「依 Windows 顯示語言」分不出來）。缺：非中文顯示語言的帳號 |
| M45 | 通過 | `{"language":"en"}` 照 M41：英文對話框「Couldn't create or open the cache database: …」與「OK」；`{"language":"en","alwaysOnTop":"yes"}`（欄位型別錯誤）：繁體中文對話框 |
| M46 | 通過 | 相依框架版與自封式版本，在繁體中文與英文介面下，搜尋框右鍵分別是「剪下(T)、複製(C)、貼上(P)」與「Cut、Copy、Paste」 |
| M47 | 部分通過 | 用滑鼠開設定頁時「儲存」沒有焦點框，用鍵盤移到它時才出現。缺：PAT 驗證期間按鈕停用 |
| M48 | 通過 | 成功提示停留改 60 秒、失敗改 120 秒（測完改回 5、12）：先單筆成功提示（青綠框，直接出現在右下角），失敗完成後換成「2 筆執行有變化（1 失敗、1 成功）」，框線變紅 |
| M49 | 通過 | 第二行沒有連結的地方 tooltip 是全文，含被隱藏的觸發者、第 N 次嘗試與分支；repo 名稱與 commit 各有自己的 tooltip（完整名稱、完整 SHA） |
| M50 | 部分通過 | PAT 輸入框、設定頁的數字欄位、錯誤對話框選取的訊息：右鍵都是深色、圓角、右邊有快速鍵的選單。缺：repo 管理頁的搜尋框沒有另外測 |
| M51 | 沒做 | 要改縮放 |
| M52 | 部分通過 | 英文介面的 M41（同 M45）與 M23 (a) 照預期。缺：英文的 M1、M14；離線、未登入與無法更新同時出現時的系統匣 tooltip |

## 第二階段的實測結果

2026-10-30 的實機驗收，對應[第二階段設計規格](../specs/2026-10-29-phase2-design.md) §16.2 的 R1～R15 與手動測試 M53～M60。App 是 `830ec54` 的發佈版（`830ec54` 是 PR #6 分支上的 commit，PR #6 以 squash 合併成 main 的 `c37402d`；兩者建置出的四個執行檔大小相同），用真實帳號執行（之後的修正見[和設計規格的差異](../spec-deviations.md)的「排隊時間」；PR #8、#10～#15 與 2026-11-03 的第一次載入修正也改了監看引擎，沒有用新版重測的紀錄）。寫入都對 private 沙盒 repo（名稱不寫進 repo；`Sandbox` workflow 見第二階段設計規格 §16.1）。每一批寫入（觸發、重跑、取消、改 workflow 檔、停用 workflow、改名）都在執行前經專案作者同意；其中一批原本只打算用 `gh api` 送 1 個取消，實際送出 2 個，這筆 run 的取消總數仍是同意的 2 個（見 R5、R7）。測完沙盒的 workflow 檔、workflow 的啟用狀態、repo 名稱，以及 App 的寫入開關、認證方式與語言都已還原。

- 除非另外寫出次數，每一項都只做了 1 次（n=1）。
- 秒數是 `api.log` 的時間與 GitHub 回應裡的時間相減。
- 「用 `gh api`」是不經過 App、直接對 GitHub 送請求：App 做不到、或這次沒機會由 App 送的項目才這樣做，表裡寫明。
- 結果欄的判定：規格要查的事都有答案、[手動測試清單](manual-checklist.md)那一項的步驟都做了而且有紀錄，才是「通過」。只要有一個步驟沒做或沒有紀錄，或規格要查的事有一部分沒有答案，就是「部分通過」，並寫出缺的部分（「缺：」）。設想的情況根本沒有做出來的是「沒有照設想走到」，表裡寫改測了什麼。R 項沒有手動測試清單的步驟，對照第二階段設計規格 §16.2 的「要查清楚的事」與「做法」。2026-10-30 時，23 項裡通過 7 項、部分通過 14 項、沒有照設想走到 2 項；2026-10-31 補測 R6（強制取消）後，R6、R11、M59 改判通過，變成通過 10、部分通過 12、沒有照設想走到 1（R13）。
- 標「（讀程式推得）」的是沒有實際看到、從程式推得的部分；引用的畫面文字和驗收紀錄不同時，寫明以程式為準。

### R1～R15

| # | 項目 | 結果 | 實測紀錄 |
|---|---|---|---|
| R1 | 不帶 body 的重跑；新的嘗試多久看得到；哪些欄位會變 | 通過 | App「重跑失敗的 job」：POST 回 201（471 ms），不帶 body 被接受，所以不改成送 `{}`。0.45 秒後查一次這筆 run（200）；從 POST 起 17 秒內的 runs 清單已經看到新的嘗試，所以 `RerunConfirmTimeout`（5 分鐘）不改。GitHub：run id 不變、`run_attempt` 1 → 2、`created_at` 不變、`run_started_at` 換成這次重跑的時間、`actor` 與 `triggering_actor` 不變。待確認的重跑已清掉，error.log 沒有增加 |
| R2 | 整個 run 重跑 | 通過 | App「整個 run 重跑」：POST 201，0.33 秒後查一次這筆 run；第 2 次嘗試在 POST 後約 1 秒開始、約 29 秒後成功，`created_at` 不變。通知紀錄：第 1 次嘗試是「你觸發的 run 成功」，第 2 次是在 App 內重跑的「完成時通知我」。待確認的重跑已清掉，error.log 沒有增加 |
| R3 | 取消期間 API 的 status、多久完成 | 通過 | App「取消這次執行」（600 秒的 run，開始跑之後）：POST 202；之後 0.36 秒、15 秒各查一次這筆 run（15 秒是 `ActiveRepoInterval`）。取消期間 GitHub 一直回 `status: in_progress`、`conclusion: null`，約 16 秒後變成 `completed`＋`cancelled`；App 下一次 runs 清單讀到已完成，「取消中」清掉。同一筆重跑後（R7）再取消一次約 17 秒，R11 英文介面取消的那一筆約 16 秒 |
| R4 | 取消排隊中的 run | 通過 | `queue=true` 觸發兩筆（各 60 秒），第二筆因 concurrency 是 `status: pending`。App 取消這一筆：POST 202，約 2 秒後 `completed`＋`cancelled`；另一筆照常成功。排隊中的列在時間欄顯示「取消中」（R11） |
| R5 | 409 什麼時候出現；對取消中的 run 再送一次取消 | 通過（用 `gh api`） | 對已完成的 run 送取消：409「Cannot cancel a workflow run that is completed.」。對取消中的 run 再送一次：202、body `{}`，不是 409。App 對已完成的 run 停用取消，所以前一項用 `gh api` 送；取消中的那一筆，第一次取消與再送的一次（都回 202）也都是用 `gh api` 送的：App 自己的取消因為按確認前嘗試次數已經改變，沒有送出（R7） |
| R6 | 強制取消 | 通過（2026-10-31 重測） | **2026-10-31 重測**：沙盒 workflow 暫時加一個和主要 job 平行的收尾 job，job 層級條件是 `always() && inputs.always_job`（sleep 600 秒）。App 開啟寫入功能後「取消這次執行」：POST 202，主要 job 約 15 秒後 `cancelled`，收尾 job 繼續跑，run 一直是 `in_progress`；取消中 App 約每 15 秒查一次這筆 run，全部 304。取消受理後約 5 分 19 秒開選單，「強制取消」已經出現，「取消這次執行」停用（原因「已送出取消」）；確認框「要強制取消嗎？」「會略過 always() 這類條件，清理用的 job 可能不會執行。」；POST `force-cancel` 202，收尾 job 與整個 run 在 1 秒內 `cancelled`，App 隨後把這一列改成灰色、「取消中」清掉。訊息條是「已送出取消。」（強制取消共用這句）。測完沙盒 workflow 還原，寫入功能關閉；整段 App 只送了這 2 個 POST。**2026-10-30 第一次**（沒有照設想走到）：沙盒 workflow 暫時加一個 step 層級 `always()` 的收尾步驟（sleep 480 秒）。App 取消（202）後列顯示「已執行 1m 12s · 取消中」；原本的步驟被取消，收尾步驟接著開始跑，GitHub 在取消後約 5 分鐘直接結束這個 job（`cancelled`，收尾步驟沒有 `completed_at`），App 7 秒後讀到。強制取消要取消滿 5 分鐘才出現，run 先結束了，所以這次 App 沒有出現強制取消。補測：另一筆用 `gh api` 送 force-cancel → 202、body `{}`，4 秒內 `cancelled`，收尾步驟完全沒跑。依 GitHub 文件，job 層級 `if: always()` 的 job 不會被標記取消、5 分鐘後仍會繼續跑，強制取消是為這種情況設計的（沒有實測）；`CancelGraceBeforeForce` 維持 5 分鐘（已知限制第 34 項） |
| R7 | 對已取消的 run 用「重跑失敗的 job」 | 通過 | App 對 R3 取消的 run 送出 → 201，新的嘗試開始，第二階段設計規格 §7.1 那一格維持「可以」。POST 後 0.36 秒查到的仍是 `run_attempt` 1、`status: queued`（GitHub 稍後才把嘗試次數加 1），App 照規格當成重跑已確認（已知限制第 29 項）；這筆回應的 `run_started_at` 已經是新的。之後開取消的確認框顯示「第 1 次嘗試」，按確認前 App 已更新成第 2 次，回「這筆 run 已經有新的嘗試，沒有送出；…」，沒有 POST。重跑後排隊中的列顯示「排隊 33m 30s」（從最初的 `created_at` 算），驗收後已修正（見[和設計規格的差異](../spec-deviations.md)的「排隊時間」） |
| R8 | workflow 停用時重跑 | 部分通過（用 `gh api`） | `gh workflow disable` 後，F5 與命令列 `--refresh` 都不會重抓 workflow 清單（`WorkflowsRefresh` 3600 秒），App 仍當它是啟用中，重跑項目沒有停用（讀程式推得）。用 `gh api` 送整個 run 重跑 → 403「Unable to retry disabled workflow」（`X-Accepted-OAuth-Scopes` 是空的）。App 碰到時會歸成「存取被拒」並附上這段訊息、不停用寫入（讀程式推得；已知限制第 30 項）。測完已重新啟用。缺：重跑失敗的 job 沒有送；App 收到這個 403 時的畫面沒有實測（重跑是用 `gh api` 送的） |
| R9 | 缺 Actions write 的 403 與 `X-Accepted-GitHub-Permissions` | 部分通過 | 專案作者自己把唯讀的 fine-grained PAT 貼進 App。App「整個 run 重跑」→ 403；錯誤對話框「權限不足，沒有執行：缺少 Actions write（需要 actions=write）。這個 repo 的寫入已停用。」與「GitHub 的訊息：Resource not accessible by personal access token」；之後這個 repo 的寫入項目停用，tooltip「缺少權限。到設定頁按「檢查連線」可以重新檢查」（文字依程式；驗收紀錄記成逗號）；GitHub 上沒有被重跑。R15 時換回 gh token，重跑項目恢復可用。測完認證方式還原成 gh CLI，PAT 已從認證管理員刪除。缺：`X-Accepted-GitHub-Permissions` 的實際值沒有記下，header 沒有值時對話框同樣寫 `actions=write`，從畫面分不出來（不確定） |
| R10 | 重跑後再失敗會通知；取消不發失敗通知 | 部分通過 | R1 的第 2 次嘗試再失敗：通知去重紀錄有一筆在 App 內重跑的「完成時通知我」（只發一則；第 1 次嘗試是「追蹤中的 run 失敗」）。R3 取消的 run 沒有任何通知紀錄。R7 重跑的那一筆被取消時，發的是「完成時通知我」那一則，沒有失敗通知。缺：提示視窗本身有沒有出現，紀錄裡沒有寫（不確定） |
| R11 | 「取消中」的畫面、強制取消的出現時機、中英文寬度 | 通過（2026-10-31 補上強制取消） | 中文：排隊中的列時間欄「取消中」、訊息條「已送出取消。」；進行中的列「已執行 1m 12s · 取消中」。英文：確認框「Cancel this run?」「Attempt 1 · Branch main」「Jobs with conditions like if: always() will keep running until they finish.」，按鈕「No」「Cancel run」；列「Elapsed 49s · Cancelling」、訊息條「Cancellation requested.」。寬度用量測工具重量，斷點不用改（[docs/design-notes.md](../design-notes.md) 的「「取消中」的寬度重量」）；視窗窄於 `777` 時，進行中的列看不到「取消中」（已知限制第 35 項）。2026-10-30 缺強制取消的出現時機；2026-10-31 R6 重測時，取消受理滿 5 分鐘後選單出現「強制取消」 |
| R12 | 命令列 | 部分通過 | App 在跑時 pwsh 7、Windows PowerShell 5.1、cmd 的退出碼都是 1（failure），stdout 一行純 ASCII；5.1 的 `ConvertFrom-Json` 解得開；cmd 參數錯誤回 4。App 沒在跑與剛結束時回 4 `app_not_running`，stderr 英文一行。`--refresh` 見下方「命令列的刷新訊號」，損毀改名見下方「資料庫損毀改名」。缺：Windows Terminal 與傳統主控台視窗沒有分開各跑一次（這次都是轉向輸出）；`ConvertFrom-Json` 解開後中文是否正確，紀錄裡沒有寫 |
| R13 | 對 `startup_failure` 的 run 整個重跑 | 沒有照設想走到 | 在 job 加一個不存在的鍵再 push：得到 `status: completed`、`conclusion: failure`（不是 `startup_failure`），0 個 job，run 的名稱變成 workflow 檔的路徑。用 `gh api` 整個重跑與重跑失敗的 job 都回 403「This workflow run cannot be retried」。App 當成一般的失敗（發了「追蹤中的 run 失敗」通知），重跑項目可以按（讀程式推得；已知限制第 31 項）。`startup_failure` 沒有重現，第二階段設計規格 §7.1 的 `startup_failure` 規則只有單元測試。沙盒 workflow 已還原 |
| R14 | `permissions` 與升級後第一次啟動 | 部分通過 | 用第一階段的 `cache.db` 啟動：13 張表變 16 張，`schema_version` 仍是 1；repo 清單的兩個網址都重抓完整回應（200）；`repo_permissions` 每個 repo 一列，全部可寫（`can_push=1`）；api.log 沒有 POST，error.log 沒有增加。缺：權限的值沒有逐一和 GitHub 上各 repo 的實際權限對照，紀錄只有全部 `can_push=1`，「值正確」是推得的 |
| R15 | repo 改名後送寫入 | 通過 | 「整個 run 重跑」的確認框開著時把 repo 改名，再按確認：舊名稱的 POST 回 307，`Location` 是 `/repositories/{id}/...`；App 不跟隨，錯誤對話框「repo 的位置已經改變（轉址），寫入不跟著轉過去，沒有執行。等清單更新成新名稱後再試一次。」與「GitHub 的訊息：Moved Permanently」，GitHub 上沒有被重跑。之後 App 查這筆 run 收到 301（讀取照常跟隨），2 秒內重抓 repo 清單，runs 與 workflow 清單改用新名稱（200）。改回原名後（repo id 不變）App 的資料也回到原名。第一階段的改名行為（只讀）：舊名稱的 repo、workflow 清單、runs 清單不論帶不帶 `If-None-Match` 都回 301（不是 304），`Location` 是 `/repositories/{id}/...`、保留 query string，跟隨後 200 |

### M53～M60

| # | 項目 | 結果 | 實測紀錄 |
|---|---|---|---|
| M53 | 寫入功能預設關閉 | 部分通過 | 寫入關閉時 run 選單沒有寫入項目與分隔線（專案作者目視）；從啟動到從系統匣結束，api.log 沒有 POST。缺：沒有記下開選單的是哪幾種 run（步驟要已完成與進行中各一次）；`settings.json` 原本有沒有 `allowWriteActions` 這個欄位，紀錄裡沒有 |
| M54 | 開啟寫入功能 | 部分通過 | 開啟後選單多一條分隔線與寫入項目（已取消的 run 見 M59）；取消勾選並儲存後只剩開啟 run、開啟 commit、複製 run 網址、靜音此 repo，沒有分隔線。缺：失敗與進行中的 run 的選單沒有逐項記錄（R1、R3 時有從這兩種 run 的選單送出）；強制取消在驗收期間沒有出現過（R6）。2026-10-31 補：進行中的 run 的選單是分隔線＋「重跑失敗的 job」「整個 run 重跑」（停用）＋「取消這次執行」，取消受理滿 5 分鐘仍未完成時多「強制取消」；失敗的 run 開啟寫入後的選單仍沒有記錄 |
| M55 | 確認對話框 | 部分通過 | 預設焦點在「不要」；`Enter`（等於按「不要」）與 `Esc` 都關閉對話框、沒有 POST（兩次都先截圖確認對話框開著）。缺：用滑鼠按「不要」，紀錄裡沒有單獨一項 |
| M56 | 送出期間清單重排 | 部分通過 | 「整個 run 重跑」的確認框開著時觸發另一筆 run，用命令列 `--refresh` 刷新，清單重排、原本那一筆被擠出可見範圍；按確認後 api.log 唯一的 POST 是原本那一筆的 run id（201），它變成第 2 次嘗試，新的那筆沒有被動到。缺：紀錄裡沒有用「複製 run 網址」記 run id 這一步（run id 是觸發那筆 run 時就記下的） |
| M57 | 離線時按重跑 | 部分通過 | 沒有停用網卡，改用環境變數 `HTTPS_PROXY`、`HTTP_PROXY` 指到本機沒有服務的埠（`http://127.0.0.1:9`）重新啟動 App，只有這個行程連不出去（事先在另一個 pwsh 子行程確認過 .NET 10 的 `HttpClient` 會用 `HTTPS_PROXY`：設了變數時連線被拒，不設時正常回應）。`/user`、`/rate_limit` 約 2 秒失敗（狀態 0），出現離線橫幅與「立即重試」，命令列的 `connection.offline` 是 `true`。(a)：開寫入後選單有分隔線與 3 個寫入項目，全部停用，tooltip「目前離線」，整段沒有 POST。缺：(a) 的離線是用代理做的，不是停用網卡；(b) 沒做：App 一啟動就離線，叫不出確認框，「目前離線，沒有送出。」只有單元測試 |
| M58 | 換介面語言 | 部分通過 | 設定頁換成 English 後整個介面立即換英文，停用項目的 tooltip 變成「Already finished」；英文介面下取消一筆 run，列是「Elapsed 49s · Cancelling」；取消中換回繁體中文，同一列立即變成「已執行 58s · 取消中」。缺：取消中從中文換成英文這個方向沒有做到（前一次切英文時，取消已經完成）；取消中時開 ⋯ 選單看停用原因，紀錄裡沒有 |
| M59 | 停用項目的 tooltip | 通過（2026-10-31 補上「還沒完成」） | 已取消的 run 的選單依序是開啟 run、開啟 commit、複製 run 網址、靜音此 repo、分隔線、重跑失敗的 job（可用）、整個 run 重跑（可用）、取消這次執行（停用），沒有強制取消；滑過停用的項目出現「已完成」。驗收期間另外看到的停用原因：「目前離線」（M57）、「缺少權限。到設定頁按「檢查連線」可以重新檢查」（R9；文字依程式，驗收紀錄記成逗號）。2026-10-30 缺對進行中的 run 停在停用的重跑項目上；2026-10-31 補：tooltip 是「還沒完成」，取消中停在停用的「取消這次執行」上是「已送出取消」 |
| M60 | 命令列在三種 shell | 部分通過 | 同 R12（缺的部分也相同） |

### 命令列的刷新訊號

| 情境 | 結果 |
|---|---|
| App 在跑 | `status --json` 退出碼 1（failure）；`--refresh` 15 秒後回來，`refreshed: true`、`refreshPartial: false` |
| App 在跑時再執行一次 exe | 第二份退出碼 0，只留一個行程；之後 `--refresh` 31 秒後回來，`refreshed: true` |
| 從系統匣結束 | 沒有行程，`stopped_at` 已寫；`status --json` 與 `--refresh` 都回 4 `app_not_running`（stderr 英文一行）；error.log 沒有增加，整段沒有 POST |
| 結束後重新啟動，1.5 秒後送 `--refresh` | 15 秒後回來，`refreshed: true`；`stopped_at` 清成 `null` |

### 資料庫損毀改名

R12 的最後一項。結束 App、備份之後把 `cache.db` 前 100 bytes（SQLite 檔頭）蓋成亂碼，命令列在迴圈裡執行時啟動 App。測完從備份還原，`cache.db`、`cache.db-wal`、`cache.db-shm`、`settings.json`、`error.log` 的 SHA256 都和備份相同。

> 2026-10-31 補充：這一段的 App 與命令列都是從 Claude 桌面 App 的工作階段啟動的，受 [MSIX 檔案導向](#測試環境msix-檔案導向)影響。依 2026-10-31 的重現實驗推得：壞檔改名後，SQLite 開同一路徑時落到實體位置另一份 10/26～27 的舊 `cache.db`，所以下面說的「重建」其實是打開那份舊檔、補上缺的表，不是建一份空白的資料庫。改名與重新抓資料的行為不受影響。空白重建在 2026-10-31 於封裝環境外重做過（[第一階段的手動測試](#第一階段的手動測試) M26、M41）；命令列在重建期間迴圈讀取的部分沒有在封裝環境外重做。

- 只蓋掉 `cache.db` 的檔頭：`cache.db-wal` 裡有第 1 頁，SQLite 照樣讀得到，App 與命令列都正常，沒有判定成損毀。
- App 結束後把 `cache.db` 與 `cache.db-wal` 的檔頭都蓋掉：命令列立刻回 4 `db_error`（stderr 英文一行），沒有建立或改名任何檔案。
- 命令列每 100 毫秒執行一次（2 分鐘共 359 次）的期間啟動 App：不到 1 秒就把壞檔改名成 `cache.db.corrupt-<時間戳>.bak` 並重建，error.log 沒有新紀錄；重建後 16 張表，重新抓到 repo 清單與權限，狀態表有寫。命令列依序回 4 `db_error` → 3 `no_status`（App 啟動後約 0.7 秒）→ 4 `data_stale`（約 2.4 秒，已知限制第 33 項）→ 0（約 3.4 秒）。改名沒有被命令列的唯讀連線擋住（n=1）。
- 重建後的 `cache.db` 在檔案總管顯示的建立時間是 10/26、修改時間是 10/27，不是當下。原因（2026-10-31 重現，套到這次是推得）：上面補充說的 MSIX 導向，「重建」開到的是實體位置那份舊檔；WAL 模式下主檔要到檢查點才寫入，修改時間停在 10/27。另外，NTFS 的檔案系統通道會讓 15 秒內在同一資料夾重建的同名檔沿用舊檔的建立時間（修改時間不會），所以一般環境下重建後的建立時間也會是舊的。程式不讀檔案時間，資料新舊看的是資料庫內容（狀態表的寫入時間與心跳），不受影響；要知道什麼時候重建的，看 `.bak` 檔名裡的時間戳。

### 其他觀察

- 手動觸發的 run 在安靜的 repo 不會馬上出現在 App（間隔最長 300 秒，同[行為規格](../behavior.zh-TW.md#行為規格)的「新 run 出現的時間」）；驗收時用命令列 `--refresh` 叫 App 刷新。
- 同一段時間 `api.log` 的剩餘額度在查單筆 run 的請求（約 4,880）與 runs 清單（約 4,970）之間跳動；那段時間另外用同一把 gh token 每 3 秒查一次 run（約 100 個請求）。推測是 GitHub 不同伺服器回的剩餘額度不同步，不確定。

## 之後補上的手動測試

M61～M63 與 M66 在 2026-11-05 做了不需要專案作者動手的部分；M64 要公開之後才能做。M65 在 2026-11-06 發佈 v0.3.0 之後先在 private repo 做了一部分，條件與結果寫在該列。App 是 #24 的分支建置的 0.2.0（`2834a78`，和合併後的程式只差一行註解）。

- 操作者用桌面自動化操作 App 的視窗。檔案與登錄操作、啟動 App 都經 WMI，在 Claude 桌面 App 的封裝環境之外做（見[測試環境：MSIX 檔案導向](#測試環境msix-檔案導向)）。
- 系統匣右鍵選單：自動化對工作列只能按左鍵，所以發訊息給 App 的系統匣視窗開出同一個選單，選單本身用自動化點。
- 網頁連結不用自動化點，開瀏覽器的步驟列在「缺：」。
- 開始前備份 `settings.json`，測完雜湊和開始時相同，開機自啟的值已刪除，測試用的資料夾已刪除。
- 每一項都只做了 1 次（n=1）。判定方式同上面的「結果欄的判定」。

| # | 結果 | 紀錄 |
|---|---|---|
| M61 | 通過 | `logTailLines` 改成 `777`，鎖住 `settings.json` 再啟動：橫幅「讀不到設定檔（可能被其他程式佔用）…」，按 ✕ 關閉；視窗回到預設位置；`error.log` 有「讀不到設定檔，這次用預設值、不會寫回，重新啟動即可」。設定頁改一項按「儲存」：顯示「設定儲存失敗：這次啟動時讀不到設定檔，所以不會寫回…重新啟動 IsItGreenYet 即可。」放開之後從系統匣結束：雜湊不變，沒有 `settings.json.broken-*.bak`。`error.log` 另外多兩筆「儲存設定失敗」（按「儲存」與結束時各一筆）。再啟動：沒有橫幅，視窗回到原本的位置，設定檔仍是 `777` |
| M62 | 部分通過 | 新資料夾放 `whoami.exe` 改名的 `gh.exe`（用同樣的參數執行回傳 1），`cmd.exe` 先 `cd` 到這個資料夾，再用完整路徑啟動：沒有「尚未登入」橫幅；設定頁顯示目前登入的帳號與「gh 儲存的憑證」；`/user` 回 200，清單照常更新；「開啟資料夾」開到真正的 `%LOCALAPPDATA%\IsItGreenYet`。缺：開啟 run 連結 |
| M63 | 部分通過 | 開機自啟：勾選儲存後值是 `"<exe 路徑>" --tray`。沒有真的搬 exe：把值改成另一個路徑（等於 exe 從那裡搬走）再啟動：勾選顯示未勾選；不改東西按「儲存」，值沒變；勾選按「儲存」，值變成 `"<目前路徑>" --tray`；取消勾選按「儲存」，值被刪除。缺：真的把 exe 搬到別的資料夾、從新位置啟動 |
| M65 | 部分通過 | 2026-11-06 在 private repo 做：v0.3.0 已發佈，App 用 gh token 讀得到 `/releases/latest`，repo 還沒公開。用 dist 的 0.2.0（`d1457ad` 建置，比 0.3.0 舊）代替 `-p:Version=0.0.1` 的建置，gh CLI 模式。每一步都從系統匣結束 App，經 WMI 改 `settings.json`，再啟動。(b) 兩個欄位改成 `null`：啟動後 3～5 秒，`releases/latest` 先回 301（舊名稱轉址），再回 200；提示標題「有新版本：0.3.0」，內文「點這裡開啟 release 頁面」，連結是 v0.3.0 的 release 頁面；`lastUpdateCheckUtc` 是當下的 UTC，`lastNotifiedVersion` 是 `0.3.0`；系統匣的 tooltip 沒有連線問題的字樣（圖示本身沒有截到）。做了 3 次，結果相同。(d) 第一次 200、第二次 304，兩次都沒有提示，`lastUpdateCheckUtc` 都更新成當下。(f) 設定頁取消勾選並儲存後 `checkForUpdates` 是 `false`；改設定、啟動後等 2 分 13 秒，沒有新的 `releases/latest`，`lastUpdateCheckUtc` 還是 2000 年。測完 `settings.json` 還原，雜湊和開始時相同，`error.log` 沒有新紀錄。缺：(a)、(e) 要公開之後；(c) 點提示會開瀏覽器，沒有用自動化點。順帶看到：舊名稱的 301 也扣主額度（那次 304 沒扣），公開後用新名稱就不會有這一次（推論）；提示裡每一列在 UI Automation 的名稱是 `ToastLine { Text = …, Url = …, Tone = Neutral }`，列裡的按鈕名稱正確 |
| M66 | 部分通過 | (a) 繁體中文與英文、寬度 `720` 與 `480`：選項文字正確、預設勾選、沒有截斷；白色 Invertocat，比例正常；連結是完整網址，旁邊是「版本 0.2.0」「Version 0.2.0」，沒有 `+` 之後的內容；英文 `480` 時整段剛好放得下，沒有換行也沒有被切掉。(b) 滑鼠移到圖示上顏色不變，移到連結上有底線，移開恢復。(c) 在圖示上按住左鍵、移開之後才放開：畫面上沒有新視窗。(d) 倒著按 `Tab` 依序是「儲存」「取消」連結「開啟資料夾」，不會停在圖示上；連結有焦點框。(e) 儲存後 `checkForUpdates` 是 `false`，重開是未勾選；勾回來按「取消」後維持 `false`，重開仍是未勾選；勾回來按「儲存」是 `true`。(g) 鎖住 `settings.json` 啟動：選項未勾選，`releases/latest` 沒有新的一行。缺：(b) 的手形游標（截圖不含游標）；(c) 點圖示、點連結；(d) 按 `Enter`；(f) 150%、200% 縮放。順帶看到：正常啟動時 `releases/latest` 先回 301（repo 改過名），跟隨後回 404（還沒有 release），畫面沒有提示，`lastUpdateCheckUtc` 有更新。**2026-11-05 註：** 設定頁的 GitHub 圖示已拿掉（作者的決定，見[和設計規格的差異](../spec-deviations.md)），上面關於圖示的結果（(a) 的白色 Invertocat、(b) 的圖示顏色、(c) 在圖示上按住、(d) 不會停在圖示上）已不適用；以上是當時的紀錄，不改寫。新的版面要照 M66 重看 |

## 0.3.0 發版驗證

2026-11-06 推送 tag `v0.3.0`（main 的 `adccd2b`）之後，照[發版流程](../building.zh-TW.md#發版流程)第 4 步驗 draft。專案作者委託操作者代做：操作者用桌面自動化與 `gh`，App 與命令列經 WMI 或檔案總管啟動，在 Claude 桌面 App 的封裝環境之外（見[測試環境：MSIX 檔案導向](#測試環境msix-檔案導向)）。每一項都只做了 1 次（n=1）。

- **發版 workflow**：單元測試 2,417 個全過，「檢查發行的 exe」通過。SDK 10.0.403；apphost 來自 SDK 安裝資料夾的 `packs\Microsoft.NETCore.App.Host.win-x64\10.0.14`；host 的版本字串是 `10.0.14 @Commit: 0427b9abbead3fa64c6655eb4290c537397131fa`；兩個 exe 的 bundle 各 9 個檔，`e_sqlite3.dll` 的雜湊和[第三方聲明](../../THIRD-PARTY-NOTICES.md)待確認第 5 項相同，host 區段的四個字都是 0 次。這幾項和發版前的 dry-run、PR 的 CI 相同。
- **draft 的檔案**：兩個 exe、`SHA256SUMS.txt`、`LICENSE`、`THIRD-PARTY-NOTICES.md`。GitHub 記錄的雜湊和 `SHA256SUMS.txt` 相同。

  | 檔案 | 大小（bytes） | SHA-256 |
  |---|---|---|
  | `IsItGreenYet.exe` | 3,656,192 | `40829192b37704eb5519e47c2634f629d2194d1106c940101207cb5222b221a6` |
  | `IsItGreenYet-cli.exe` | 3,332,620 | `de497ca4eb73e1fd1191c2784d94fb3e077fe4a5f952d55e8c7120d7a170e497` |

- **下載**：用 Chrome 下載時，Chrome 把檔案留在「未確認」狀態，等使用者決定要不要保留。警告在瀏覽器自己的下載列，操作者看不到文字，也沒有保留。改用 `gh release download`，下載的檔案沒有網路標記（`Zone.Identifier`）；用 README 的指令比對，兩個 exe 都是 `True`。Edge 沒試。
- **版本**：從系統匣結束原本的 App，啟動下載的 App，主視窗出現後執行 `IsItGreenYet-cli.exe status --json`：`appVersion` 與 `cliVersion` 都是 `0.3.0+adccd2b…`，`reason` 是空的，退出碼 1（當時有失敗的 run）。
- **網路標記**：照第 4 步的指令建 Zone 2、Zone 3 兩份，電腦連網，在檔案總管雙擊。
  - Zone 3：SmartScreen 擋下，標題「Windows 已保護您的電腦」，內文「Microsoft Defender SmartScreen 已防止某個無法辨識的應用程式啟動。執行此應用程式可能會讓您的電腦暴露在風險中。」，有「其他資訊」與「不要執行」。按「其他資訊」之後多出「應用程式: IsItGreenYet-zone3.exe」「發行者: 不明的發行者」與「仍要執行」。按「不要執行」，沒有按「仍要執行」。
  - Zone 2：沒有警告，直接啟動。
  - 這次比較算數（Zone 3 有跳警告）。winget 裝的檔案會標成 Zone 2，所以 winget 套件應該消得掉這個警告（推論，沒有真的用 winget 裝過）。
- **沒做**：Edge 的下載畫面；Chrome 警告的文字；從瀏覽器下載、帶網路標記的檔案按「仍要執行」之後的行為；Smart App Control。

## 0.3.1 發版驗證

2026-11-07 推送 tag `v0.3.1`（main 的 `c356130`，[#1](https://github.com/marvin3991/is-it-green-yet/pull/1) 的 squash）之後，照[發版流程](../building.zh-TW.md#發版流程)第 4 步驗 draft。專案作者委託操作者代做，方式和 [0.3.0](#030-發版驗證) 相同。每一項都只做了 1 次（n=1），時間是 UTC+8。

- **發版 workflow**：單元測試 2,427 個全過，「檢查發行的 exe」通過。下面這幾項都和 0.3.0 相同：
  - SDK、apphost 的來源與版本字串。
  - 兩個 exe 的 bundle 檔數（各 9 個）。
  - `e_sqlite3.dll` 的雜湊。
  - host 區段的大小（188,416 與 163,840 bytes）。
- **draft 的檔案**：兩個 exe、`SHA256SUMS.txt`、`LICENSE`、`THIRD-PARTY-NOTICES.md`。
  - GitHub 記錄的雜湊和 `SHA256SUMS.txt` 相同。
  - `LICENSE` 與 `THIRD-PARTY-NOTICES.md` 和 0.3.0 相同。
  - 兩個 exe 的大小和 #1 的 CI、本機建置量的相同。

  | 檔案 | 大小（bytes） | SHA-256 |
  |---|---|---|
  | `IsItGreenYet.exe` | 3,658,240 | `5155b671acacec36ef3a6cf6dc71ae83654f43e24b146d70e18cc8172f286f76` |
  | `IsItGreenYet-cli.exe` | 3,334,668 | `dc1eb7c4870aceac8b6c81b2a04fb02b724ba09a98b1c29e413c54857b8ee7de` |

- **下載**：用 `gh release download` 下載，沒有網路標記；用 README 的指令比對，兩個 exe 都是 `True`。這次沒有用瀏覽器下載，原因見 0.3.0。
- **版本**：從系統匣結束原本的 App，啟動下載的 App，主視窗出現後執行 `IsItGreenYet-cli.exe status --json`。`appVersion` 與 `cliVersion` 都是 `0.3.1+c356130…`，`reason` 是空的。
- **網路標記**：照第 4 步的指令建 Zone 2、Zone 3 兩份，電腦連網，在檔案總管雙擊。
  - Zone 3：SmartScreen 擋下，標題、內文、按「其他資訊」之後的內容都和 0.3.0 相同。按「不要執行」。
  - Zone 2：沒有警告，直接啟動。
  - 這次比較算數，因為 Zone 3 有跳警告。
- **用真實資料驗證 #1 的修正**：專案作者的帳號裡有一筆在 GitHub 上已刪除的失敗 run。它在某個 PR 分支上，是那個 workflow 的第 1 次 run，之後沒有較新的成功取代它，舊版的系統匣因此一直是紅色。
  - 下載的 0.3.1 在 02:06:39 啟動，之後每 2 分鐘讀一次命令列的狀態。
  - 03:05:43 那筆 run 還在，總狀態是失敗。
  - 03:07:44 那筆 run 不在了，總狀態變成成功，退出碼 0。
  - 這段時間 App 一直在執行。
  - `api.log` 裡這筆 run 只有一個請求：03:06:42 查單筆 run，回 404。這是 App 啟動後 1 小時又 3 秒。App 啟動後，那個 repo 第一次抓 runs 清單是 02:06:51，這次查詢比它再過 1 小時還早 9 秒，因為重查在 App 啟動、排程時就排好了。間隔和[和設計規格的差異](../spec-deviations.md)寫的重查間隔（1 小時）一致。
- **沒做**：用 Edge 或 Chrome 下載時的畫面；按「仍要執行」之後的行為；Smart App Control。

## 0.4.0 發版驗證

2026-12-06 第一次推送 tag `v0.4.0`（main 的 `26d5837`，[#4](https://github.com/marvin3991/is-it-green-yet/pull/4) 的 squash）。發版 workflow 印出的 apphost 是 10.0.15，但當時內嵌在 exe 的[第三方聲明](https://github.com/marvin3991/is-it-green-yet/blob/26d5837/THIRD-PARTY-NOTICES.md)（第 58、62 行）寫的是 10.0.14 與 `10.0.14 @Commit: 0427b9a…`。用 [#5](https://github.com/marvin3991/is-it-green-yet/pull/5) 改聲明檔並合併（main 的 `74b480a`，#5 的 squash），再照[發版流程](../building.zh-TW.md#發版流程)第 4 步刪掉還沒 Publish 的 draft 與 tag，在 `74b480a` 重打 tag `v0.4.0`。下面記的是重做那次的 draft，照第 4 步驗；寫明「第一次的 draft」的地方，是在刪掉的那一份上看的。專案作者委託操作者代做，方式和 [0.3.0](#030-發版驗證) 相同。每份 draft 的每一項都只做了 1 次（n=1），時間是 UTC+8。

- **發版 workflow**：單元測試 2,427 個全過，「檢查發行的 exe」通過。兩個 exe 的 bundle 各 9 個檔，`e_sqlite3.dll` 的雜湊和 0.3.1 相同，host 區段的四個字都是 0 次。
- **建置環境和 0.3.1 不同**：
  - runner 的 SDK 從 10.0.403 換成 10.0.404。repo 沒有改：`global.json` 允許較新的 SDK（見[開發說明](../development.md)）。
  - apphost 來自 SDK 安裝資料夾的 `packs\Microsoft.NETCore.App.Host.win-x64\10.0.15`（0.3.1 是 10.0.14）。10.0.15 已列在聲明檔待確認第 4 項。
  - host 的版本字串是 `10.0.15 @Commit: 8e0f8ed2312954727f8919d7d1c2f78b483b4ee7`（0.3.1 是 `10.0.14 @Commit: 0427b9abbead3fa64c6655eb4290c537397131fa`）。
  - 和聲明檔比對：SDK 10.0.404、apphost 10.0.15 和[第三方聲明](../../THIRD-PARTY-NOTICES.md)「發行檔裡的元件」寫的相同；版本字串和待確認第 4 項寫的 `10.0.15 @Commit: 8e0f8ed…` 相同。
  - host 區段（檔案開頭到 bundle 的第一個檔）：App 是 180,224 bytes（0.3.1 是 188,416），命令列是 163,840 bytes（相同）。App 少的 8,192 bytes，是 host 的資源區段（`.rsrc`）少了 7,168：[#3](https://github.com/marvin3991/is-it-green-yet/pull/3) 換了 `app.ico`，圖示資源本身少 7,470 bytes，加上資源目錄與 512 bytes 對齊的差。另外 host 結尾補到 4,096 的空白從 2,560 變成 1,536，少了 1,024。host 的其他 PE 區段（`.text`、`.rdata`、`.data`、`.pdata`、`.reloc`）大小都和 0.3.1 相同，apphost 換版只改了內容，沒有改大小；第一次和重做的 draft，各區段大小也相同。
- **draft 的檔案**：兩個 exe、`SHA256SUMS.txt`、`LICENSE`、`THIRD-PARTY-NOTICES.md`。
  - GitHub 記錄的雜湊和 `SHA256SUMS.txt` 相同。
  - `LICENSE` 和 0.3.1 相同。`THIRD-PARTY-NOTICES.md` 是 #5 改過的版本，換行是 CRLF，轉成 LF 後和 `74b480a` 的檔案相同；兩個 exe 內嵌的聲明和這個 CRLF 的檔逐位元相同。
  - 兩個 exe 和 main 的 CI（push `74b480a`）建的 SHA-256 相同；大小也和 #5 最後一次 CI（head `7a9345a`，tree 和 `74b480a` 相同）、本機建置（`a8d134f`）量的相同。
  - 比第一次的 draft（3,633,664 與 3,334,668 bytes）各大 1,024 bytes：bundle 裡只有內嵌聲明的 `IsItGreenYet.Core.dll` 變大（856,064 → 857,088），其他 8 個檔大小相同。

  | 檔案 | 大小（bytes） | SHA-256 |
  |---|---|---|
  | `IsItGreenYet.exe` | 3,634,688 | `1eda4922408e33ec495dbab66186aa1f999289cf561872bbe0cb2d4eadef073e` |
  | `IsItGreenYet-cli.exe` | 3,335,692 | `066f561b2d9473920cd6a72b1baedd0acdd69955152da719a6c758b26f3805c0` |

- **下載**：用 `gh release download` 下載，沒有網路標記；用 README 的指令比對，兩個 exe 都是 `True`。這次沒有用瀏覽器下載，列在「沒做」（0.3.0 用 Chrome 時的情形見 0.3.0）。
- **版本**：從系統匣結束原本的 App，啟動下載的 App 之後執行 `IsItGreenYet-cli.exe status --json`。`appVersion` 與 `cliVersion` 都是 `0.4.0+74b480a…`，`reason` 是空的，退出碼 1（當時有失敗的 run）。
- **聲明**：`IsItGreenYet-cli.exe notices` 的退出碼 0，輸出等於 `LICENSE`、分隔線、`THIRD-PARTY-NOTICES.md` 依序接起來。設定頁的「授權與第三方聲明」對話框開得起來，但操作者沒有讀到裡面的文字（UI 自動化讀不到）。App 與命令列用同一段程式（`EmbeddedNotices.ReadAll`）讀內嵌的聲明，兩個 exe 裡的 `IsItGreenYet.Core.dll` 逐位元相同，所以對話框顯示的應該和 `notices` 的輸出相同（推論）。
- **固定的系統匣圖示（#3）**：第一次的 draft 看過。總狀態是失敗時，系統匣是固定的「ci」圖示，沒有角標，不是舊版的紅底 ✕；tooltip 是「IsItGreenYet」與「0 進行中 · 1 失敗 · 更新於 14:10」。工作列按鈕與檔案總管裡的 exe 也是新圖示。圖示在 Windows 的隱藏圖示區裡看。重做和第一次的 draft 只差在內嵌的聲明檔（#5 另外改的 3 份文件不嵌進 exe），程式沒有改，這項沒有重看。
- **網路標記**：照第 4 步的指令建 Zone 2、Zone 3 兩份，電腦連網，在檔案總管雙擊。第一次的 draft 也做過，結果相同。
  - Zone 3：SmartScreen 擋下，標題、內文、按「其他資訊」之後的內容都和 0.3.0 相同。按「不要執行」。
  - Zone 2：沒有警告，直接啟動。
  - 這次比較算數，因為 Zone 3 有跳警告。
- **沒做**：用 Edge 或 Chrome 下載時的畫面；按「仍要執行」之後的行為；Smart App Control；系統匣的「!」角標（兩次都沒有連線問題）；提示視窗標頭的新圖示；設定頁「授權與第三方聲明」對話框裡的文字。

## 0.4.1 發版驗證

2026-12-14 推送 tag `v0.4.1`（main 的 `3c617a5`，[#9](https://github.com/marvin3991/is-it-green-yet/pull/9) 的 squash；這一版的內容是 [#8](https://github.com/marvin3991/is-it-green-yet/pull/8) 與 [#6](https://github.com/marvin3991/is-it-green-yet/pull/6)）之後，照[發版流程](../building.zh-TW.md#發版流程)第 4 步驗 draft。專案作者委託操作者代做，方式和 [0.3.0](#030-發版驗證) 相同；網路標記那一項由專案作者自己在檔案總管雙擊（原因見該項）。每一項都只做了 1 次（n=1）。

- **發版 workflow**：單元測試 2,476 個全過（`IsItGreenYet.Core.Tests` 2,432 個、`IsItGreenYet.App.Tests` 44 個），「檢查發行的 exe」通過。兩個 exe 的 bundle 各 9 個檔，`e_sqlite3.dll` 的雜湊和 0.4.0 相同，host 區段的四個字都是 0 次。
- **建置環境和 0.4.0 不同**：
  - runner 的 SDK 從 10.0.404 換成 10.0.405。repo 沒有改：`global.json` 允許較新的 SDK（見[開發說明](../development.md)），發版 workflow 的 `actions/setup-dotnet` 依它裝了 10.0.405。
  - apphost 來自 SDK 安裝資料夾的 `packs\Microsoft.NETCore.App.Host.win-x64\10.0.16`（0.4.0 是 10.0.15）。發版前用 #6 重查了[第三方聲明](../../THIRD-PARTY-NOTICES.md)待確認第 4 項，把 10.0.16 加進去，附的 .NET 第三方聲明也換成 10.0.16 版；`tools/check-release-exes.ps1` 改成只接受第 4 項列的 apphost 版本。
  - host 的版本字串是 `10.0.16 @Commit: 70751fcf866e05a69b085a8d9e233b5da81aef80`（0.4.0 是 `10.0.15 @Commit: 8e0f8ed2312954727f8919d7d1c2f78b483b4ee7`）。
  - 和聲明檔比對：SDK 10.0.405、apphost 10.0.16 和[第三方聲明](../../THIRD-PARTY-NOTICES.md)「發行檔裡的元件」記的相同（那裡記的是 #8 分支上 `2cbbe5e` 的 CI 建置）；版本字串在待確認第 4 項列的版本裡。
  - host 區段的大小和 0.4.0 相同（180,224 與 163,840 bytes），apphost 換版只改了內容。
- **draft 的檔案**：兩個 exe、`SHA256SUMS.txt`、`LICENSE`、`THIRD-PARTY-NOTICES.md`。
  - GitHub 記錄的雜湊和 `SHA256SUMS.txt` 相同。
  - `LICENSE` 和 0.4.0 相同。`THIRD-PARTY-NOTICES.md` 是 #6 改過的版本，換行是 CRLF，轉成 LF 後和 `3c617a5` 的檔案相同；兩個 exe 內嵌的聲明和這個 CRLF 的檔逐位元相同。
  - 兩個 exe 和 main 的 CI（push `3c617a5`）建的 SHA-256 相同；大小也和 #9 的 CI、本機建置（`bdcdf9e`）量的相同。
  - 比 0.4.0 大：App 多 10,752 bytes、命令列多 6,656 bytes。bundle 裡兩個 exe 共用的 `IsItGreenYet.Core.dll` 從 857,088 變成 863,744（+6,656），App 的 `IsItGreenYet.dll` 從 328,192 變成 332,288（+4,096）；命令列的 `IsItGreenYet-cli.dll` 大小不變，101 bytes 不同（版本字樣，以及跟著變的 PE 時間戳與 MVID）；兩個 `deps.json` 大小不變，只改了版本字樣；其他檔和 0.4.0 相同。

  | 檔案 | 大小（bytes） | SHA-256 |
  |---|---|---|
  | `IsItGreenYet.exe` | 3,645,440 | `6b7c9e61d23ae0a2b75ba51a719cd473d8e57d56caeca0d7dde00f102c150f70` |
  | `IsItGreenYet-cli.exe` | 3,342,348 | `0a33a568cca8601eeaddf9985298ff9f131f8169cbc3f03677a4045ce39f0645` |

- **下載**：用 `gh release download` 下載，沒有網路標記；用 README 的指令比對，兩個 exe 都是 `True`。這次沒有用瀏覽器下載，列在「沒做」。
- **版本**：從系統匣結束原本的 App，啟動下載的 App（主視窗出現）之後執行 `IsItGreenYet-cli.exe status --json`。`appVersion` 與 `cliVersion` 都是 `0.4.1+3c617a5…`，`reason` 是空的，退出碼 1（當時有失敗的 run）。
- **聲明**：`IsItGreenYet-cli.exe notices` 的退出碼 0，輸出等於 `LICENSE`、分隔線、`THIRD-PARTY-NOTICES.md` 依序接起來。設定頁的對話框這次沒有開。
- **#8 的修正**：exe 裡有 #8 新增的程式與「無法復原的錯誤」通知文字。錯誤路徑的實際行為沒有在發行的 exe 上重現（畫面引擎失效沒辦法在實機刻意觸發），只有 `IsItGreenYet.App.Tests` 的單元測試涵蓋。#8 合併前在分支的 Debug 建置上做過三個結束情境的冒煙測試（見 #8），只走正常結束的路徑；App 與主視窗之間的接線也是靠這些測試與審查確認。驗證期間 draft 的 App 啟動 4 次（含 Zone 2 那份）、結束 3 次，最後一次啟動後查 `%LOCALAPPDATA%\IsItGreenYet\error.log`，沒有新增紀錄。
- **網路標記**：照第 4 步的指令建 Zone 2、Zone 3 兩份，建複本時確認電腦連得上 GitHub（約 1 小時後雙擊時沒有再確認）。操作者的桌面自動化這次沒辦法操作檔案總管，改由專案作者在檔案總管雙擊並回報結果；操作者沒有看到畫面上的文字。
  - Zone 3：跳出 SmartScreen 警告，沒有執行。系統紀錄相符：開啟這份之後 SmartScreen 的程序隨即啟動，這份沒有解開 bundle（`%TEMP%\.net` 下沒有它的資料夾）。
  - Zone 2：沒有警告，直接啟動（`%TEMP%\.net` 下有它解開的資料夾）。
  - 這次比較算數，因為 Zone 3 有跳警告。
- **沒做**：用 Edge 或 Chrome 下載時的畫面；Zone 3 警告的文字（這次操作者沒看到）；按「仍要執行」之後的行為；Smart App Control；系統匣的「!」角標；設定頁的「授權與第三方聲明」對話框（這次沒有開）；#8 錯誤路徑在發行 exe 上的實際行為。

## 0.5.0 發版驗證

2026-12-28 推送 tag `v0.5.0`（main 的 `194318a`，[#16](https://github.com/marvin3991/is-it-green-yet/pull/16) 的 squash；這一版的內容是 [#11](https://github.com/marvin3991/is-it-green-yet/pull/11)～[#15](https://github.com/marvin3991/is-it-green-yet/pull/15)）之後，照[發版流程](../building.zh-TW.md#發版流程)第 4 步驗 draft。這是第一個同時附 [Rust 版](../rust.zh-TW.md)與 .NET 版的 release，發行檔從單獨的 exe 改成兩個 zip。專案作者自己驗過 draft 之後才發佈，那一部分沒有留下紀錄（見「沒做」）；下面是操作者做的檢查，只執行了命令列，沒有啟動 App。每一項都只做了 1 次（n=1）。

- **發版 workflow**（run 52144537720）：四個 job 都通過，「建立 draft release」是改成 zip 之後第一次實跑。
  - .NET 版：單元測試 2,483 個全過（`IsItGreenYet.Core.Tests` 2,438 個、`IsItGreenYet.App.Tests` 45 個），「檢查發行的 exe」通過。兩個 exe 的 bundle 各 9 個檔，`e_sqlite3.dll` 的雜湊和 0.4.1 相同，host 區段的四個字都是 0 次。
  - Rust 版：測試 2,731 個通過、7 個略過；`rust/tools/notices.ps1 -Check` 通過（200 個套件、112 份授權文字）；`rust/tools/check-release.ps1` 通過，兩個 exe 路徑裡的使用者資料夾只有 `runneradmin`。
- **建置環境**：
  - .NET 版和 0.4.1 相同：SDK 10.0.405，apphost 10.0.16，host 的版本字串 `10.0.16 @Commit: 70751fcf866e05a69b085a8d9e233b5da81aef80`，host 區段 180,224 與 163,840 bytes。[第三方聲明](../../THIRD-PARTY-NOTICES.md)和 `v0.4.1` 的逐行相同。
  - Rust 版：rustc 1.99.1（`rust/rust-toolchain.toml` 指定的版本）。
- **draft 的檔案**：`IsItGreenYet_dotnet.zip`、`IsItGreenYet_rust.zip`、`SHA256SUMS.txt`。
  - GitHub 記錄的雜湊和 `SHA256SUMS.txt` 相同。

  | 檔案 | 大小（bytes） | SHA-256 |
  |---|---|---|
  | `IsItGreenYet_dotnet.zip` | 3,420,660 | `391b84e1f7ee035050d0f3af221f77e6625dda93bfc06b0fee6830d1b1407497` |
  | `IsItGreenYet_rust.zip` | 8,741,183 | `1af7d7dc109aaa69d6abcafcfcf56a8669c1b256379377dc78d1f71f1519fa4f` |

  - 兩個 zip 裡各有 `IsItGreenYet.exe`、`IsItGreenYet-cli.exe`、`LICENSE`、`THIRD-PARTY-NOTICES.md`，沒有資料夾。四個 exe 的 SHA-256 等於 workflow「檢查發行的 exe」印的，ProductVersion 都是 `0.5.0+194318a1142266f618c44ffc418ad72d3900d65e`。

  | zip | 檔案 | 大小（bytes） | SHA-256 |
  |---|---|---|---|
  | .NET 版 | `IsItGreenYet.exe` | 3,699,200 | `0a0347da582a2d9b6633fcc399665c0a513bf6e77fb80b747afa6d496fd4f170` |
  | .NET 版 | `IsItGreenYet-cli.exe` | 3,392,012 | `83aba63ce51c9b1fd20755b5d57334e02de69589c3aef162d58aa56df34a5b82` |
  | Rust 版 | `IsItGreenYet.exe` | 16,202,240 | `fa07a0bf9b4e4cc370be4f49c97f2297f6334baf083f81dfde6e2b9cb4086066` |
  | Rust 版 | `IsItGreenYet-cli.exe` | 1,777,664 | `e3855b675b682c3962b7d00aac061f2045ae8c6b12001529dddf85ae33228c62` |

  - `LICENSE` 與兩份 `THIRD-PARTY-NOTICES.md` 的換行是 CRLF，轉成 LF 後和 `194318a` 的檔案相同（Rust 版的是 [rust/THIRD-PARTY-NOTICES.md](../../rust/THIRD-PARTY-NOTICES.md)）；四個 exe 內嵌的 `LICENSE` 與聲明，和同一個 zip 裡的檔逐位元相同。
  - .NET 版的兩個 exe 和 main 的 CI（push `194318a`，run 52143252616）建的 SHA-256 相同。Rust 版的兩個 exe 和那次 CI 建的大小相同、SHA-256 不同，所以 Rust 版在不同的 runner 上建出來不是逐位元相同；原因沒有查。
  - .NET 版比 0.4.1 大：App 多 53,760 bytes、命令列多 49,664 bytes，是 0.4.1 之後合併的修改加起來的，沒有分開量。
- **release notes**：draft 建立時，開頭是 `tools/release-notes.md` 的下載說明與 Slint 的標章，後面是自動產生的變更清單。發佈前把自動產生的部分換成手寫的中英版，開頭那一段留著。
- **下載**：發佈前用 `gh release download` 下載 draft；發佈後不帶登入，用 `curl.exe` 從 `releases/latest/download/` 下載三個檔案。兩次都用 README 的指令比對，兩個 zip 都是 `True`。這兩種方式都不寫網路標記。
- **聲明**：兩個版本的 `IsItGreenYet-cli.exe notices` 退出碼都是 0，輸出等於同一個 zip 裡的 `LICENSE`、分隔線、`THIRD-PARTY-NOTICES.md` 依序接起來；`--help` 的退出碼也是 0。設定頁的對話框沒有開。
- **發佈**：2026-12-28 發佈並標成 latest，`/releases/latest` 回的是 `v0.5.0`。
- **沒做**，或做了但沒有紀錄：
  - 專案作者驗 draft 時用的瀏覽器與下載畫面、SmartScreen 的畫面與文字、`status --json` 的 `appVersion`：沒有記下來。所以 [README](../../README.zh-TW.md#沒有程式碼簽章) 裡「改成 zip 之後，以及 Rust 版的 exe，都還沒有實際下載看過」那一句沒有改。
  - 網路標記測試（Zone 2 與 Zone 3）、Smart App Control、設定頁的「授權與第三方聲明」對話框。
  - 0.4.1 的 App 會不會通知有 0.5.0。
  - Rust 版在發行的 exe 上的睡眠與喚醒、搭配報讀軟體使用。

## 軟體繪圖的記憶體

2026-12-22 量的，決定視窗改用 CPU 繪圖（`RenderOptions.ProcessRenderMode = SoftwareOnly`）的依據。0.4.1 的原始碼（`74c78dd`）另外複製一份，把資料夾、鎖與事件名稱換掉，和平常使用的 App 分開；同一個 exe 用參數切換兩種繪圖方式。接真實的 GitHub 帳號，清單 513 筆，n=3。

記憶體每輪的步驟：同時執行 5 種版本（這裡列其中 2 種），各自 `--tray` 啟動 25 秒、開視窗 10 秒、每 0.25 秒開關視窗、縮放或捲動一次共 20 秒、收起 20 秒。每一段取最後 5 秒的中位數，再取 3 輪的中位數；單位 MiB。

| 時間點 | Private Bytes：顯示卡 | Private Bytes：CPU | 私人工作集：顯示卡 | 私人工作集：CPU |
|---|---|---|---|---|
| 沒開過視窗 | 101.8 | 79.8 | 64.5 | 54.4 |
| 視窗開著 10 秒 | 108.3 | 83.5 | 69.4 | 60.7 |
| 密集操作之後收起 | 169.5 | 95.8 | 86.4 | 72.6 |

- **CPU 用量**（另外 3 輪，兩種同時執行，都包含 App 剛啟動的背景工作）：
  - 每 0.1 秒捲動一次、量 10 秒：單核 81／68／66%（顯示卡）與 78／69／67%（CPU），沒有差別。
  - 收在系統匣、量 10 秒：8.8／7.8／6.8%（顯示卡）與 10.1／8.4／7.9%（CPU），3 輪都略高，要長時間執行才能確認是不是真的差別。
  - 轉圈圖示量不出來，背景工作蓋過它。
- **畫面**：同一個畫面 1000×640，每隔一點取樣、比綠色的值，16 萬點裡差異超過 8 階（滿分 255）的有 43～50 點（3 輪），肉眼看不出差別。
- **沒做**：長時間執行的記憶體與 CPU（M38 是用顯示卡繪圖時量的）；高縮放比例；多個螢幕。
- **不能解決的事**：記憶體用完時畫面引擎照樣會失效。用小型 WPF 測試程式限制記憶體，兩種繪圖方式共 16 次都沒有恢復，其中 6 次（顯示卡 6 次裡 1 次、CPU 10 次裡 5 次，樣本太小，不能比較）行程直接消失，不會有通知；其餘情況的處理方式見[和設計規格的差異](../spec-deviations.md)的「UI 執行緒的未預期例外」。真正的 App 沒有這樣測過。

## 測試環境：MSIX 檔案導向

2026-10-30 做第一階段手動測試時發現：從 MSIX 封裝的程式（這次是 Claude 桌面 App）啟動的行程，看到的 `%LOCALAPPDATA%` 會被 Windows 導向該套件的私有位置（`%LOCALAPPDATA%\Packages\<套件>\LocalCache\Local\`）。所以：

- 從 Claude 桌面 App 啟動的 IsItGreenYet，讀寫的是 `…\LocalCache\Local\IsItGreenYet`；從檔案總管或開機自啟啟動的，讀寫真正的 `%LOCALAPPDATA%\IsItGreenYet`。兩份資料互不相干。設定頁「資料」卡片顯示的路徑一樣是 `%LOCALAPPDATA%\IsItGreenYet`（封裝環境外實測），看不出差別；從封裝環境啟動時，「開啟資料夾」交給檔案總管開，看到的可能是真正位置那一份（推得，沒有實測）。
- 命令列也一樣：要和 App 用同一種方式啟動，否則讀到的是另一份 `cache.db`。
- 兩份都有同名的檔案時，改名或刪除其中一份之後，同一個路徑可能落到另一份（[資料庫損毀改名](#資料庫損毀改名)的補充）。
- 第二階段驗收（R1～R15、M53～M60）與第一階段手動測試的畫面類項目都是在這個環境下做的。它們只讀寫同一份資料，結果不受影響（推得）；要改資料夾或檔案的項目在 2026-10-31 改到封裝環境外做。
- 其他封裝程式（例如從 Windows Terminal 啟動）會不會這樣，沒有實測。
- 對使用者的影響記在[已知限制](../known-limitations.zh-TW.md)第 36 項。
