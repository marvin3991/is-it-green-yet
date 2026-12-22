using Avalonia.Controls;

namespace IsItGreenYet.Mac.Views;

internal static class Dialogs
{
    /// <summary>
    /// 顯示視窗，關閉後才完成。<paramref name="owner"/> 看得到時是它的強制回應視窗；
    /// 沒有 owner 或它收在選單列時（沒顯示的視窗不能當 owner）改成獨立視窗，在螢幕置中。
    /// </summary>
    public static async Task ShowAsync(Window window, Window? owner)
    {
        if (owner is { IsVisible: true })
        {
            window.WindowStartupLocation = WindowStartupLocation.CenterOwner;
            await window.ShowDialog(owner);
            return;
        }

        var closed = new TaskCompletionSource();
        window.WindowStartupLocation = WindowStartupLocation.CenterScreen;
        window.Closed += (_, _) => closed.TrySetResult();
        window.Show();
        window.Activate();
        await closed.Task;
    }
}
