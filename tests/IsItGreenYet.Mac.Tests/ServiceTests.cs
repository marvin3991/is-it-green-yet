using System.ComponentModel;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.Tests.TestSupport;
using IsItGreenYet.Mac.Services;

namespace IsItGreenYet.Mac.Tests;

/// <summary>用真的登入鑰匙圈，服務名稱每次不同、測完刪掉，不會碰到 App 存的 PAT。</summary>
public sealed class KeychainCredentialStoreTests : IDisposable
{
    private readonly KeychainCredentialStore _store = new();
    private readonly string _target = "IsItGreenYet.Tests:" + Guid.NewGuid().ToString("N");

    public void Dispose() => _store.Delete(_target);

    [Fact]
    public void 沒存過時回null_刪除不存在的不算失敗()
    {
        Assert.Null(_store.Read(_target));
        _store.Delete(_target);
    }

    [Fact]
    public void 存入_覆寫_刪除()
    {
        _store.Write(_target, "first");
        Assert.Equal("first", _store.Read(_target));

        _store.Write(_target, "第二把-token");
        Assert.Equal("第二把-token", _store.Read(_target));

        _store.Delete(_target);
        Assert.Null(_store.Read(_target));
    }

    [Fact]
    public void 空的內容不存() => Assert.ThrowsAny<ArgumentException>(() => _store.Write(_target, string.Empty));
}

public class GhLocatingProcessRunnerTests
{
    [Theory]
    [InlineData("/usr/bin:/bin", "/opt/homebrew/bin/gh")]           // 從 Finder 啟動：PATH 沒有 Homebrew
    [InlineData(null, "/opt/homebrew/bin/gh")]
    [InlineData("/custom/bin:/opt/homebrew/bin", "/custom/bin/gh")] // 從終端機啟動：照使用者的順序
    [InlineData("relative:/usr/bin", "/opt/homebrew/bin/gh")]       // 相對路徑不採用
    public async Task 找到gh的完整路徑(string? path, string expected)
    {
        var inner = new RecordingRunner();
        string[] installed = ["/custom/bin/gh", "relative/gh", "/opt/homebrew/bin/gh", "/usr/local/bin/gh"];
        var runner = new GhLocatingProcessRunner(inner, () => path, ["/opt/homebrew/bin", "/usr/local/bin"], installed.Contains);

        await runner.RunAsync("gh", ["auth", "token"], [], TimeSpan.FromSeconds(1), TestContext.Current.CancellationToken);

        Assert.Equal(expected, inner.FileName);
    }

    [Fact]
    public void 都找不到時維持原本的檔名() =>
        Assert.Equal("gh", new GhLocatingProcessRunner(new RecordingRunner(), () => "/usr/bin", ["/opt/homebrew/bin"], _ => false).Locate("gh"));

    private sealed class RecordingRunner : IProcessRunner
    {
        public string? FileName { get; private set; }

        public Task<ProcessResult> RunAsync(
            string fileName, IReadOnlyList<string> arguments, IReadOnlyCollection<string> removeEnvironmentVariables, TimeSpan timeout, CancellationToken ct)
        {
            FileName = fileName;
            return Task.FromResult(new ProcessResult(true, 0, string.Empty, false));
        }
    }
}

public sealed class LoginItemManagerTests : IDisposable
{
    private readonly TempWorkspace _workspace = new();
    private string? _executable;

    public LoginItemManagerTests()
    {
        // 路徑含空白與 XML 的特殊字元。
        _executable = _workspace.PathTo("A & B <app>");
        File.WriteAllText(_executable, string.Empty);
    }

    private LoginItemManager Manager => new(_workspace.PathTo("LaunchAgents"), () => _executable);

    public void Dispose() => _workspace.Dispose();

    [Fact]
    public void 啟用後launchd讀得懂_停用後刪除()
    {
        Assert.False(Manager.IsEnabled());
        Manager.SetEnabled(false);
        Manager.SetEnabled(true);

        Assert.True(Manager.IsEnabled());
        Assert.False(Manager.NeedsRewrite());
        Assert.Equal(_executable, Run("/usr/bin/plutil", "-extract", "ProgramArguments.0", "raw", Manager.PlistPath).Trim());
        Assert.Equal(LoginItemManager.BackgroundArgument, Run("/usr/bin/plutil", "-extract", "ProgramArguments.1", "raw", Manager.PlistPath).Trim());

        Manager.SetEnabled(false);
        Assert.False(File.Exists(Manager.PlistPath));
    }

