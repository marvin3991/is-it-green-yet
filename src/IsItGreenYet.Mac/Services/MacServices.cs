using System.Diagnostics;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Mac.Interop;

namespace IsItGreenYet.Mac.Services;

/// <summary>程式碰到的系統資源，測試時換成假的：不碰真的鑰匙圈、gh、登入項目、瀏覽器與 Dock。</summary>
/// <param name="Open">用預設程式開啟網址或資料夾；開不起來時丟例外。</param>
/// <param name="SetShownInDock">有視窗時 true、只剩選單列圖示時 false。</param>
/// <param name="CreateSystemEvents">鎖定、睡眠等系統事件；null 時不訂閱。</param>
/// <param name="ReduceMotion">系統是否開了「減少動態效果」。</param>
/// <param name="Handler">假的 GitHub；null 時連真的。</param>
internal sealed record MacServices(
    ICredentialStore Credentials,
    IProcessRunner Processes,
    LoginItemManager LoginItems,
    Action<string> Open,
    Action<bool> SetShownInDock,
    Func<bool> ReduceMotion,
    bool UseSystemEvents,
    HttpMessageHandler? Handler = null)
{
    private const string OpenCommand = "/usr/bin/open";

    public static MacServices CreateDefault() => new(
        new KeychainCredentialStore(),
        GhLocatingProcessRunner.CreateDefault(),
        LoginItemManager.CreateDefault(),
        OpenWithSystem,
        AppKit.SetShownInDock,
        () => AppKit.ReduceMotion,
        UseSystemEvents: true);

    private static void OpenWithSystem(string target)
    {
        // 參數分開傳，不經過 shell。
        using var process = Process.Start(new ProcessStartInfo(OpenCommand) { ArgumentList = { target } });
    }
}
