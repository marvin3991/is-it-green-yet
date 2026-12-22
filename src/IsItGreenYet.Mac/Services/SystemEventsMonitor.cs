using System.Net.NetworkInformation;
using System.Runtime.InteropServices;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Mac.Interop;

namespace IsItGreenYet.Mac.Services;

/// <summary>
/// 把 macOS 的鎖定、解鎖、睡眠、喚醒、時區變更、網路恢復轉成 Engine 指令（對應 Windows 版的 SessionMonitor）。
/// </summary>
/// <remarks>
/// <para>
/// 睡眠一定要靠系統通知：Engine 另外用「兩次 tick 隔太久」判斷剛喚醒，但 macOS 的單調時鐘在睡眠時停住，那個判斷在這裡不會成立。
/// </para>
/// <para>
/// 鎖定的兩個通知名稱 Apple 沒有寫進文件，但一直沿用；收不到時只是鎖定期間照常輪詢、照常通知。
/// </para>
/// <para>處理常式都在主執行緒的 run loop 上執行，只把指令交給 Engine 的佇列。要在主執行緒建立與釋放。</para>
/// </remarks>
internal sealed unsafe partial class SystemEventsMonitor : IDisposable
{
    internal const string ScreenLocked = "com.apple.screenIsLocked";
    internal const string ScreenUnlocked = "com.apple.screenIsUnlocked";

    private const string IOKitLibrary = "/System/Library/Frameworks/IOKit.framework/IOKit";

    // 電源訊息，出自 IOMessage.h：iokit_common_msg(x) = 0xe0000000 | x。
    internal const uint CanSystemSleep = 0xe0000270;       // kIOMessageCanSystemSleep
    internal const uint SystemWillSleep = 0xe0000280;      // kIOMessageSystemWillSleep
    internal const uint SystemHasPoweredOn = 0xe0000300;   // kIOMessageSystemHasPoweredOn

    private const nint DeliverImmediately = 4;             // CFNotificationSuspensionBehaviorDeliverImmediately

    private readonly Action<EngineCommand> _post;
    private readonly Action<string, Exception> _reportError;
    private readonly string _timeZoneChanged;

    private GCHandle _self;
    private uint _powerConnection;
    private uint _powerNotifier;
    private nint _powerPort;
    private bool _started;
    private bool _disposed;

    public SystemEventsMonitor(Action<EngineCommand> post, Action<string, Exception> reportError)
    {
        _post = post;
        _reportError = reportError;
        _timeZoneChanged = CoreFoundation.ToManagedString(CoreFoundation.Constant("kCFTimeZoneSystemTimeZoneDidChangeNotification")) ?? string.Empty;
    }

    /// <summary>訂閱失敗時照常輪詢、照常通知，不擋啟動。</summary>
    public void Start()
    {
        if (_started || _disposed)
        {
            return;
        }

        _started = true;
        _self = GCHandle.Alloc(this);
        try
        {
            Observe(CoreFoundation.CFNotificationCenterGetDistributedCenter(), ScreenLocked);
            Observe(CoreFoundation.CFNotificationCenterGetDistributedCenter(), ScreenUnlocked);
            Observe(CoreFoundation.CFNotificationCenterGetLocalCenter(), _timeZoneChanged);
            StartPowerNotifications();
        }
        catch (Exception ex)
        {
            _reportError("訂閱系統事件失敗", ex);
        }

        try
        {
            NetworkChange.NetworkAvailabilityChanged += OnNetworkAvailabilityChanged;
        }
        catch (Exception ex)
        {
            _reportError("訂閱網路狀態變化失敗", ex);
        }
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }

        _disposed = true;
        if (!_started)
        {
            return;
        }

        NetworkChange.NetworkAvailabilityChanged -= OnNetworkAvailabilityChanged;

