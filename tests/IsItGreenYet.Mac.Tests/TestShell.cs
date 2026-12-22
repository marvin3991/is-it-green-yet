using System.Globalization;
using System.Reflection;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Input;
using Avalonia.Media.Imaging;
using Avalonia.Threading;
using Avalonia.VisualTree;
using IsItGreenYet.App.Localization;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Logging;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Services;
using IsItGreenYet.Core.Tests.Engine;
using IsItGreenYet.Core.Tests.TestSupport;
using IsItGreenYet.Mac.Services;
using IsItGreenYet.Mac.Views;

namespace IsItGreenYet.Mac.Tests;

/// <summary>
/// E2E 測試的環境：真的 <see cref="MacShell"/>、監看引擎、SQLite 與視窗，只有外部資源是假的
/// （GitHub、gh、鑰匙圈、瀏覽器、Dock；登入項目寫在暫存資料夾）。操作一律用模擬的滑鼠與鍵盤。
/// </summary>
internal sealed class TestShell : IDisposable
{
    /// <summary>等畫面或引擎的上限；正常是幾十毫秒到 3 秒（通知要等 2 秒的合併時間）。</summary>
    private static readonly TimeSpan WaitLimit = TimeSpan.FromSeconds(10);
    private static readonly TimeSpan PollInterval = TimeSpan.FromMilliseconds(15);

    /// <summary>設了這個環境變數時，<see cref="Capture"/> 把畫面存到那個資料夾。</summary>
    private const string ScreenshotVariable = "IIGY_SCREENSHOTS";

    private readonly TempWorkspace _workspace = new();

    public TestShell()
    {
        GitHub = new FakeGitHub(TimeProvider.System);
        LoginItems = new LoginItemManager(_workspace.PathTo("LaunchAgents"), () => Environment.ProcessPath);
        Repo = GitHub.AddRepo(FakeData.Repo(FakeData.RepoId, FakeData.RepoName, Now.AddMinutes(-20), push: true));
    }

    public static DateTimeOffset Now => TimeProvider.System.GetUtcNow();

    public FakeGitHub GitHub { get; }

    public RepoWorld Repo { get; }

    public FakeCredentials Credentials { get; } = new();

    public FakeGh Gh { get; } = new();

    public LoginItemManager LoginItems { get; }

    public List<string> Opened { get; } = [];

    public List<bool> DockChanges { get; } = [];

    public bool ExitRequested { get; private set; }

    public MacShell Shell { get; private set; } = null!;

    public MainWindow Main => Shell.MainWindow;

    public string DatabasePath => _workspace.Paths.CacheDbPath;

    public string SettingsPath => _workspace.Paths.SettingsPath;

    public string ErrorLog => File.Exists(_workspace.Paths.ErrorLogPath) ? File.ReadAllText(_workspace.Paths.ErrorLogPath) : string.Empty;

    /// <summary>重新讀一次 settings.json。</summary>
    public AppSettings SavedSettings => new SettingsService(_workspace.Paths.SettingsPath).Load();

    /// <param name="configure">啟動之前改設定；檢查新版本預設關閉。</param>
    public void Start(Action<AppSettings>? configure = null, bool startInMenuBar = false)
    {
        // 第一次執行的語言跟著系統；固定成中文，在英文的電腦（例如 CI）上結果才一樣。
        var store = new SettingsService(_workspace.Paths.SettingsPath, CultureInfo.GetCultureInfo("zh-TW"));
        var settings = store.Load();
        settings.CheckForUpdates = false;
        configure?.Invoke(settings);
        store.Save(settings);

        var redactor = new SecretRedactor();
        var services = new MacServices(
            Credentials, Gh, LoginItems, Opened.Add, DockChanges.Add, () => { }, () => false, UseSystemEvents: false, GitHub.Handler);
        Shell = MacShell.Start(
            _workspace.Paths, store, services, new ErrorLog(_workspace.Paths.RootDirectory, redactor, TimeProvider.System),
            redactor, TimeProvider.System, Now, startInMenuBar);
        Shell.ExitRequested += () => ExitRequested = true;
    }

    /// <summary>模擬結束後重新開啟：資料夾不變。</summary>
    public void Restart(bool startInMenuBar = false)
    {
        Stop();
        Start(startInMenuBar: startInMenuBar);
    }

    public Task WaitForRowsAsync(int count) =>
        WaitUntilAsync(() => Main.ViewModel.Rows.Count == count && RunItems().Count() == count, $"主清單有 {count} 列");

    public async Task WaitUntilAsync(Func<bool> condition, string what)
    {
        var started = TimeProvider.System.GetTimestamp();
        while (true)
        {
            Dispatcher.UIThread.RunJobs();
            if (condition())
            {
                return;
            }

            if (TimeProvider.System.GetElapsedTime(started) > WaitLimit)
            {
                Assert.Fail($"等不到：{what}\n摘要：{Shell?.MainWindow.ViewModel.SummaryText}\nerror.log：{ErrorLog}");
            }

            await Task.Delay(PollInterval);
        }
    }

    public IEnumerable<ListBoxItem> RunItems() => Find<ListBoxItem>(Main);

    public static IEnumerable<T> Find<T>(Visual root)
        where T : Visual => root.GetVisualDescendants().OfType<T>();