    [Fact]
    public void 程式搬走之後算沒啟用()
    {
        Manager.SetEnabled(true);
        File.Delete(_executable!);

        Assert.False(Manager.IsEnabled());
    }

    /// <summary>不能登記或只是開發時的版本：維持原本登記的，儲存其他設定才不會失敗或把登入項目改到別處。</summary>
    [Theory]
    [InlineData("/Applications/IsItGreenYet.app/Contents/MacOS/IsItGreenYet", true)]
    [InlineData("/private/var/folders/x/T/AppTranslocation/ID/d/IsItGreenYet.app/Contents/MacOS/IsItGreenYet", false)]
    [InlineData("/repo/src/IsItGreenYet.Mac/bin/Debug/net10.0/osx-arm64/IsItGreenYet", false)]
    [InlineData("", false)]
    [InlineData(null, false)]
    public void 登記的是另一份程式時_目前這份是打包好的才改寫(string? current, bool expected)
    {
        Manager.SetEnabled(true);
        _executable = current;

        Assert.True(Manager.IsEnabled());
        Assert.Equal(expected, Manager.NeedsRewrite());
    }

    [Theory]
    [InlineData("")]
    [InlineData("不是 XML")]
    [InlineData("<plist version=\"1.0\"><dict/></plist>")]
    public void 檔案看不懂時算沒啟用(string content)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(Manager.PlistPath)!);
        File.WriteAllText(Manager.PlistPath, content);

        Assert.False(Manager.IsEnabled());
    }

    [Theory]
    [InlineData(null)]
    [InlineData("/private/var/folders/x/T/AppTranslocation/ABC/d/IsItGreenYet.app/Contents/MacOS/IsItGreenYet")]
    public void 執行檔位置不固定時不啟用(string? executable)
    {
        _executable = executable;

        Assert.Throws<InvalidOperationException>(() => Manager.SetEnabled(true));
        Assert.False(File.Exists(Manager.PlistPath));
    }

    [Fact]
    public void 資料夾不能寫時丟出可以顯示的訊息()
    {
        // 同名的檔案擋住資料夾。
        File.WriteAllText(_workspace.PathTo("LaunchAgents"), string.Empty);

        Assert.Contains("登入時自動啟動", Assert.Throws<InvalidOperationException>(() => Manager.SetEnabled(true)).Message, StringComparison.Ordinal);
    }

    private static string Run(string file, params string[] arguments)
    {
        using var process = System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(file, arguments) { RedirectStandardOutput = true })!;
        var output = process.StandardOutput.ReadToEnd();
        process.WaitForExit();
        Assert.Equal(0, process.ExitCode);
        return output;
    }
}

public sealed class SingleInstanceTests : IDisposable
{
    private readonly TempWorkspace _workspace = new();

    public void Dispose() => _workspace.Dispose();

    [Fact]
    public async Task 第二份拿不到鎖_可以連續通知第一份()
    {
        using var first = SingleInstance.TryAcquire(_workspace.Root);
        Assert.NotNull(first);
        Assert.Null(SingleInstance.TryAcquire(_workspace.Root));

        using var activated = new SemaphoreSlim(0);
        first.ActivationRequested += () => activated.Release();
        var errors = new List<Exception>();
        first.StartListening((_, ex) => errors.Add(ex));

        // 一個接一個、不等待：上一個連線還在關閉時也要通知得到。
        const int Rounds = 10;
        for (var round = 0; round < Rounds; round++)
        {
            Assert.True(await SingleInstance.RequestActivationAsync(_workspace.Root));
            Assert.True(await activated.WaitAsync(TimeSpan.FromSeconds(5), TestContext.Current.CancellationToken));
        }

        Assert.Empty(errors);
    }

    [Fact]
    public async Task 監聽一直失敗時只回報一次()
    {
        // 名稱被一般檔案占住：每次建立都失敗。
        using var first = SingleInstance.Acquire(_workspace.Root);
        first.RetryDelay = TimeSpan.FromMilliseconds(10);
        var pipe = Path.Combine(Path.GetTempPath(), "CoreFxPipe_" + first.PipeName);
        Directory.CreateDirectory(pipe);
        try
        {
            var errors = 0;
            first.StartListening((_, _) => Interlocked.Increment(ref errors));
            await Task.Delay(TimeSpan.FromMilliseconds(500), TestContext.Current.CancellationToken);

            Assert.Equal(1, errors);
        }
        finally
        {
            Directory.Delete(pipe);
        }
    }

