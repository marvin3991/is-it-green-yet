using Avalonia.Controls;
using IsItGreenYet.App;
using IsItGreenYet.App.Services;
using IsItGreenYet.App.ViewModels;
using IsItGreenYet.Core.Data;
using IsItGreenYet.Core.Display;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Mac.Views;

namespace IsItGreenYet.Mac.Services;

/// <summary>
/// 開啟其他視窗、網址與資料夾的入口（對應 Windows 版的 WindowNavigator）。
/// repo 管理與設定已經開著時再叫一次，只把開著的那一個叫到前景。
/// </summary>
internal sealed class MacNavigator
{
    private readonly AppHost _host;
    private readonly MacServices _services;
    private readonly DockPresence _dock;
    private readonly EngineFeed _engine;

    private RepoManagerWindow? _repoManager;
    private SettingsWindow? _settings;

    public MacNavigator(AppHost host, MacServices services, DockPresence dock)
    {
        _host = host;
        _services = services;
        _dock = dock;

        // Engine 啟動之前就訂閱，每一份快照都收得到：視窗一打開就有最新的 repo 清單與登入狀態。
        _engine = new EngineFeed(host.Engine.Post, host.ReportBackgroundError);
        host.Engine.SnapshotPublished += _engine.Publish;
    }

    /// <summary>設定儲存成功、設定視窗關閉之後觸發。</summary>
    public event Action? SettingsSaved;

    public async Task OpenRepoManagerAsync(Window? owner)
    {
        if (BringToFront(_repoManager))
        {
            return;
        }

        var window = new RepoManagerWindow(_engine);
        _repoManager = window;

        // 開啟時另外抓一次協作 repo 清單，才列得出所有看得到的 repo；抓回來後由快照更新清單。
        _engine.Post(new EngineCommand.RepoManagerOpened());
        try
        {
            await ShowAsync(window, owner);
        }
        finally
        {
            _repoManager = null;
        }
    }

    public async Task OpenSettingsAsync(Window? owner)
    {
        if (BringToFront(_settings))
        {
            return;
        }

        var dependencies = new SettingsDependencies(
            Settings: _host.Settings,
            SaveSettings: _host.SaveSettings,
            Engine: _engine,
            CheckConnection: _host.Engine.CheckConnectionAsync,
            VerifyToken: _host.VerifyTokenAsync,
            Credentials: _services.Credentials,
            IsStartupEnabled: _services.LoginItems.IsEnabled,
            StartupNeedsRewrite: _services.LoginItems.NeedsRewrite,
            SetStartupEnabled: _services.LoginItems.SetEnabled,
            ReadAccount: () => new CacheRepository(_host.Paths.CacheDbPath, TimeProvider.System).GetAccount(),
            ErrorLog: _host.ErrorLog);

        var window = new SettingsWindow(new SettingsViewModel(dependencies), _engine, this, _host.Paths.RootDirectory);
        _settings = window;
        try
        {
            await ShowAsync(window, owner);
        }
        finally
        {
            _settings = null;
        }

        if (window.Saved)
        {
            SettingsSaved?.Invoke();
        }
    }

    /// <summary>用 Finder 開資料夾。開不起來時回 false（已寫 error.log），由呼叫端提示。</summary>
    public bool OpenDataFolder() => TryOpen(_host.Paths.RootDirectory, "開啟資料夾失敗");

    /// <summary>只開 <c>https://github.com/</c> 的網址，其他不開並寫 error.log。交給瀏覽器時用 AbsoluteUri 保留編碼。</summary>
    public LinkResult OpenLink(Uri uri)
    {
        if (!WebLinks.IsAllowed(uri))
        {
            _host.ErrorLog.WriteMessage("開啟連結", $"網址不是 https://github.com/，不開啟：{uri.OriginalString}");
            return LinkResult.Blocked;
        }

        return TryOpen(uri.AbsoluteUri, "開啟連結失敗") ? LinkResult.Opened : LinkResult.Failed;
    }

    /// <summary>視窗關閉後才完成。主視窗看得到時附在它上面；收在選單列時是獨立的視窗。</summary>
    private Task ShowAsync(Window window, Window? owner)
    {
        _dock.Track(window);
        return Dialogs.ShowAsync(window, owner);
    }

    private bool TryOpen(string target, string context)
    {
        try
        {
            _services.Open(target);
            return true;
        }
        catch (Exception ex) when (ex is System.ComponentModel.Win32Exception or InvalidOperationException or IOException)
        {
            _host.ErrorLog.Write(context, ex);
            return false;
        }
    }

    private static bool BringToFront(Window? window)
    {
        if (window is null)
        {
            return false;
        }

        if (window.WindowState == WindowState.Minimized)
        {
            window.WindowState = WindowState.Normal;
        }

        window.Activate();
        return true;
    }
}

internal enum LinkResult
{
    Opened,

    /// <summary>不是 https://github.com/ 的網址。</summary>
    Blocked,

    Failed,
}
