using System.Runtime.ExceptionServices;
using System.Windows.Threading;

namespace IsItGreenYet.App.Tests.TestSupport;

/// <summary>
/// 在新開的 STA 執行緒上跑一個真的 WPF Dispatcher（不建立 Application），把測試本體排成它的第一個操作。
/// 本體回傳的 Task 完成（或丟例外）後關掉 Dispatcher、結束執行緒；本體的例外在測試執行緒上原樣丟出。
/// </summary>
internal static class StaDispatcher
{
    /// <summary>設計選擇：一個測試在 STA 執行緒上最多跑這麼久，超過就判失敗，不讓測試卡住。</summary>
    private static readonly TimeSpan Timeout = TimeSpan.FromSeconds(30);

    public static void Run(Func<Dispatcher, Task> body)
    {
        ExceptionDispatchInfo? failure = null;
        var thread = new Thread(() =>
        {
            var dispatcher = Dispatcher.CurrentDispatcher;
            var frame = new DispatcherFrame();
            dispatcher.InvokeAsync(async () =>
            {
                try
                {
                    await body(dispatcher);
                }
                catch (Exception ex)
                {
                    failure = ExceptionDispatchInfo.Capture(ex);
                }
                finally
                {
                    frame.Continue = false;
                }
            });

            Dispatcher.PushFrame(frame);
            dispatcher.InvokeShutdown();
        });

        thread.SetApartmentState(ApartmentState.STA);
        thread.IsBackground = true;
        thread.Start();
        Assert.True(thread.Join(Timeout), $"STA 執行緒上的測試在 {Timeout.TotalSeconds} 秒內沒有跑完。");
        failure?.Throw();
    }

    /// <summary>讓 Dispatcher 把目前排著、優先順序比 ApplicationIdle 高的操作都跑完（包括 BeginInvoke 預設的 Normal）。</summary>
    public static async Task DrainAsync(this Dispatcher dispatcher) =>
        await dispatcher.InvokeAsync(() => { }, DispatcherPriority.ApplicationIdle);
}
