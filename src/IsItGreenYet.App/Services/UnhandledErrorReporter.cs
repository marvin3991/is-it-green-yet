using System.Windows.Threading;

namespace IsItGreenYet.App.Services;

/// <summary>
/// UI 執行緒的未預期例外（spec §15，App.OnDispatcherUnhandledException 交給這裡）：一律寫 error.log，
/// 要跳的對話框排進 Dispatcher、等出錯的那則訊息處理完才開，不在出錯的呼叫裡直接開模態框。
/// 只在 UI 執行緒使用。
/// </summary>
/// <remarks>
/// <para>
/// 在出錯的訊息裡直接開模態框，等於在任意的呼叫堆疊中間跑巢狀訊息迴圈：已經排進 Dispatcher 的結束程式等操作會在裡面提前執行，
/// 碰到外層還沒做完的事（例如還在關閉中的視窗）就再出錯（2026-12-13 的錯誤框）。
/// </para>
/// <list type="bullet">
/// <item>已經要求結束（<see cref="AppLifetime.IsShutdownRequested"/>）：只寫記錄。WPF 結束途中不能再開對話框。</item>
/// <item>未預期錯誤的對話框排好或開著時又出錯：只寫記錄，不疊第二個框（對話框已經指出 error.log 的位置）。</item>
/// <item>
/// 無法復原（<see cref="UiFailureClassifier"/>，例如 WPF 的畫面引擎失效）：馬上要求結束，之後的錯誤因此一律只寫記錄；
/// 通知由 App 在結束收尾之後顯示（<see cref="IUnhandledErrorUi.ReportUnrecoverable"/>）。
/// 畫面引擎失效後每次顯示、隱藏、移動視窗都會再丟例外，繼續開對話框只會一直疊上來。
/// </item>
/// </list>
/// </remarks>
internal sealed class UnhandledErrorReporter(Dispatcher dispatcher, IUnhandledErrorUi ui, AppLifetime lifetime)
{
    /// <summary>未預期錯誤的對話框已經排進 Dispatcher 或正開著。</summary>
    private bool _dialogPending;

    public void Report(Exception exception)
    {
        ui.Log(exception);
        if (lifetime.IsShutdownRequested)
        {
            return;
        }

        if (UiFailureClassifier.IsUnrecoverable(exception))
        {
            // Shutdown 只是排進 Dispatcher，不會在這裡跑巢狀迴圈。
            ui.ReportUnrecoverable();
            lifetime.RequestShutdown();
            return;
        }

        if (_dialogPending)
        {
            return;
        }

        _dialogPending = true;
        dispatcher.InvokeAsync(() => ShowUnexpectedError(exception));
    }

    /// <summary>
    /// 顯示錯誤對話框時自己接住的例外（App.ShowError 建立或顯示對話框失敗）：無法復原就照 <see cref="Report"/> 處理（寫記錄、要求結束），
    /// 回傳 true，呼叫端不要再開退路的系統訊息框；其他錯誤回傳 false、不做任何事，由呼叫端照原本的方式記錄並改用退路。
    /// </summary>
    public bool TryReportUnrecoverable(Exception exception)
    {
        if (!UiFailureClassifier.IsUnrecoverable(exception))
        {
            return false;
        }

        Report(exception);
        return true;
    }

    private void ShowUnexpectedError(Exception exception)
    {
        try
        {
            // 排進來之後才要求結束（包括判定無法復原）：不開。
            if (!lifetime.IsShutdownRequested)
            {
                ui.ShowUnexpectedError(exception);
            }
        }
        catch (Exception ex)
        {
            // 對話框本身失敗：照樣分類。這時 _dialogPending 還是 true，一般錯誤只寫記錄，不會一直重開失敗的對話框。
            Report(ex);
        }
        finally
        {
            _dialogPending = false;
        }
    }
}
