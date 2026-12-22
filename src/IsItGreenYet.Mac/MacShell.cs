using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Threading;
using IsItGreenYet.App;
using IsItGreenYet.App.Localization;
using IsItGreenYet.Core;
using IsItGreenYet.Core.Data;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Logging;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Notifications;
using IsItGreenYet.Core.Services;
using IsItGreenYet.Mac.Localization;
using IsItGreenYet.Mac.Services;
using IsItGreenYet.Mac.Views;

namespace IsItGreenYet.Mac;

/// <summary>
/// 把監看引擎、主視窗、選單列圖示、提示視窗與系統事件接起來（對應 Windows 版 App.xaml.cs 的 InitializeShell 與 OnExit）。
/// 和 <see cref="MacApp"/> 分開，E2E 測試才能用假的 GitHub 與鑰匙圈跑同一份組裝。只在 UI 執行緒使用。
/// </summary>
internal sealed class MacShell
{
    /// <summary>設計選擇：結束時最多等 Engine 收尾這麼久（同 Windows 版），收不完就直接結束，不讓程式關不掉。</summary>
    private static readonly TimeSpan HostDisposeTimeout = TimeSpan.FromSeconds(5);

    private readonly MacServices _services;
    private readonly ErrorLog _errorLog;
    private readonly CancellationTokenSource _shutdown = new();
    private readonly DispatcherTimer _tickTimer = new() { Interval = Tuning.EngineTick };
    private readonly SystemEventsMonitor? _systemEvents;
    private readonly LocalizedMenuItems _windowMenuText = new();
    private readonly DockPresence _dock;
    private readonly Queue<(string Message, bool Unexpected)> _errors = new();
    private bool _errorOpen;

    /// <summary>未預期錯誤的對話框排著或正開著。</summary>
    private bool _unexpectedErrorPending;

    private bool _stopped;

    private MacShell(AppHost host, MacServices services, ErrorLog errorLog, TimeProvider time)
    {
        Host = host;
        _services = services;
        _errorLog = errorLog;

        _dock = new DockPresence(services.SetShownInDock);
        Navigator = new MacNavigator(host, services, _dock);
        MainWindow = new MainWindow(host, Navigator, services.ReduceMotion);
        _dock.Track(MainWindow);
        MainWindow.ErrorRaised += message => _ = ShowErrorAsync(message);
        MainWindow.ExitRequested += RequestExit;

        MenuBar = new MenuBarController(() => host.Settings.RefreshMode == RefreshMode.Paused, host.ReportBackgroundError, time);
        MenuBar.OpenRequested += MainWindow.BringToFront;
        MenuBar.RefreshRequested += MainWindow.RefreshNow;
        MenuBar.PauseToggleRequested += MainWindow.ToggleAutoRefreshPaused;
        MenuBar.RepoManagerRequested += OpenRepoManager;
        MenuBar.SettingsRequested += OpenSettings;
        MenuBar.OpenFolderRequested += OpenDataFolder;
        MenuBar.ExitRequested += RequestExit;
        MainWindow.RefreshModeChanged += MenuBar.RefreshPauseItem;
        host.Engine.SnapshotPublished += MenuBar.PostSnapshot;

        Toast = new ToastWindow(Navigator, MainWindow.BringToFront, time);
        Toast.Dismissed += () => host.Engine.Post(new EngineCommand.ToastDismissed());
        host.Engine.ToastReady += OnToastReady;

        Loc.Instance.LanguageChanged += OnLanguageChanged;
        NativeMenu.SetMenu(MainWindow, CreateWindowMenu());

        // 換語言時主視窗的選單可能還沒回到螢幕上方（設定視窗剛關），所以主視窗變成使用中時再同步一次。
        MainWindow.Activated += (_, _) => SyncMenuTitles();
        if (services.UseSystemEvents)
        {
            _systemEvents = new SystemEventsMonitor(host.Engine.Post, host.ReportBackgroundError);
        }

        _tickTimer.Tick += OnTick;
    }

    /// <summary>使用者要求結束程式。</summary>
    public event Action? ExitRequested;

    public AppHost Host { get; }

    public MacNavigator Navigator { get; }

    public MainWindow MainWindow { get; }

    public MenuBarController MenuBar { get; }

    public ToastWindow Toast { get; }