        // 全部取消訂閱之後才能釋放 GCHandle：通知帶著它當參數。
        var observer = GCHandle.ToIntPtr(_self);
        CoreFoundation.CFNotificationCenterRemoveEveryObserver(CoreFoundation.CFNotificationCenterGetDistributedCenter(), observer);
        CoreFoundation.CFNotificationCenterRemoveEveryObserver(CoreFoundation.CFNotificationCenterGetLocalCenter(), observer);
        StopPowerNotifications();
        _self.Free();
    }

    /// <summary>收到 CoreFoundation 的通知。</summary>
    internal void HandleNotification(string? name)
    {
        if (name == ScreenLocked)
        {
            Post(new EngineCommand.SetLocked(true));
        }
        else if (name == ScreenUnlocked)
        {
            Post(new EngineCommand.SetLocked(false));
        }
        else if (name == _timeZoneChanged)
        {
            // TimeZoneInfo.Local 不會自己更新，先清快取再讓 Engine 用新時區重算顯示。
            TimeZoneInfo.ClearCachedData();
            Post(new EngineCommand.TimeZoneChanged());
        }
    }

    /// <summary>收到電源訊息。回 true 時呼叫端要回覆系統「可以睡」，不回覆的話系統會等 30 秒才睡。</summary>
    internal bool HandlePowerMessage(uint message)
    {
        switch (message)
        {
            case CanSystemSleep:
                return true;
            case SystemWillSleep:
                Post(new EngineCommand.Suspend());
                return true;
            case SystemHasPoweredOn:
                Post(new EngineCommand.Resume());
                return false;
            default:
                return false;
        }
    }

    [UnmanagedCallersOnly]
    private static void OnNotification(nint center, nint observer, nint name, nint target, nint userInfo)
    {
        if (GCHandle.FromIntPtr(observer).Target is SystemEventsMonitor monitor)
        {
            monitor.Guard("處理系統通知失敗", () => monitor.HandleNotification(CoreFoundation.ToManagedString(name)));
        }
    }

    [UnmanagedCallersOnly]
    private static void OnPowerMessage(nint context, uint service, uint message, nint argument)
    {
        if (GCHandle.FromIntPtr(context).Target is SystemEventsMonitor monitor)
        {
            var reply = false;
            monitor.Guard("處理電源通知失敗", () => reply = monitor.HandlePowerMessage(message));
            if (reply)
            {
                IOAllowPowerChange(monitor._powerConnection, argument);
            }
        }
    }

    private void Observe(nint center, string name)
    {
        // CFNotificationCenter 會自己保留名稱。
        var cfName = CoreFoundation.CreateString(name);
        try
        {
            CoreFoundation.CFNotificationCenterAddObserver(center, GCHandle.ToIntPtr(_self), &OnNotification, cfName, 0, DeliverImmediately);
        }
        finally
        {
            CoreFoundation.Release(cfName);
        }
    }

    private void StartPowerNotifications()
    {
        _powerConnection = IORegisterForSystemPower(GCHandle.ToIntPtr(_self), out _powerPort, &OnPowerMessage, out _powerNotifier);
        if (_powerConnection == 0)
        {
            throw new InvalidOperationException("IORegisterForSystemPower 失敗，收不到睡眠與喚醒的通知。");
        }

        CoreFoundation.CFRunLoopAddSource(
            CoreFoundation.CFRunLoopGetMain(), IONotificationPortGetRunLoopSource(_powerPort), CoreFoundation.Constant("kCFRunLoopCommonModes"));
    }

    private void StopPowerNotifications()
    {
        if (_powerConnection == 0)
        {
            return;
        }

        // 順序照 Apple 的 QA1340：先移出 run loop、取消登記、關連線，最後才釋放 port。
        CoreFoundation.CFRunLoopRemoveSource(
            CoreFoundation.CFRunLoopGetMain(), IONotificationPortGetRunLoopSource(_powerPort), CoreFoundation.Constant("kCFRunLoopCommonModes"));
        _ = IODeregisterForSystemPower(ref _powerNotifier);
        _ = IOServiceClose(_powerConnection);
        IONotificationPortDestroy(_powerPort);
        _powerConnection = 0;
    }

    /// <summary>在執行緒集區上觸發。只在恢復時立即探測一次；斷線由 Engine 依連線錯誤自己判定。</summary>
    private void OnNetworkAvailabilityChanged(object? sender, NetworkAvailabilityEventArgs e)
    {
        if (e.IsAvailable)
        {
            Guard("轉送網路狀態失敗", () => Post(new EngineCommand.NetworkAvailable()));
        }
    }

    private void Post(EngineCommand command)
    {
        if (!Volatile.Read(ref _disposed))
        {
            _post(command);
        }
    }

    /// <summary>例外不能穿出原生的回呼，否則整個程式會直接結束。</summary>
    private void Guard(string context, Action action)
    {
        try
        {
            action();
        }
        catch (Exception ex)
        {
            _reportError(context, ex);
        }
    }

    [LibraryImport(IOKitLibrary)]
    private static partial uint IORegisterForSystemPower(
        nint context, out nint port, delegate* unmanaged<nint, uint, uint, nint, void> callback, out uint notifier);

    [LibraryImport(IOKitLibrary)]
    private static partial int IODeregisterForSystemPower(ref uint notifier);

    [LibraryImport(IOKitLibrary)]
    private static partial int IOAllowPowerChange(uint connection, nint notificationId);

    [LibraryImport(IOKitLibrary)]
    private static partial nint IONotificationPortGetRunLoopSource(nint port);

    [LibraryImport(IOKitLibrary)]
    private static partial void IONotificationPortDestroy(nint port);

    [LibraryImport(IOKitLibrary)]
    private static partial int IOServiceClose(uint connection);
}
