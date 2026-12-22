using System.Diagnostics;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Mac.Interop;

namespace IsItGreenYet.Mac.Services;

/// <summary>程式碰到的系統資源，測試時換成假的：不碰真的鑰匙圈、gh、登入項目、瀏覽器與 Dock。</summary>
/// <param name="Open">用預設程式開啟網址或資料夾；開不起來時丟例外。</param>
/// <param name="SetShownInDock">有視窗時 true、只剩選單列圖示時 false。</param>
/// <param name="CreateSystemEvents">鎖定、睡眠等系統事件；null 時不訂閱。</param>
/// <param name="SyncMenuTitles">換語言後更新螢幕上方選單列的標題。</param>
/// <param name="ReduceMotion">系統是否開了「減少動態效果」。</param>
/// <param name="Handler">假的 GitHub；null 時連真的。</param>
internal sealed record MacServices(
    ICredentialStore Credentials,
    IProcessRunner Processes,
    LoginItemManager LoginItems,
    Action<string> Open,
    Action<bool> SetShownInDock,
    Action SyncMenuTitles,
    Func<bool> ReduceMotion,
    bool UseSystemEvents,
    HttpMessageHandler? Handler = null)
{
    private const string OpenCommand = "/usr/bin/open";

    /// <summary>在 UI 執行緒上等，所以有上限；超過就當成已經交出去。</summary>
    private static readonly TimeSpan OpenTimeout = TimeSpan.FromSeconds(2);

    public static MacServices CreateDefault() => new(
        new KeychainCredentialStore(),
        GhLocatingProcessRunner.CreateDefault(),
        LoginItemManager.CreateDefault(),
        OpenWithSystem,
        AppKit.SetShownInDock,
        AppKit.SyncMenuTitles,
        () => AppKit.ReduceMotion,
        UseSystemEvents: true);

    internal static void OpenWithSystem(string target)
    {
        // 參數分開傳，不經過 shell。
        using var process = Process.Start(new ProcessStartInfo(OpenCommand) { ArgumentList = { target } })
            ?? throw new InvalidOperationException($"{OpenCommand} 沒有啟動。");

        // open 把工作交出去就結束，平常不到 0.1 秒；目標不存在、沒有程式能開時只反映在結束碼。
        if (process.WaitForExit(OpenTimeout) && process.ExitCode != 0)
        {
            throw new InvalidOperationException($"{OpenCommand} 結束碼 {process.ExitCode}。");
        }
    }
}
