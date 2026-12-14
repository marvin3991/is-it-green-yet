using System.Windows;
using System.Windows.Interop;
using IsItGreenYet.App.Services;
using IsItGreenYet.App.Tests.TestSupport;

namespace IsItGreenYet.App.Tests.Services;

public class AppLifetimeTests
{
    [Fact]
    public void 要求結束兩次_只呼叫一次Shutdown()
    {
        var calls = 0;
        var lifetime = new AppLifetime(() => calls++);

        lifetime.RequestShutdown();
        lifetime.RequestShutdown();

        Assert.True(lifetime.IsShutdownRequested);
        Assert.Equal(1, calls);
    }

    [Fact]
    public void 還沒要求結束()
    {
        var lifetime = new AppLifetime(() => { });

        Assert.False(lifetime.IsShutdownRequested);
    }

    [Fact]
    public void 工作階段結束_算已經要求結束_之後不再自己呼叫Shutdown()
    {
        // WPF 在 SessionEnding 沒有取消時自己會結束程式，不能再排一次。
        var calls = 0;
        var lifetime = new AppLifetime(() => calls++);

        lifetime.MarkSessionEnding();
        lifetime.RequestShutdown();

        Assert.True(lifetime.IsShutdownRequested);
        Assert.Equal(0, calls);
    }

    [Fact]
    public void 主視窗真的關掉之後才呼叫Shutdown_這時再關一次也不會丟例外()
    {
        // 12-13 的錯誤框：在 Closing 裡就呼叫 Shutdown，Shutdown 關所有視窗時碰到還在關閉中的主視窗，丟 InvalidOperationException。
        StaDispatcher.Run(_ =>
        {
            Window? window = null;
            Exception? closeAgain = new InvalidOperationException("沒有呼叫 Shutdown");
            var calls = 0;
            var lifetime = new AppLifetime(() =>
            {
                calls++;
                closeAgain = Record.Exception(() => window!.Close());
            });
            window = CreateHiddenWindow();
            lifetime.ShutdownWhenClosed(window);
            var callsDuringClosing = -1;
            window.Closing += (_, _) => callsDuringClosing = calls;

            window.Close();

            Assert.Equal(0, callsDuringClosing);
            Assert.Equal(1, calls);
            Assert.Null(closeAgain);
            return Task.CompletedTask;
        });
    }

    [Fact]
    public void 主視窗開始關閉就算已經要求結束()
    {
        // 關閉途中（隱藏、摧毀視窗）發生的錯誤也要當成結束途中，只寫記錄，不再跳框（設計審查找到的情況）。
        StaDispatcher.Run(_ =>
        {
            var lifetime = new AppLifetime(() => { });
            var window = CreateHiddenWindow();
            lifetime.ShutdownWhenClosed(window);
            var requestedDuringClosing = false;
            window.Closing += (_, _) => requestedDuringClosing = lifetime.IsShutdownRequested;

            window.Close();

            Assert.True(requestedDuringClosing);
            return Task.CompletedTask;
        });
    }

    [Fact]
    public void 工作階段結束時WPF關掉主視窗_不再自己呼叫Shutdown()
    {
        StaDispatcher.Run(_ =>
        {
            var calls = 0;
            var lifetime = new AppLifetime(() => calls++);
            var window = CreateHiddenWindow();
            lifetime.ShutdownWhenClosed(window);

            lifetime.MarkSessionEnding();
            window.Close();

            Assert.Equal(0, calls);
            return Task.CompletedTask;
        });
    }

    [Fact]
    public void 關閉被取消_不要求結束()
    {
        // 主視窗的 ✕ 預設是收到系統匣：Closing 取消、視窗沒有關。
        StaDispatcher.Run(_ =>
        {
            var calls = 0;
            var lifetime = new AppLifetime(() => calls++);
            var window = CreateHiddenWindow();
            var cancel = true;
            window.Closing += (_, e) => e.Cancel = cancel;
            lifetime.ShutdownWhenClosed(window);

            window.Close();

            Assert.Equal(0, calls);
            Assert.False(lifetime.IsShutdownRequested);

            cancel = false;
            window.Close();
            Assert.Equal(1, calls);
            return Task.CompletedTask;
        });
    }

    /// <summary>只建立視窗控制代碼、不顯示（同 App 帶 --tray 啟動時的主視窗），測試不會在畫面上閃視窗。</summary>
    private static Window CreateHiddenWindow()
    {
        var window = new Window { ShowInTaskbar = false };
        new WindowInteropHelper(window).EnsureHandle();
        return window;
    }
}
