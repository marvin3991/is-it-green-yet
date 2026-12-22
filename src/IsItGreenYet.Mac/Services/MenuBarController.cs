using Avalonia;
using Avalonia.Controls;
using Avalonia.Platform;
using Avalonia.Threading;
using IsItGreenYet.App.Localization;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Tracking;

namespace IsItGreenYet.Mac.Services;

/// <summary>
/// 選單列圖示與它的選單（對應 Windows 版的系統匣）。圖示固定，不隨 CI 狀態改變；有連線問題時換成帶「!」的那一張。
/// </summary>
/// <remarks>
/// <para>圖示是模板圖（單色），深淺由 macOS 依選單列的底色決定。</para>
/// <para>
/// macOS 的習慣是點圖示就打開選單，不分左右鍵，所以選單最上面直接寫進行中與失敗的數量，不必像 Windows 那樣停在圖示上看 tooltip。
/// </para>
/// <para>只能在 UI 執行緒建立與操作；例外是 <see cref="PostSnapshot"/>。</para>
/// </remarks>
internal sealed class MenuBarController : IDisposable
{
    private const string AssetRoot = "avares://IsItGreenYet/Assets/";

    private readonly Func<bool> _isPaused;
    private readonly Action<string, Exception> _reportError;
    private readonly TimeProvider _time;
    private readonly WindowIcon _normalIcon = LoadIcon("menubar.png");
    private readonly WindowIcon _badgeIcon = LoadIcon("menubar-badge.png");
    private readonly TrayIcon _icon;

    private readonly NativeMenuItem _status = new() { IsEnabled = false };
    private readonly NativeMenuItem _issue = new() { IsEnabled = false, IsVisible = false };
    private readonly NativeMenuItem _open;
    private readonly NativeMenuItem _refresh;
    private readonly NativeMenuItem _pause;
    private readonly NativeMenuItem _repoManager;
    private readonly NativeMenuItem _settings;
    private readonly NativeMenuItem _openFolder;
    private readonly NativeMenuItem _exit;

    private MonitorSnapshot? _applied;
    private MonitorSnapshot? _incoming;
    private int _applyScheduled;
    private bool _disposed;

    /// <param name="isPaused">目前是不是暫停自動更新；決定顯示「暫停」或「恢復」。</param>
    public MenuBarController(Func<bool> isPaused, Action<string, Exception> reportError, TimeProvider time)
    {
        _isPaused = isPaused;
        _reportError = reportError;
        _time = time;

        _open = Item(() => OpenRequested);
        _refresh = Item(() => RefreshRequested);
        _pause = Item(() => PauseToggleRequested);
        _repoManager = Item(() => RepoManagerRequested);
        _settings = Item(() => SettingsRequested);
        _openFolder = Item(() => OpenFolderRequested);
        _exit = Item(() => ExitRequested);

        Menu = new NativeMenu
        {
            _status, _issue, _open, new NativeMenuItemSeparator(),
            _refresh, _pause, new NativeMenuItemSeparator(),
            _repoManager, _settings, _openFolder, new NativeMenuItemSeparator(),
            _exit,
        };
        RefreshLanguage();

        _icon = new TrayIcon { Icon = _normalIcon, Menu = Menu };
        MacOSProperties.SetIsTemplateIcon(_icon, true);
        TrayIcon.SetIcons(Application.Current!, [_icon]);
    }

    public event Action? OpenRequested;

    public event Action? RefreshRequested;

    public event Action? PauseToggleRequested;

    public event Action? RepoManagerRequested;

    public event Action? SettingsRequested;

    public event Action? OpenFolderRequested;

    public event Action? ExitRequested;

    internal NativeMenu Menu { get; }

    internal bool ShowsBadge => ReferenceEquals(_icon.Icon, _badgeIcon);

    /// <summary>可以從任何執行緒呼叫：只記下最新的快照，排一次到 UI 執行緒套用。</summary>
    public void PostSnapshot(MonitorSnapshot snapshot)
    {
        Interlocked.Exchange(ref _incoming, snapshot);
        if (Interlocked.Exchange(ref _applyScheduled, 1) == 0)
        {
            Dispatcher.UIThread.Post(ApplyIncoming, DispatcherPriority.Background);
        }
    }

    /// <summary>「自動更新」改變之後：選單改成「暫停」或「恢復」。</summary>
    public void RefreshPauseItem() => _pause.Header = _isPaused() ? Loc.Texts.TrayResume : Loc.Texts.TrayPause;

    public void RefreshLanguage()
    {
        var text = Loc.Texts;
        _open.Header = text.TrayOpen;
        _refresh.Header = text.TrayRefresh;
        _repoManager.Header = text.CommonRepoManager;
        _settings.Header = text.CommonSettings;
        _openFolder.Header = text.CommonOpenFolder;
        _exit.Header = text.TrayExit;
        RefreshPauseItem();
        ShowStatus();
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }

        _disposed = true;
        _icon.IsVisible = false;
        _icon.Dispose();
    }

    private static WindowIcon LoadIcon(string name) => new(AssetLoader.Open(new Uri(AssetRoot + name)));

    /// <summary>排到下一輪才執行：選單先關好，再開視窗。</summary>
    private NativeMenuItem Item(Func<Action?> handler)
    {
        var item = new NativeMenuItem();
        item.Click += (_, _) => Dispatcher.UIThread.Post(() =>
        {
            if (!_disposed)
            {
                handler()?.Invoke();
            }
        });
        return item;
    }

    private void ApplyIncoming()
    {
        Interlocked.Exchange(ref _applyScheduled, 0);
        if (Interlocked.Exchange(ref _incoming, null) is not { } snapshot || _disposed)
        {
            return;
        }

        try
        {
            _applied = snapshot;
            var icon = snapshot.Summary.Issues == ConnectionIssue.None ? _normalIcon : _badgeIcon;
            if (!ReferenceEquals(_icon.Icon, icon))
            {
                _icon.Icon = icon;
            }

            ShowStatus();
        }
        catch (Exception ex)
        {
            _reportError("更新選單列圖示", ex);
        }
    }

    /// <summary>數量與原因的文字用 Core 的 tooltip（和 Windows 的系統匣一致）：第一行是名稱，第二行是數量，有問題時第三行是原因。</summary>
    private void ShowStatus()
    {
        if (_applied is not { } snapshot)
        {
            _status.Header = Loc.Texts.CommonLoading;
            _issue.IsVisible = false;
            return;
        }

        DateTimeOffset? local = snapshot.LastUpdatedUtc is { } updated ? TimeZoneInfo.ConvertTime(updated, _time.LocalTimeZone) : null;
        var tooltip = StatusAggregator.TrayTooltip(snapshot.Summary, local, snapshot.TrayIssueLine);
        var lines = tooltip.Split('\n');
        _status.Header = lines[1];
        _issue.IsVisible = lines.Length > 2;
        _issue.Header = lines.Length > 2 ? lines[2] : string.Empty;
        _icon.ToolTipText = tooltip;
    }
}
