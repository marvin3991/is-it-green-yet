namespace IsItGreenYet.Core.Localization;

/// <summary>
/// macOS 的用語：只覆寫提到 Windows 功能或按鍵的項目，其他沿用同一份文字（<see cref="UiText.UseMacOSWording"/>）。
/// 單元測試會擋下 macOS 的字串表裡殘留的 Windows 用語。
/// </summary>
/// <remarks>
/// 不併進 partial 的 <see cref="TextTables"/>：同一個類別的靜態屬性分在不同檔案時，初始化順序不保證，這裡可能先跑而讀到 null。
/// 獨立的類別一定會先等 <see cref="TextTables"/> 初始化完。
/// </remarks>
internal static class MacOSTextTables
{
    public static TextTable TraditionalChinese { get; } = TextTables.TraditionalChinese with
    {
        CommonSearchPlaceholder = "搜尋（⌘F）",
        AuthCredentialReadFailed = "讀取鑰匙圈失敗：{0}",
        StartupAutoStartNoPath = "取不到程式的執行檔路徑，無法設定登入時自動啟動。",
        StartupAutoStartKeyFailed = "無法開啟 LaunchAgents 資料夾。",
        StartupAutoStartFailed = "設定登入時自動啟動失敗：{0}",
        MainCloseToTray = "收到選單列",
        SettingsRunAtStartup = "登入時自動啟動（只出現在選單列）",
        SettingsMinimizeToTray = "關閉視窗時留在選單列",
        SettingsSourcePat = "PAT（鑰匙圈）",
        SettingsPatHintDefault =
            "儲存前會先用 GitHub 驗證（GET /user），失敗就不儲存；PAT 只存在這台 Mac 的鑰匙圈。要用寫入功能，fine-grained PAT 要另外開 Actions: Read and write。",
        SettingsPatHintClear = "按「儲存」後會從鑰匙圈刪除已存的 PAT。",
        SettingsPatHintClearNeedsGhCli = "認證方式改回 gh CLI 後按「儲存」，才會從鑰匙圈刪除已存的 PAT。",
        SettingsPatTooLong = "PAT 太長，沒有儲存。",
        SettingsCredentialWriteFailed = "無法存進鑰匙圈：{0}",
        SettingsCredentialDeleteFailed = "無法從鑰匙圈刪除 PAT：{0}",
    };

    public static TextTable English { get; } = TextTables.English with
    {
        CommonSearchPlaceholder = "Search (⌘F)",
        AuthCredentialReadFailed = "Couldn't read the keychain: {0}",
        StartupAutoStartNoPath = "Couldn't find the app's executable path, so Open at login couldn't be set.",
        StartupAutoStartKeyFailed = "Couldn't open the LaunchAgents folder.",
        StartupAutoStartFailed = "Couldn't set Open at login: {0}",
        MainCloseToTray = "Close to menu bar",
        MainExit = "Quit",
        TrayExit = "Quit",
        SettingsRunAtStartup = "Open at login (in the menu bar only)",
        SettingsMinimizeToTray = "Keep running in the menu bar when the window is closed",
        SettingsSourcePat = "PAT (keychain)",
        SettingsPatHintDefault =
            "Before saving, the PAT is verified with GitHub (GET /user) and isn't saved if that fails. The PAT is stored only in this Mac's keychain. " +
            "To use write actions, a fine-grained PAT also needs Actions: Read and write.",
        SettingsPatHintClear = "The saved PAT will be deleted from the keychain when you click Save.",
        SettingsPatHintClearNeedsGhCli = "To delete the saved PAT from the keychain, switch the sign-in method back to gh CLI and click Save.",
        SettingsPatTooLong = "The PAT is too long, so it wasn't saved.",
        SettingsCredentialWriteFailed = "Couldn't save to the keychain: {0}",
        SettingsCredentialDeleteFailed = "Couldn't delete the PAT from the keychain: {0}",
    };
}