    /// <summary>資料庫 → 設定 → 語言 → 引擎與視窗。任何一步失敗都丟例外，由呼叫端顯示後結束程式。</summary>
    /// <param name="paths">資料夾已經建立。</param>
    /// <param name="startInMenuBar">不開主視窗，只出現在選單列（登入時自動啟動）。</param>
    /// <exception cref="ShellStartException">可以直接顯示給使用者的失敗原因；已寫進 error.log。</exception>
    public static MacShell Start(
        AppPaths paths, SettingsService settingsStore, MacServices services, ErrorLog errorLog, SecretRedactor redactor,
        TimeProvider time, DateTimeOffset startedAtUtc, bool startInMenuBar)
    {
        DatabaseInitResult database;
        try
        {
            database = DatabaseInitializer.Ensure(paths.CacheDbPath, time);
        }
        catch (Exception ex)
        {
            errorLog.Write("快取資料庫初始化失敗", ex);
            throw new ShellStartException(Loc.Format(Loc.Texts.StartupDatabaseFailed, paths.CacheDbPath, redactor.Redact(ex.Message)), ex);
        }

        var firstRun = !File.Exists(paths.SettingsPath);
        var settings = settingsStore.Load();
        Loc.Instance.Apply(settings.Language);
        if (firstRun)
        {
            // 只在檔案原本不存在時寫：損毀但改名失敗時檔案還在，不能拿預設值蓋掉它。
            TrySaveInitialSettings(settingsStore, settings, errorLog);
        }

        var platform = new AppHostPlatform(action => Dispatcher.UIThread.Post(action), services.Credentials, services.Processes, services.Handler);
        var host = new AppHost(
            paths, settingsStore, settings, errorLog, redactor, time, startedAtUtc, StartupWarning(database, settingsStore, errorLog), platform);
        var shell = new MacShell(host, services, errorLog, time);
        shell._systemEvents?.Start();
        if (!startInMenuBar)
        {
            shell.MainWindow.BringToFront();
        }

        shell.StartEngine();
        return shell;
    }

    /// <summary>結束前的收尾：先停掉畫面與事件，再等引擎收尾。只能呼叫一次以上而沒有副作用。</summary>
    public void Stop()
    {
        if (_stopped)
        {
            return;
        }

        _stopped = true;
        _tickTimer.Stop();
        MainWindow.PrepareToExit();
        Loc.Instance.LanguageChanged -= OnLanguageChanged;
        Host.Engine.ToastReady -= OnToastReady;
        Host.Engine.SnapshotPublished -= MenuBar.PostSnapshot;
        Toast.Shutdown();
        MenuBar.Dispose();
        _systemEvents?.Dispose();
        _shutdown.Cancel();

        try
        {
            // 在執行緒集區上等：Engine 收尾時若要回到 UI 執行緒，就不會和這裡互相等待。
            if (!Task.Run(async () => await Host.DisposeAsync().ConfigureAwait(false)).Wait(HostDisposeTimeout))
            {
                _errorLog.WriteMessage("結束程式", $"監看引擎在 {HostDisposeTimeout.TotalSeconds} 秒內沒有收尾完成，直接結束。");
            }
        }
        catch (Exception ex)
        {
            _errorLog.Write("結束監看引擎失敗", ex);
        }
    }

    /// <summary>錯誤對話框。已經開著一個時排在後面，關掉之後接著顯示：寫入被拒的說明只出現在這裡，不能丟掉。</summary>
    public Task ShowErrorAsync(string message) => ShowErrorAsync(message, unexpected: false);

    /// <summary>未預期例外的對話框。前一個還沒關掉時不再加：連續出錯時才關得完，原因都在 error.log（同 Windows 版）。</summary>
    public Task ShowUnexpectedErrorAsync(string message)
    {
        if (_unexpectedErrorPending)
        {
            return Task.CompletedTask;
        }

        _unexpectedErrorPending = true;
        return ShowErrorAsync(message, unexpected: true);
    }

    /// <summary>使用者要求結束：選單列與程式選單的「結束」。</summary>
    internal void RequestExit() => ExitRequested?.Invoke();

    internal async void OpenRepoManager() => await Navigator.OpenRepoManagerAsync(MainWindow);

    internal async void OpenSettings() => await Navigator.OpenSettingsAsync(MainWindow);

    private async Task ShowErrorAsync(string message, bool unexpected)
    {
        _errors.Enqueue((message, unexpected));
        if (_errorOpen)
        {
            return;
        }

        _errorOpen = true;
        try
        {
            while (!_stopped && _errors.TryDequeue(out var next))
            {
                await ShowErrorDialogAsync(next.Message);
                if (next.Unexpected)
                {
                    _unexpectedErrorPending = false;
                }
            }
        }
        finally
        {
            _errorOpen = false;
        }
    }

    private async Task ShowErrorDialogAsync(string message)
    {
        try
        {
            var dialog = MessageDialog.Error(message);

            // 主視窗收起來時它是唯一的視窗：要出現在 Dock 與 ⌘Tab，被別的程式蓋住時才找得到。
            _dock.Track(dialog);
            await Dialogs.ShowAsync(dialog, MainWindow);
        }
        catch (Exception ex)
        {
            // 對話框本身失敗時只留記錄，不再開一個。
            _errorLog.Write("顯示錯誤對話框失敗", ex);
        }
    }