    [Fact]
    public void 不是被占用而是寫不進去時_說得出原因()
    {
        // 同名的資料夾擋住鎖檔。
        Directory.CreateDirectory(_workspace.PathTo("instance.lock"));

        Assert.ThrowsAny<Exception>(() => SingleInstance.Acquire(_workspace.Root));
    }

    [Fact]
    public void 開不起來時丟例外_不當成已開啟() =>
        Assert.Throws<InvalidOperationException>(() => MacServices.OpenWithSystem(_workspace.PathTo("missing")));

    [Fact]
    public void 第一份結束後可以重新取得()
    {
        SingleInstance.TryAcquire(_workspace.Root)!.Dispose();
        using var next = SingleInstance.TryAcquire(_workspace.Root);

        Assert.NotNull(next);
    }

    [Fact]
    public async Task 沒有人在聽時不會卡住() => Assert.False(await SingleInstance.RequestActivationAsync(_workspace.Root));
}

public sealed class SystemEventsMonitorTests : IDisposable
{
    private readonly List<EngineCommand> _posted = [];
    private readonly SystemEventsMonitor _monitor;

    public SystemEventsMonitorTests() => _monitor = new SystemEventsMonitor(_posted.Add, (context, ex) => Assert.Fail(context + ex));

    public void Dispose() => _monitor.Dispose();

    [Fact]
    public void 真的向系統訂閱與取消訂閱都不出錯()
    {
        _monitor.Start();
        _monitor.Start();
        _monitor.Dispose();
        _monitor.Dispose();
    }

    [Fact]
    public void 鎖定與解鎖()
    {
        _monitor.HandleNotification(SystemEventsMonitor.ScreenLocked);
        _monitor.HandleNotification(SystemEventsMonitor.ScreenUnlocked);
        _monitor.HandleNotification("com.example.other");
        _monitor.HandleNotification(null);

        Assert.Equal([new EngineCommand.SetLocked(true), new EngineCommand.SetLocked(false)], _posted);
    }

    [Fact]
    public void 睡眠與喚醒_只有睡眠前的兩種訊息要回覆系統()
    {
        Assert.True(_monitor.HandlePowerMessage(SystemEventsMonitor.CanSystemSleep));
        Assert.Empty(_posted);
        Assert.True(_monitor.HandlePowerMessage(SystemEventsMonitor.SystemWillSleep));
        Assert.False(_monitor.HandlePowerMessage(SystemEventsMonitor.SystemHasPoweredOn));

        Assert.Equal([new EngineCommand.Suspend(), new EngineCommand.Resume()], _posted);
    }

    [Fact]
    public void 釋放之後不再轉送()
    {
        _monitor.Dispose();
        _monitor.HandleNotification(SystemEventsMonitor.ScreenLocked);

        Assert.Empty(_posted);
    }
}

public sealed class SleepAwareTimeProviderTests
{
    [Fact]
    public async Task 單調時鐘照實際時間前進_包含開機後睡眠的時間()
    {
        // 前後各讀一次系統時鐘夾住：電腦忙的時候也不會誤判。
        var time = new SleepAwareTimeProvider();
        var system = TimeProvider.System;
        var outerStart = system.GetTimestamp();
        var started = time.GetTimestamp();
        var innerStart = system.GetTimestamp();
        await Task.Delay(TimeSpan.FromMilliseconds(200), TestContext.Current.CancellationToken);
        var inner = system.GetElapsedTime(innerStart);
        var elapsed = time.GetElapsedTime(started);
        var outer = system.GetElapsedTime(outerStart);

        Assert.InRange(elapsed, inner - TimeSpan.FromMilliseconds(1), outer + TimeSpan.FromMilliseconds(1));

        // 系統的單調時鐘不含睡眠，所以這個時鐘從開機算起不會比它少。
        Assert.True(time.GetElapsedTime(0) >= system.GetElapsedTime(0) - TimeSpan.FromSeconds(1));
    }
}
