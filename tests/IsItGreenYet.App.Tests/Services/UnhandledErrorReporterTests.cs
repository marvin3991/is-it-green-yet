using System.Windows.Threading;
using IsItGreenYet.App.Services;
using IsItGreenYet.App.Tests.TestSupport;

namespace IsItGreenYet.App.Tests.Services;

/// <summary>
/// UI 執行緒未預期例外的處理（App.OnDispatcherUnhandledException 交給 <see cref="UnhandledErrorReporter"/>）。
/// 事件依發生順序記成字串：log:訊息、dialog:訊息、unrecoverable、shutdown。
/// </summary>
public class UnhandledErrorReporterTests
{
    [Fact]
    public void 不在回報的同一個呼叫裡開錯誤框()
    {
        // 12-13：處理常式在出錯的那則視窗訊息裡直接開模態框，排著的結束程式就在巢狀迴圈裡提前執行。
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            h.Reporter.Report(new InvalidOperationException("壞了"));

            Assert.Equal(["log:壞了"], h.Events);
            await dispatcher.DrainAsync();
            Assert.Equal(["log:壞了", "dialog:壞了"], h.Events);
        });
    }

    [Fact]
    public void 錯誤框出現前接連出錯_只開一個框()
    {
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            h.Reporter.Report(new InvalidOperationException("第一個"));
            h.Reporter.Report(new InvalidOperationException("第二個"));
            await dispatcher.DrainAsync();

            Assert.Equal(["log:第一個", "log:第二個", "dialog:第一個"], h.Events);
        });
    }

    [Fact]
    public void 錯誤框開著時又出錯_只寫記錄不疊框()
    {
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);
            h.Ui.WhileDialogOpen = () => h.Reporter.Report(new InvalidOperationException("框開著時又壞"));

            h.Reporter.Report(new InvalidOperationException("壞了"));
            await dispatcher.DrainAsync();
            await dispatcher.DrainAsync();

            Assert.Equal(["log:壞了", "dialog:壞了", "log:框開著時又壞"], h.Events);
        });
    }

    [Fact]
    public void 錯誤框關掉之後再出錯_會再開框()
    {
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            h.Reporter.Report(new InvalidOperationException("第一次"));
            await dispatcher.DrainAsync();
            h.Reporter.Report(new InvalidOperationException("第二次"));
            await dispatcher.DrainAsync();

            Assert.Equal(["log:第一次", "dialog:第一次", "log:第二次", "dialog:第二次"], h.Events);
        });
    }

    [Fact]
    public void 錯誤框本身丟例外_只寫記錄_不再開框()
    {
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);
            h.Ui.WhileDialogOpen = () => throw new InvalidOperationException("框壞了");

            h.Reporter.Report(new InvalidOperationException("壞了"));
            await dispatcher.DrainAsync();
            await dispatcher.DrainAsync();

            Assert.Equal(["log:壞了", "dialog:壞了", "log:框壞了"], h.Events);
        });
    }

    [Fact]
    public void 要求結束之後出錯_只寫記錄()
    {
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            h.Lifetime.RequestShutdown();
            h.Reporter.Report(new InvalidOperationException("結束中壞了"));
            await dispatcher.DrainAsync();

            Assert.Equal(["shutdown", "log:結束中壞了"], h.Events);
        });
    }

    [Fact]
    public void 要求結束之後遇到無法復原的錯誤_也只寫記錄()
    {
        // 使用者已經選了結束（例如主視窗關閉途中畫面引擎失效）：不必再通知。
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            h.Lifetime.RequestShutdown();
            h.Reporter.Report(new OutOfMemoryException("結束中記憶體不足"));
            await dispatcher.DrainAsync();

            Assert.Equal(["shutdown", "log:結束中記憶體不足"], h.Events);
        });
    }

    [Fact]
    public void 排好的錯誤框輪到時已經要求結束_就不開()
    {
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            h.Reporter.Report(new InvalidOperationException("壞了"));
            h.Lifetime.RequestShutdown();
            await dispatcher.DrainAsync();

            Assert.Equal(["log:壞了", "shutdown"], h.Events);
        });
    }

    [Fact]
    public void Windows工作階段結束中出錯_只寫記錄()
    {
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            h.Lifetime.MarkSessionEnding();
            h.Reporter.Report(new InvalidOperationException("登出中壞了"));
            await dispatcher.DrainAsync();

            Assert.Equal(["log:登出中壞了"], h.Events);
        });
    }

    [Fact]
    public void 無法復原的錯誤_馬上要求結束_不開框()
    {
        // 通知框由 App 在結束時（系統匣等都收掉之後）才顯示，不擋住結束（設計審查找到的情況）。
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            h.Reporter.Report(new OutOfMemoryException("記憶體不足"));

            Assert.Equal(["log:記憶體不足", "unrecoverable", "shutdown"], h.Events);
            await dispatcher.DrainAsync();
            Assert.Equal(["log:記憶體不足", "unrecoverable", "shutdown"], h.Events);
        });
    }

    [Fact]
    public void 無法復原之後再出任何錯誤_都只寫記錄()
    {
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            h.Reporter.Report(new OutOfMemoryException("記憶體不足"));
            h.Reporter.Report(new InvalidOperationException("一般錯誤"));
            h.Reporter.Report(new OutOfMemoryException("又記憶體不足"));
            await dispatcher.DrainAsync();

            Assert.Equal(
                ["log:記憶體不足", "unrecoverable", "shutdown", "log:一般錯誤", "log:又記憶體不足"],
                h.Events);
        });
    }

    [Fact]
    public void 錯誤框還沒出現就遇到無法復原的錯誤_不開框()
    {
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            h.Reporter.Report(new InvalidOperationException("壞了"));
            h.Reporter.Report(new OutOfMemoryException("記憶體不足"));
            await dispatcher.DrainAsync();

            Assert.Equal(["log:壞了", "log:記憶體不足", "unrecoverable", "shutdown"], h.Events);
        });
    }

    [Fact]
    public void 錯誤框開著時遇到無法復原的錯誤_要求結束()
    {
        // 12-13：錯誤框本身也畫不出來（畫面引擎已經失效），它自己的視窗訊息又丟例外。
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);
            h.Ui.WhileDialogOpen = () => h.Reporter.Report(new OutOfMemoryException("框裡記憶體不足"));

            h.Reporter.Report(new InvalidOperationException("壞了"));
            await dispatcher.DrainAsync();
            await dispatcher.DrainAsync();

            Assert.Equal(["log:壞了", "dialog:壞了", "log:框裡記憶體不足", "unrecoverable", "shutdown"], h.Events);
        });
    }

    [Fact]
    public void 錯誤框本身丟出無法復原的錯誤_要求結束()
    {
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);
            h.Ui.WhileDialogOpen = () => throw new OutOfMemoryException("框裡記憶體不足");

            h.Reporter.Report(new InvalidOperationException("壞了"));
            await dispatcher.DrainAsync();
            await dispatcher.DrainAsync();

            Assert.Equal(["log:壞了", "dialog:壞了", "log:框裡記憶體不足", "unrecoverable", "shutdown"], h.Events);
        });
    }

    [Fact]
    public void 錯誤框建立失敗是無法復原的錯誤_交給回報並要求結束()
    {
        // App.ShowError 自己接住建立或顯示對話框時的例外（例如記憶體不足時 new ErrorDialog），要交回來分類，不能只開退路框。
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            var handled = h.Reporter.TryReportUnrecoverable(new OutOfMemoryException("建立對話框時記憶體不足"));
            await dispatcher.DrainAsync();

            Assert.True(handled);
            Assert.Equal(["log:建立對話框時記憶體不足", "unrecoverable", "shutdown"], h.Events);
        });
    }

    [Fact]
    public void 錯誤框建立失敗是一般錯誤_交還呼叫端改用退路框()
    {
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            var handled = h.Reporter.TryReportUnrecoverable(new InvalidOperationException("XAML 資源載入失敗"));
            await dispatcher.DrainAsync();

            Assert.False(handled);
            Assert.Empty(h.Events);
        });
    }

    [Fact]
    public void 結束途中錯誤框建立失敗_只寫記錄_也不開退路框()
    {
        StaDispatcher.Run(async dispatcher =>
        {
            var h = new Harness(dispatcher);

            h.Lifetime.RequestShutdown();
            var handled = h.Reporter.TryReportUnrecoverable(new OutOfMemoryException("結束中記憶體不足"));
            await dispatcher.DrainAsync();

            Assert.True(handled);
            Assert.Equal(["shutdown", "log:結束中記憶體不足"], h.Events);
        });
    }

    private sealed class Harness
    {
        public Harness(Dispatcher dispatcher)
        {
            Ui = new FakeErrorUi(Events);
            Lifetime = new AppLifetime(() => Events.Add("shutdown"));
            Reporter = new UnhandledErrorReporter(dispatcher, Ui, Lifetime);
        }

        public List<string> Events { get; } = [];

        public FakeErrorUi Ui { get; }

        public AppLifetime Lifetime { get; }

        public UnhandledErrorReporter Reporter { get; }
    }

    /// <summary>假的錯誤介面：對話框「開著」的期間執行 WhileDialogOpen，模擬巢狀迴圈裡發生的事。</summary>
    private sealed class FakeErrorUi(List<string> events) : IUnhandledErrorUi
    {
        public Action? WhileDialogOpen { get; set; }

        public void Log(Exception exception) => events.Add($"log:{exception.Message}");

        public void ShowUnexpectedError(Exception exception)
        {
            events.Add($"dialog:{exception.Message}");
            WhileDialogOpen?.Invoke();
        }

        public void ReportUnrecoverable() => events.Add("unrecoverable");
    }
}