    private static void TrySaveInitialSettings(SettingsService settingsStore, AppSettings settings, ErrorLog errorLog)
    {
        try
        {
            settingsStore.Save(settings);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            errorLog.Write("建立設定檔失敗", ex);
        }
    }

    /// <summary>資料庫與設定檔的復原提示，只留比較嚴重的那一則（同 Windows 版）；換語言時用同一個識別碼重新產生。</summary>
    private static Func<AppLanguage, BannerInfo>? StartupWarning(DatabaseInitResult database, SettingsService settingsStore, ErrorLog errorLog)
    {
        if (settingsStore.LastLoadError is { } error)
        {
            errorLog.Write("讀不到設定檔，這次用預設值", error);
        }

        (BannerKind Kind, Func<AppLanguage, string> Text)? notice =
            database.RecoveredFromCorruption
                ? (BannerKind.DatabaseRecovered, language => UiText.DatabaseRebuilt(Path.GetFileName(database.BackupPath), language))
            : settingsStore.LastRecoveryBackupPath is not null
                ? (BannerKind.SettingsRecovered, language => UiText.Of(language).BannerSettingsRecovered)
            : settingsStore.LoadFailedFileKept
                ? (BannerKind.SettingsRecovered, language => UiText.Of(language).BannerSettingsLoadFailed)
            : null;
        if (notice is not { } found)
        {
            return null;
        }

        var id = BannerInfo.NextNoticeId();
        return language => new BannerInfo(found.Kind, found.Text(language), Until: null) { NoticeId = id };
    }

    /// <summary>主視窗在程式選單右邊的「顯示方式」與「視窗」。</summary>
    private NativeMenu CreateWindowMenu() =>
    [
        _windowMenuText.Submenu(text => text.View,
        [
            _windowMenuText.Item(text => text.Refresh, MainWindow.RefreshNow, new KeyGesture(Key.R, KeyModifiers.Meta)),
            _windowMenuText.Item(text => text.Find, MainWindow.FocusSearch, new KeyGesture(Key.F, KeyModifiers.Meta)),
        ]),
        _windowMenuText.Submenu(text => text.Window,
        [
            _windowMenuText.Item(text => text.Minimize, () => MainWindow.WindowState = WindowState.Minimized, new KeyGesture(Key.M, KeyModifiers.Meta)),
            _windowMenuText.Item(text => text.CloseWindow, MainWindow.Close, new KeyGesture(Key.W, KeyModifiers.Meta)),
        ]),
    ];

    /// <summary>等 Avalonia 把新的文字交給系統之後才同步。</summary>
    private void SyncMenuTitles() => Dispatcher.UIThread.Post(_services.SyncMenuTitles, DispatcherPriority.Background);

    private void OpenDataFolder()
    {
        if (!Navigator.OpenDataFolder())
        {
            _ = ShowErrorAsync(Loc.Texts.CommonFolderFailed);
        }
    }

    private void OnLanguageChanged()
    {
        MenuBar.RefreshLanguage();
        _windowMenuText.Refresh();
        SyncMenuTitles();
    }

    /// <summary>Engine 在背景執行緒觸發。提示失敗不跳對話框：通知可能接連進來。</summary>
    private void OnToastReady(ToastContent content) => Dispatcher.UIThread.Post(() =>
    {
        try
        {
            Toast.Present(content);
        }
        catch (Exception ex)
        {
            Host.ReportBackgroundError("顯示通知提示", ex);
        }
    });

    private async void StartEngine()
    {
        try
        {
            var start = Host.Engine.StartAsync(_shutdown.Token);
            _tickTimer.Start();
            await start;
        }
        catch (OperationCanceledException) when (_shutdown.IsCancellationRequested)
        {
            // 程式正在結束。
        }
        catch (Exception ex)
        {
            _tickTimer.Stop();
            Host.ReportBackgroundError("監看引擎啟動失敗", ex);
        }
    }

    private void OnTick(object? sender, EventArgs e)
    {
        try
        {
            Host.Engine.Tick();
        }
        catch (Exception ex)
        {
            // 會失敗代表 Engine 已經不能用；停掉計時器，免得每秒寫一筆 error.log。
            _tickTimer.Stop();
            Host.ReportBackgroundError("監看引擎 Tick 失敗", ex);
        }
    }
}

/// <summary>啟動失敗；<see cref="Exception.Message"/> 是目前語言的說明，可以直接顯示。</summary>
internal sealed class ShellStartException(string message, Exception inner) : Exception(message, inner);