    /// <summary>找看得到、名稱（報讀名稱或內容文字）符合的按鈕。</summary>
    public static Button ButtonNamed(Visual root, string name) => Find<Button>(root).First(button =>
        button.IsEffectivelyVisible
        && (Avalonia.Automation.AutomationProperties.GetName(button) == name || (button.Content as string) == name
            || button.GetVisualDescendants().OfType<TextBlock>().Any(text => text.Text == name)));

    /// <summary>在控制項的中央按一下滑鼠（真的經過命中測試：被蓋住或停用時按不到）。</summary>
    public static void Click(Control control, MouseButton button = MouseButton.Left)
    {
        Dispatcher.UIThread.RunJobs();
        control.BringIntoView();
        Dispatcher.UIThread.RunJobs();
        var top = TopLevel.GetTopLevel(control)!;
        var center = control.TranslatePoint(new Point(control.Bounds.Width / 2, control.Bounds.Height / 2), top)!.Value;
        top.MouseMove(center);
        top.MouseDown(center, button);
        top.MouseUp(center, button);
        Dispatcher.UIThread.RunJobs();
    }

    public static void Press(TopLevel top, Key key, RawInputModifiers modifiers = RawInputModifiers.None)
    {
        top.KeyPress(key, modifiers, PhysicalKey.None, null);

        // 按下去就關閉的視窗收不到放開。
        if (top.IsVisible)
        {
            top.KeyRelease(key, modifiers, PhysicalKey.None, null);
        }

        Dispatcher.UIThread.RunJobs();
    }

    /// <summary>打開某一列的 ⋯ 選單，回傳看得到的選單項目。</summary>
    public IReadOnlyList<MenuItem> OpenRunMenu(string title)
    {
        var item = RunItems().Single(row => row.DataContext is App.ViewModels.RunRowViewModel run && run.Title == title);
        Click(ButtonNamed(item, Loc.Texts.MainMoreActions));
        var menu = (ContextMenu)Main.Resources["RunMenu"]!;
        Assert.True(menu.IsOpen);
        return menu.Items.OfType<MenuItem>().Where(entry => entry.IsVisible).ToList();
    }

    /// <summary>點選單列圖示選單裡的項目（系統選單沒有畫面可點，直接觸發它的點選事件）。</summary>
    public void ClickMenuBar(string header)
    {
        var item = Shell.MenuBar.Menu.Items.OfType<NativeMenuItem>().Single(entry => entry.Header == header && entry.IsVisible);
        Assert.True(item.IsEnabled);
        typeof(NativeMenuItem).GetMethods(BindingFlags.Instance | BindingFlags.NonPublic | BindingFlags.Public)
            .Single(method => method.Name.EndsWith("RaiseClicked", StringComparison.Ordinal) && method.GetParameters().Length == 0)
            .Invoke(item, null);
        Dispatcher.UIThread.RunJobs();
    }

    public IReadOnlyList<string> MenuBarHeaders() =>
        Shell.MenuBar.Menu.Items.OfType<NativeMenuItem>().Where(item => item is not NativeMenuItemSeparator && item.IsVisible)
            .Select(item => item.Header ?? string.Empty).ToList();

    /// <summary>目前開著、不是主視窗與提示的視窗。</summary>
    public async Task<T> WaitForWindowAsync<T>()
        where T : Window
    {
        T? found = null;
        await WaitUntilAsync(() => (found = Main.OwnedWindows.OfType<T>().FirstOrDefault(window => window.IsVisible)) is not null, typeof(T).Name);
        return found!;
    }

    /// <summary>畫面真的畫得出來；需要留圖時（<c>IIGY_SCREENSHOTS</c>）存成 PNG。</summary>
    public static void Capture(TopLevel window, string name)
    {
        Dispatcher.UIThread.RunJobs();
        using var frame = window.CaptureRenderedFrame();
        Assert.NotNull(frame);
        if (Environment.GetEnvironmentVariable(ScreenshotVariable) is { Length: > 0 } directory)
        {
            Directory.CreateDirectory(directory);
            using var file = File.Create(Path.Combine(directory, name + ".png"));
            frame.Save(file, new PngBitmapEncoderOptions());
        }
    }

    public void Dispose()
    {
        Stop();
        Loc.Instance.Apply(AppLanguage.TraditionalChinese);
        _workspace.Dispose();
    }

    private void Stop()
    {
        if (Shell is not null)
        {
            Shell.Stop();
            Main.Close();
            Dispatcher.UIThread.RunJobs();
        }
    }
}

/// <summary>記憶體裡的鑰匙圈。</summary>
internal sealed class FakeCredentials : ICredentialStore
{
    public Dictionary<string, string> Items { get; } = [];

    public Exception? Failure { get; set; }

    public string? Read(string target) => Failure is null ? Items.GetValueOrDefault(target) : throw Failure;

    public void Write(string target, string secret) => Items[target] = Failure is null ? secret : throw Failure;

    public void Delete(string target) => _ = Failure is null ? Items.Remove(target) : throw Failure;
}

/// <summary>假的 gh：預設已登入。</summary>
internal sealed class FakeGh : IProcessRunner
{
    public bool Installed { get; set; } = true;

    public Task<ProcessResult> RunAsync(
        string fileName, IReadOnlyList<string> arguments, IReadOnlyCollection<string> removeEnvironmentVariables, TimeSpan timeout, CancellationToken ct) =>
        Task.FromResult(Installed
            ? new ProcessResult(Started: true, ExitCode: 0, Fixture.FakeToken + "\n", TimedOut: false)
            : new ProcessResult(Started: false, ExitCode: 0, string.Empty, TimedOut: false));
}
