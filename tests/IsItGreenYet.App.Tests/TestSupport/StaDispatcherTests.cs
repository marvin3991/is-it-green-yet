using System.Windows.Threading;

namespace IsItGreenYet.App.Tests.TestSupport;

public class StaDispatcherTests
{
    [Fact]
    public void 本體跑在STA執行緒的Dispatcher上()
    {
        ApartmentState? apartment = null;
        var onDispatcherThread = false;
        StaDispatcher.Run(dispatcher =>
        {
            apartment = Thread.CurrentThread.GetApartmentState();
            onDispatcherThread = dispatcher.CheckAccess();
            return Task.CompletedTask;
        });

        Assert.Equal(ApartmentState.STA, apartment);
        Assert.True(onDispatcherThread);
    }

    [Fact]
    public void Drain之後排進去的操作都跑完了()
    {
        var ran = false;
        StaDispatcher.Run(async dispatcher =>
        {
            _ = dispatcher.BeginInvoke(() => ran = true);
            Assert.False(ran);
            await dispatcher.DrainAsync();
            Assert.True(ran);
        });
    }

    [Fact]
    public void 本體的例外在測試執行緒上丟出()
    {
        var ex = Assert.Throws<InvalidOperationException>(() =>
            StaDispatcher.Run(_ => throw new InvalidOperationException("本體失敗")));
        Assert.Equal("本體失敗", ex.Message);
    }
}
