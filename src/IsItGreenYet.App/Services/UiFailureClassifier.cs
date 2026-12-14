using System.Diagnostics;
using System.Reflection;

namespace IsItGreenYet.App.Services;

/// <summary>判斷 UI 執行緒的例外是不是無法復原：發生之後所有視窗動作都會再失敗，程式不能繼續跑。</summary>
/// <remarks>
/// <para>
/// WPF 視窗用的畫面引擎（render partition）失效之後不會在同一個行程裡恢復，每次顯示、隱藏、移動視窗都會再丟例外。
/// 依 dotnet/wpf release/10.0 的原始碼，這時 UI 執行緒上的例外有兩種來源（WPF 的 internal 型別，只能用名稱比對）：
/// </para>
/// <list type="bullet">
/// <item>
/// 和畫面引擎同步或等它回覆的 DUCE.Channel.SyncFlush／WaitForNextMessage：用 MS.Internal.HRESULT.Check 把失敗轉成例外，
/// 記憶體不足是 OutOfMemoryException（2026-12-13 的 7 筆），其他原因依 HRESULT 轉換（失效時多半是 COMException），所以不看例外型別，看丟出的方法。
/// HRESULT.Check 有沒有被內嵌決定它會不會出現在堆疊最上層，所以先跳過它。
/// </item>
/// <item>
/// MediaContext.NotifyPartitionIsZombie：收到失效通知時丟 OutOfMemoryException 或 InvalidOperationException。
/// RenderTargetBitmap 用的同步分區也會經過它（由 NotifySyncChannelMessage 呼叫），那種 WPF 會換新的分區，可以恢復，不算。
/// </item>
/// </list>
/// <para>
/// 記憶體不足（OutOfMemoryException）不論從哪裡丟出都算，這是設計選擇：寧可多判也不漏判。UI 執行緒上配置失敗多半代表記憶體已經用完
/// （WPF 也把顯示卡記憶體不足轉成這個例外），畫面引擎隨時會跟著失敗，物件也可能只建立了一半。少數和可用記憶體無關的情況
/// （例如 StringBuilder 超過自訂的容量上限）也會被算進來；這個 App 沒有自訂容量上限的 StringBuilder。
/// </para>
/// </remarks>
internal static class UiFailureClassifier
{
    private const string HresultHelperType = "MS.Internal.HRESULT";
    private const string RenderChannelType = "System.Windows.Media.Composition.DUCE+Channel";
    private const string MediaContextType = "System.Windows.Media.MediaContext";
    private const string NotifyPartitionIsZombieMethod = "NotifyPartitionIsZombie";
    private const string NotifySyncChannelMessageMethod = "NotifySyncChannelMessage";
    private static readonly string[] RenderChannelMethods = ["SyncFlush", "WaitForNextMessage"];

    public static bool IsUnrecoverable(Exception exception) =>
        Unwrap(exception) switch
        {
            OutOfMemoryException => true,
            { } actual => ThrownByDeadRenderer(actual),
            null => false,
        };

    /// <summary>用 Delegate.DynamicInvoke 執行的 Dispatcher 操作，例外會被包在 TargetInvocationException 裡，WPF 不會拆開。</summary>
    private static Exception? Unwrap(Exception exception)
    {
        Exception? current = exception;
        while (current is TargetInvocationException wrapper)
        {
            current = wrapper.InnerException;
        }

        return current;
    }

    /// <summary>
    /// 只看丟出例外的那一層（跳過 HRESULT.Check）：堆疊下方經過 WPF 的繪製流程很平常，例如版面配置時呼叫到 App 的程式碼，
    /// 那是一般的錯誤，不代表畫面引擎失效。
    /// </summary>
    private static bool ThrownByDeadRenderer(Exception exception)
    {
        var methods = new StackTrace(exception, fNeedFileInfo: false).GetFrames()
            .Select(frame => frame.GetMethod())
            .SkipWhile(method => IsMethodOf(method, HresultHelperType))
            .Take(2)
            .ToArray();
        if (methods.Length == 0 || methods[0] is not { } thrower)
        {
            return false;
        }

        if (IsMethodOf(thrower, RenderChannelType) && RenderChannelMethods.Contains(thrower.Name, StringComparer.Ordinal))
        {
            return true;
        }

        return IsMethodOf(thrower, MediaContextType, NotifyPartitionIsZombieMethod)
            && !(methods.Length > 1 && IsMethodOf(methods[1], MediaContextType, NotifySyncChannelMessageMethod));
    }

    private static bool IsMethodOf(MethodBase? method, string typeFullName, string? methodName = null) =>
        method?.DeclaringType?.FullName == typeFullName
        && (methodName is null || method.Name == methodName);
}
