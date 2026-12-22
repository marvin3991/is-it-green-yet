using System.Globalization;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Controls.ApplicationLifetimes;
using Avalonia.Markup.Xaml;
using Avalonia.Threading;
using IsItGreenYet.App.Localization;
using IsItGreenYet.Core;
using IsItGreenYet.Core.Logging;
using IsItGreenYet.Core.Services;
using IsItGreenYet.Mac.Interop;
using IsItGreenYet.Mac.Services;
using IsItGreenYet.Mac.Views;

namespace IsItGreenYet.Mac;

/// <summary>程式的進入點：資料夾 → 單一實例 → error.log → <see cref="MacShell"/>；另外處理 Dock 喚回、結束與未預期的錯誤。</summary>
public partial class MacApp : Application
{
    private readonly SecretRedactor _redactor = new();
    private SingleInstance? _instance;
    private ErrorLog? _errorLog;
    private MacShell? _shell;
    private AppPaths? _paths;

    public override void Initialize()
    {
        AvaloniaXamlLoader.Load(this);
        var menu = new ApplicationMenu(() => _shell);
        NativeMenu.SetMenu(this, menu.Menu);
        Loc.Instance.LanguageChanged += menu.RefreshLanguage;
    }

    public override void OnFrameworkInitializationCompleted()
    {
        base.OnFrameworkInitializationCompleted();

        // 測試用無畫面的 lifetime，自己組 MacShell。
        if (ApplicationLifetime is IClassicDesktopStyleApplicationLifetime desktop)
        {
            desktop.ShutdownMode = ShutdownMode.OnExplicitShutdown;
            _ = StartAsync(desktop);
        }
    }

    private async Task StartAsync(IClassicDesktopStyleApplicationLifetime desktop)
    {
        // 通知的時間界線是程式啟動時間，在任何耗時的初始化之前記下來。
        var time = new SleepAwareTimeProvider();
        var startedAt = time.GetUtcNow();
        var displayCulture = CultureInfo.CurrentUICulture;

        // 不檢查資料夾在不在：預設的檢查在 ~/Library/Application Support 不存在時回空字串，資料會寫到目前的資料夾。
        _paths = new AppPaths(Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData, Environment.SpecialFolderOption.DoNotVerify),
            AppPaths.FolderName));
        var settingsStore = new SettingsService(_paths.SettingsPath, displayCulture);
        Loc.Instance.Apply(settingsStore.PeekLanguage());

        string failure;
        try
        {
            _paths.EnsureCreated();
            _errorLog = new ErrorLog(_paths.RootDirectory, _redactor, time);
            _instance = SingleInstance.TryAcquire(_paths.RootDirectory);
            if (_instance is null)
            {
                if (await SingleInstance.RequestActivationAsync(_paths.RootDirectory))
                {
                    desktop.Shutdown();
                    return;
                }

                // 沒有人回應：另一份剛好結束，或根本不是被占用（例如磁碟滿了）。再試一次，還是不行就說明原因，不能默默結束。
                _instance = SingleInstance.Acquire(_paths.RootDirectory);
            }

            Dispatcher.UIThread.UnhandledException += OnUnhandledException;
            TaskScheduler.UnobservedTaskException += OnUnobservedTaskException;

            var startInMenuBar = desktop.Args?.Contains(LoginItemManager.BackgroundArgument, StringComparer.OrdinalIgnoreCase) == true;
            _shell = MacShell.Start(_paths, settingsStore, MacServices.CreateDefault(), _errorLog, _redactor, time, startedAt, startInMenuBar);
            Connect(desktop, _shell, _instance);
            return;
        }
        catch (ShellStartException ex)
        {
            failure = ex.Message;
        }
        catch (InvalidOperationException ex) when (_errorLog is null)
        {
            // 資料夾建不起來：訊息已經含路徑與原因（AppPaths.EnsureCreated）。
            failure = ex.Message;
        }
        catch (Exception ex)
        {
            _errorLog?.Write("啟動失敗", ex);
            failure = Loc.Format(Loc.Texts.StartupFailed, _paths.ErrorLogPath, _redactor.Redact(ex.Message));
        }

        try
        {
            // 這時沒有其他視窗：出現在 Dock 與 ⌘Tab，被別的程式蓋住時才找得到。
            AppKit.SetShownInDock(true);
            await Dialogs.ShowAsync(MessageDialog.Error(failure), owner: null);
        }
        finally
        {
            _instance?.Dispose();
            desktop.Shutdown();
        }
    }

    private void Connect(IClassicDesktopStyleApplicationLifetime desktop, MacShell shell, SingleInstance instance)
    {
        shell.ExitRequested += () =>
        {
            shell.MainWindow.PrepareToExit();
            desktop.Shutdown();
        };

        // 登出、關機，或從 Dock 選「結束」：不經過 ExitRequested，也要先存好位置，並讓視窗關得掉。
        desktop.ShutdownRequested += (_, _) => shell.MainWindow.PrepareToExit();
        desktop.Exit += (_, _) =>
        {
            shell.Stop();
            instance.Dispose();
        };

        // 程式在跑時又從 Finder、Dock 或 Launchpad 開一次。
        if (this.TryGetFeature<IActivatableLifetime>() is { } activatable)
        {
            activatable.Activated += (_, e) =>
            {
                if (e.Kind == ActivationKind.Reopen)
                {
                    shell.MainWindow.BringToFront();
                }
            };
        }

        instance.ActivationRequested += () => Dispatcher.UIThread.Post(shell.MainWindow.BringToFront);
        instance.StartListening(shell.Host.ReportBackgroundError);
    }

    /// <summary>UI 執行緒的未預期例外：寫 error.log、跳對話框、程式繼續執行；記憶體不足時結束程式（同 Windows 版）。</summary>
    private void OnUnhandledException(object sender, DispatcherUnhandledExceptionEventArgs e)
    {
        _errorLog?.Write("未處理的例外", e.Exception);
        if (_shell is { } shell && e.Exception is OutOfMemoryException)
        {
            Dispatcher.UIThread.Post(shell.RequestExit);
        }
        else if (_shell is not null)
        {
            var message = Loc.Format(Loc.Texts.ErrorUnexpectedWithLog, _paths!.ErrorLogPath, _redactor.Redact(e.Exception.Message));
            Dispatcher.UIThread.Post(() => _ = _shell.ShowUnexpectedErrorAsync(message));
        }

        e.Handled = true;
    }

    /// <summary>沒有人等待的背景工作失敗（在終結器執行緒上觸發）：寫 error.log、橫幅提示，不跳對話框。</summary>
    private void OnUnobservedTaskException(object? sender, UnobservedTaskExceptionEventArgs e)
    {
        e.SetObserved();
        const string Context = "背景工作發生未處理的例外";
        if (_shell is { } shell)
        {
            shell.Host.ReportBackgroundError(Context, e.Exception);
        }
        else
        {
            _errorLog?.Write(Context, e.Exception);
        }
    }
}
