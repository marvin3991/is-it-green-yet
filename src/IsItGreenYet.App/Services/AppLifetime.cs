using System.Windows;

namespace IsItGreenYet.App.Services;

/// <summary>
/// 結束程式的唯一入口：記住「已經要求結束」，未預期錯誤的處理（<see cref="UnhandledErrorReporter"/>）據此不再跳任何視窗。
/// 只在 UI 執行緒使用。
/// </summary>
/// <remarks>
/// 主視窗開始關閉（Closing 沒有取消）就算已經要求結束，關閉途中發生的錯誤只寫記錄；
/// 但要等它真的關掉（Closed）才呼叫 Shutdown，不在 Closing 裡呼叫：Shutdown 排進 Dispatcher 之後，只要主視窗關閉途中
/// 有任何巢狀訊息迴圈（例如錯誤對話框），WPF 結束時逐一關閉視窗就會碰到這個還在關閉中的視窗而丟
/// InvalidOperationException，結束時的清理（App.OnExit）也整段被跳過（2026-12-13 的錯誤框）。
/// </remarks>
internal sealed class AppLifetime(Action shutdown)
{
    /// <summary>已經呼叫過 Shutdown，或 WPF 自己會結束（Windows 登出、關機）。</summary>
    private bool _shutdownCalled;

    /// <summary>已經決定結束：呼叫過 <see cref="RequestShutdown"/>、主視窗正在關閉，或 Windows 登出、關機。</summary>
    public bool IsShutdownRequested { get; private set; }

    /// <summary>要求結束（呼叫 Application.Shutdown）；已經呼叫過就不再呼叫。</summary>
    public void RequestShutdown()
    {
        IsShutdownRequested = true;
        if (_shutdownCalled)
        {
            return;
        }

        _shutdownCalled = true;
        shutdown();
    }

    /// <summary>Windows 登出或關機，而且沒有取消：WPF 自己會結束程式，這裡只記下來，不再呼叫 Shutdown。</summary>
    public void MarkSessionEnding()
    {
        IsShutdownRequested = true;
        _shutdownCalled = true;
    }

    /// <summary>
    /// <paramref name="window"/> 開始關閉時算已經要求結束，真的關掉之後才呼叫 Shutdown；關閉被取消（例如收到系統匣）時都不算。
    /// 要在其他會取消關閉的 Closing 處理常式之後才登記，或像主視窗一樣，取消時根本不引發 Closing 事件。
    /// </summary>
    public void ShutdownWhenClosed(Window window)
    {
        window.Closing += (_, e) =>
        {
            if (!e.Cancel)
            {
                IsShutdownRequested = true;
            }
        };
        window.Closed += (_, _) => RequestShutdown();
    }
}
