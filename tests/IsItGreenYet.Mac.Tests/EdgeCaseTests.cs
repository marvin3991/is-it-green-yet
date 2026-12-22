using System.ComponentModel;
using System.Globalization;
using System.Net;
using System.Text.Json.Nodes;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Headless.XUnit;
using Avalonia.Input;
using Avalonia.Threading;
using Avalonia.VisualTree;
using IsItGreenYet.App.Localization;
using IsItGreenYet.App.ViewModels;
using IsItGreenYet.Core;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Notifications;
using IsItGreenYet.Core.Tests.Engine;
using IsItGreenYet.Mac.Controls;
using IsItGreenYet.Mac.Views;

namespace IsItGreenYet.Mac.Tests;

/// <summary>邊界與例外：空值、極長的內容、大量資料、寫不進去、連不上，以及操作到一半時情況改變。環境同 <see cref="EndToEndTests"/>。</summary>
public class EdgeCaseTests
{
    private const string RunsPath = "/repos/octo-org/sample-app/actions/runs?per_page=30";

    private static TestShell WithRuns(params JsonObject[] runs)
    {
        var test = new TestShell();
        test.Repo.Runs.AddRange(runs);
        return test;
    }

    private static JsonObject Failed(long id, int minutesAgo, string title = "Fix login flow", string branch = "main") =>
        FakeData.Run(id, (int)id, "completed", "failure", TestShell.Now.AddMinutes(-minutesAgo), TestShell.Now.AddMinutes(1 - minutesAgo), title: title, branch: branch);

    [AvaloniaFact]
    public async Task 缺值與極長的內容在最小寬度也不破版()
    {
        var longText = string.Concat(Enumerable.Repeat("超長的標題 with-no-break-", 40));
        // 這幾個欄位 GitHub 可能不給；其他必要欄位缺了，Core 會整筆略過。
        var empty = Failed(1, 5, title: string.Empty);
        foreach (var field in new[] { "head_branch", "actor", "triggering_actor", "name", "run_started_at" })
        {
            empty[field] = null;
        }

        var unknown = FakeData.Run(3, 3, "a_new_status", null, TestShell.Now.AddMinutes(-1), title: "👩‍💻 emoji\n第二行", attempt: 3);
        using var test = WithRuns(empty, Failed(2, 4, longText, "feature/" + new string('x', 300)), unknown);
        test.Start(settings => settings.Window.Width = Tuning.WindowMinWidth);
        await test.WaitForRowsAsync(3);

        Assert.Equal(Tuning.WindowMinWidth, test.Main.ClientSize.Width);
        TestShell.Capture(test.Main, "edge-narrow");
        foreach (var item in test.RunItems())
        {
            // 每一列的 ⋯ 都還在視窗裡、按得到，第二行的文字沒有蓋到右邊的欄位。
            var more = TestShell.ButtonNamed(item, Loc.Texts.MainMoreActions);
            Assert.True(more.TranslatePoint(new Point(more.Bounds.Width, 0), test.Main)!.Value.X <= test.Main.ClientSize.Width);
            var line = TestShell.Find<MetaLinePanel>(item).Single();
            Assert.All(line.Children, child => Assert.True(child.Bounds.Right <= line.Bounds.Width + 0.5, $"{child.Bounds} 超出 {line.Bounds}"));
        }

        // 只有沒見過的 status 會記一次。
        Assert.DoesNotContain("Exception", test.ErrorLog, StringComparison.Ordinal);
    }

    [AvaloniaFact]
    public async Task 沒有任何執行紀錄時說明原因並提供repo管理()
    {
        using var test = WithRuns();
        test.Start();
        await test.WaitUntilAsync(() => test.Main.ViewModel.EmptyState == EmptyStateKind.NoData, "沒有資料");

        TestShell.Click(TestShell.ButtonNamed(test.Main.FindControl<StackPanel>("EmptyState")!, Loc.Texts.CommonOpenRepoManager));
        await test.WaitForWindowAsync<RepoManagerWindow>();
    }

    [AvaloniaFact]
    public async Task 額度用完時全部暫停並顯示恢復時間()
    {
        using var test = WithRuns(Failed(1, 5));
        test.GitHub.Override(RunsPath, _ => test.GitHub.Error(
            HttpStatusCode.Forbidden,
            "API rate limit exceeded",
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", test.GitHub.ResetEpoch(TimeSpan.FromMinutes(20)).ToString(CultureInfo.InvariantCulture))));
        test.Start();
        await test.WaitUntilAsync(() => test.Main.ViewModel.HasBanner && test.Shell.MenuBar.ShowsBadge, "限流的橫幅與角標");

        // 選單列也說得出原因。
        Assert.Contains("限流", test.MenuBarHeaders()[1], StringComparison.Ordinal);
        var sent = test.GitHub.ApiRequests.Count;
        test.Main.RefreshNow();
        await Task.Delay(TimeSpan.FromMilliseconds(300), TestContext.Current.CancellationToken);
        Assert.Equal(sent, test.GitHub.ApiRequests.Count);
    }

    [AvaloniaFact]
    public async Task 鑰匙圈拒絕寫入時說明原因_認證方式不變()
    {
        using var test = WithRuns(Failed(1, 5));
        test.Start();
        await test.WaitForRowsAsync(1);
        var settings = await OpenSettingsAsync(test);
        TestShell.Click(settings.FindControl<RadioButton>("PatRadio")!);
        test.Credentials.Failure = new Win32Exception(-25308, "User interaction is not allowed.");

        settings.FindControl<TextBox>("PatBox")!.Focus();
        settings.KeyTextInput("github_pat_VALID");
        TestShell.Click(settings.FindControl<Button>("SaveButton")!);
        var error = settings.FindControl<TextBlock>("ErrorText")!;
        await test.WaitUntilAsync(() => error.IsVisible, "鑰匙圈的錯誤");

        Assert.Contains("鑰匙圈", error.Text, StringComparison.Ordinal);
        Assert.Contains("-25308", error.Text, StringComparison.Ordinal);
        Assert.Equal(AuthMode.GhCli, test.SavedSettings.AuthMode);
        Assert.DoesNotContain("github_pat_VALID", test.ErrorLog, StringComparison.Ordinal);
    }

    [AvaloniaTheory]
    [InlineData("abc")]
    [InlineData("")]
    [InlineData("0")]
    [InlineData("99999999999999999999")]
    public async Task 秒數不合理時不存_改成全形數字可以存(string input)
    {
        using var test = WithRuns(Failed(1, 5));
        test.Start();
        await test.WaitForRowsAsync(1);
        var settings = await OpenSettingsAsync(test);
        var box = settings.FindControl<TextBox>("FailureSecondsBox")!;

        box.Text = input;
        TestShell.Click(settings.FindControl<Button>("SaveButton")!);
        Assert.True(settings.IsVisible);
        Assert.True(settings.FindControl<TextBlock>("ErrorText")!.IsVisible);

        box.Text = "３０";
        TestShell.Click(settings.FindControl<Button>("SaveButton")!);
        await test.WaitUntilAsync(() => !settings.IsVisible, "設定頁關閉");
        Assert.Equal(30, test.SavedSettings.FailureToastSeconds);
    }

    [AvaloniaFact]
    public async Task 設定檔寫不進去時視窗留著_設定維持原狀()
    {
        using var test = WithRuns(Failed(1, 5));
        test.Start();
        await test.WaitForRowsAsync(1);
        var settings = await OpenSettingsAsync(test);

        // SettingsService 先寫暫存檔再換上去；同名的資料夾讓它寫不進去。
        Directory.CreateDirectory(test.SettingsPath + ".tmp");
        TestShell.Click(settings.FindControl<CheckBox>("IncludeForksBox")!);
        TestShell.Click(settings.FindControl<Button>("SaveButton")!);

        Assert.True(settings.IsVisible);
        Assert.True(settings.FindControl<TextBlock>("ErrorText")!.IsVisible);
        Assert.False(test.Shell.Host.Settings.IncludeForks);
        Assert.False(test.SavedSettings.IncludeForks);
    }

    [AvaloniaFact]
    public void 快取資料庫開不起來時丟出可以顯示的原因()
    {
        using var test = WithRuns();
        Directory.CreateDirectory(test.DatabasePath);

        var error = Assert.Throws<ShellStartException>(() => test.Start());

        Assert.Contains(test.DatabasePath, error.Message, StringComparison.Ordinal);
        Assert.NotEmpty(test.ErrorLog);
    }

    [AvaloniaFact]
    public async Task 多筆同時失敗合併成一則_滑鼠停留時不會消失_點空白處開主視窗()
    {
        using var test = WithRuns();
        for (var index = 1; index <= 8; index++)
        {
            test.Repo.Workflows.Add(FakeData.Workflow(index, "W" + index, $".github/workflows/{index}.yml"));
            test.Repo.Runs.Add(FakeData.Run(index, index, "in_progress", null, TestShell.Now.AddMinutes(-index), workflowId: index, name: "W" + index));
        }

        test.Start(settings => settings.FailureToastSeconds = Tuning.FailureToastMinSeconds);
        await test.WaitForRowsAsync(8);
        test.Main.Close();
        test.Repo.Runs.ForEach(run => FakeData.Complete(run, "failure", TestShell.Now.AddSeconds(2)));
        test.ClickMenuBar(Loc.Texts.TrayRefresh);
        var toast = test.Shell.Toast;
        await test.WaitUntilAsync(() => toast.IsVisible, "彙總的提示");
        TestShell.Capture(toast, "edge-toast-summary");
        Assert.Equal(Tuning.SummaryToastMaxLines, toast.FindControl<ItemsControl>("LineList")!.ItemCount);
        Assert.Contains("3", toast.FindControl<TextBlock>("MoreText")!.Text, StringComparison.Ordinal);

        toast.MouseMove(new Point(30, 30));
        await Task.Delay(TimeSpan.FromSeconds(Tuning.FailureToastMinSeconds + 0.5), TestContext.Current.CancellationToken);
        Assert.True(toast.IsVisible);

        TestShell.Click(toast.FindControl<TextBlock>("MoreText")!);
        Assert.False(toast.IsVisible);
        Assert.True(test.Main.IsVisible);
        Assert.Empty(test.Opened);
    }

    [AvaloniaFact]
    public async Task 提示時間到自己消失_之後還能再顯示()
    {
        using var test = WithRuns(FakeData.Run(1, 1, "in_progress", null, TestShell.Now.AddMinutes(-2)));
        test.Start(settings => settings.SuccessToastSeconds = Tuning.SuccessToastMinSeconds);
        await test.WaitForRowsAsync(1);

        foreach (var attempt in new[] { 1, 2 })
        {
            var run = test.Repo.Runs[0];
            run["run_attempt"] = attempt;
            FakeData.Complete(run, "success", TestShell.Now.AddSeconds(2));
            test.ClickMenuBar(Loc.Texts.TrayRefresh);
            await test.WaitUntilAsync(() => test.Shell.Toast.IsVisible, $"第 {attempt} 次的提示");
            await test.WaitUntilAsync(() => !test.Shell.Toast.IsVisible, $"第 {attempt} 次的提示消失");
        }
    }

    [AvaloniaFact]
    public async Task 三百列時只建立看得到的列()
    {
        // 每個 repo 啟動時要 3 個請求；再多就會碰到每分鐘 60 個的節流。
        const int Repos = 10;
        using var test = new TestShell();
        test.Repo.Listed = false;
        for (var repo = 1; repo <= Repos; repo++)
        {
            var name = "octo-org/repo-" + repo;
            var world = test.GitHub.AddRepo(FakeData.Repo(5000 + repo, name, TestShell.Now.AddMinutes(-repo)));
            for (var run = 1; run <= Tuning.RunsPageSize; run++)
            {
                world.Runs.Add(FakeData.Run((repo * 100) + run, run, "completed", "success", TestShell.Now.AddMinutes(-run), headRepoId: 5000 + repo, repo: name));
            }
        }

        test.Start();
        await test.WaitUntilAsync(() => test.Main.ViewModel.Rows.Count == Repos * Tuning.RunsPageSize, "全部的列");

        Assert.InRange(test.RunItems().Count(), 1, 40);
    }

    [AvaloniaFact]
    public async Task 選單開著時清單重排_動作仍作用在原本那一筆()
    {
        using var test = WithRuns(Failed(1, 10, "舊的"), Failed(2, 20, "更舊的"));
        test.Start();
        await test.WaitForRowsAsync(2);
        var items = test.OpenRunMenu("舊的");

        test.Repo.Runs.Insert(0, Failed(3, 1, "新的"));
        var before = test.GitHub.Count(RunsPath);
        test.Main.RefreshNow();
        await test.WaitUntilAsync(() => test.GitHub.Count(RunsPath) > before && test.Shell.MenuBar.Menu is not null, "刷新完成");
        TestShell.Click(items.Single(item => (string?)item.Header == Loc.Texts.MenuOpenRun));

        Assert.Equal(["https://github.com/octo-org/sample-app/actions/runs/1"], test.Opened);
        await test.WaitForRowsAsync(3);
    }

    [AvaloniaFact]
    public async Task 請求進行中與對話框開著時結束程式_不會卡住也沒有錯誤()
    {
        using var release = new ManualResetEventSlim();
        using var test = WithRuns(Failed(1, 5));
        test.Start();
        await test.WaitForRowsAsync(1);
        var settings = await OpenSettingsAsync(test);
        test.GitHub.OnRequest = _ => release.Wait(TimeSpan.FromSeconds(2));
        TestShell.Click(settings.FindControl<Button>("CheckConnectionButton")!);
        test.Main.RefreshNow();

        var started = TimeProvider.System.GetTimestamp();
        test.Shell.Stop();

        Assert.True(TimeProvider.System.GetElapsedTime(started) < TimeSpan.FromSeconds(6));
        release.Set();
        Assert.Empty(test.ErrorLog);
    }

    [AvaloniaFact]
    public async Task 確認對話框開著時別人已經重跑_不送出()
    {
        using var test = WithRuns(Failed(1, 5));
        test.Start(settings => settings.AllowWriteActions = true);
        await test.WaitForRowsAsync(1);
        await test.WaitUntilAsync(() => test.Main.ViewModel.Rows[0].CanRerunAll, "可以重跑");
        TestShell.Click(test.OpenRunMenu("Fix login flow").Single(item => (string?)item.Header == Loc.Texts.MenuRerunAll));
        var dialog = await test.WaitForWindowAsync<MessageDialog>();

        test.Repo.Runs[0]["run_attempt"] = 2;
        test.Main.RefreshNow();
        await test.WaitUntilAsync(() => test.Main.ViewModel.Rows[0].RunAttempt == 2, "新的嘗試");
        TestShell.Click(dialog.FindControl<Button>("ConfirmButton")!);
        await test.WaitUntilAsync(
            () => test.Main.FindControl<TextBlock>("SnackbarText")!.Text?.Contains("新的嘗試", StringComparison.Ordinal) == true, "沒有送出的說明");

        Assert.Empty(test.GitHub.Posts);
    }

    [AvaloniaFact]
    public async Task 提示在滑鼠底下關掉之後_下一則照常倒數()
    {
        using var test = WithRuns();
        test.Start();
        var toast = test.Shell.Toast;
        toast.Present(ShortToast("第一則"));
        TestShell.Click(toast.FindControl<Button>("CloseButton")!);
        Assert.False(toast.IsVisible);

        // 之後滑鼠移開了，但隱藏的視窗收不到離開的事件；顯示中又換上新內容時要重新倒數。
        toast.IsMouseInside = () => false;
        toast.Present(ShortToast("第二則"));
        toast.Present(ShortToast("第二則的更新"));
        await test.WaitUntilAsync(() => !toast.IsVisible, "提示自己消失");
    }

    [AvaloniaFact]
    public void 在提示上按右鍵沒有動作()
    {
        using var test = WithRuns();
        test.Start();
        var toast = test.Shell.Toast;
        toast.Present(ShortToast("失敗", new Uri("https://github.com/octo-org/sample-app/actions/runs/1")));

        TestShell.Click(toast.FindControl<TextBlock>("TitleText")!, MouseButton.Right);
        TestShell.Click(toast.FindControl<Button>("CloseButton")!, MouseButton.Right);

        Assert.Empty(test.Opened);
        Assert.True(toast.IsVisible);
    }

    [AvaloniaFact]
    public void 主視窗收起來時_錯誤對話框出現在Dock()
    {
        using var test = WithRuns();
        MessageDialog? dialog = null;
        using var opened = Window.WindowOpenedEvent.AddClassHandler<MessageDialog>((window, _) => dialog = window);
        test.Start();
        test.Main.Close();
        Assert.False(test.DockChanges[^1]);

        _ = test.Shell.ShowErrorAsync("GitHub 拒絕了這個要求");
        Assert.NotNull(dialog);
        Assert.True(test.DockChanges[^1]);

        dialog.Close();
        Assert.False(test.DockChanges[^1]);
    }

    [AvaloniaFact]
    public async Task 未預期的錯誤連續發生時只開一個對話框_其他錯誤照樣顯示()
    {
        using var test = WithRuns();
        test.Start();
        foreach (var message in new[] { "未預期 1", "未預期 2", "未預期 3" })
        {
            _ = test.Shell.ShowUnexpectedErrorAsync(message);
        }

        _ = test.Shell.ShowErrorAsync("寫入被拒");
        foreach (var expected in new[] { "未預期 1", "寫入被拒" })
        {
            await CloseErrorAsync(test, expected);
        }

        await Task.Delay(TimeSpan.FromMilliseconds(100), TestContext.Current.CancellationToken);
        Assert.Empty(test.Main.OwnedWindows);

        // 關掉之後再發生的會再顯示。
        _ = test.Shell.ShowUnexpectedErrorAsync("未預期 4");
        await CloseErrorAsync(test, "未預期 4");
    }

    [AvaloniaFact]
    public async Task 設定頁開著時叫回主視窗_最前面的還是設定頁()
    {
        using var test = WithRuns();
        test.Start();
        var settings = await OpenSettingsAsync(test);
        var activated = new List<Window>();
        test.Main.Activated += (_, _) => activated.Add(test.Main);
        settings.Activated += (_, _) => activated.Add(settings);

        test.ClickMenuBar(Loc.Texts.TrayOpen);

        Assert.Same(settings, activated[^1]);
    }

    [AvaloniaFact]
    public async Task 只用鍵盤也打得開執行的選單()
    {
        using var test = WithRuns(Failed(1, 5));
        test.Start();
        await test.WaitForRowsAsync(1);
        test.RunItems().Single().Focus();

        TestShell.Press(test.Main, Key.F10, RawInputModifiers.Shift);
        var menu = (ContextMenu)test.Main.Resources["RunMenu"]!;
        Assert.True(menu.IsOpen);
        Assert.Same(test.Main.ViewModel.Rows[0], menu.DataContext);
    }

    [AvaloniaFact]
    public async Task 驗證PAT時移到取消_失敗後焦點不會被搶回來()
    {
        using var test = WithRuns();
        test.Start();
        var settings = await OpenSettingsAsync(test);
        var cancel = settings.FindControl<Button>("CancelButton")!;
        TestShell.Click(settings.FindControl<RadioButton>("PatRadio")!);
        test.GitHub.Override("/user", _ =>
        {
            Dispatcher.UIThread.Invoke(() => cancel.Focus(NavigationMethod.Tab));
            return test.GitHub.Error(HttpStatusCode.Unauthorized, "Bad credentials");
        });

        settings.FindControl<TextBox>("PatBox")!.Focus();
        settings.KeyTextInput("github_pat_REJECTED");
        TestShell.Press(settings, Key.Enter);
        await test.WaitUntilAsync(() => settings.FindControl<TextBlock>("ErrorText")!.IsVisible, "401 的錯誤");
        await Task.Delay(TimeSpan.FromMilliseconds(100), TestContext.Current.CancellationToken);
        Assert.Same(cancel, settings.FocusManager!.GetFocusedElement());

        TestShell.Press(settings, Key.Enter);
        Assert.False(settings.IsVisible);
    }

    private static ToastContent ShortToast(string title, Uri? url = null) =>
        new(title, [], null, ToastTone.Success, TimeSpan.FromSeconds(Tuning.SuccessToastMinSeconds), url);

    private static async Task CloseErrorAsync(TestShell test, string expected)
    {
        var dialog = await test.WaitForWindowAsync<MessageDialog>();
        Assert.Equal(expected, dialog.FindControl<SelectableTextBlock>("MessageText")!.Text);
        dialog.Close();
    }

    private static async Task<SettingsWindow> OpenSettingsAsync(TestShell test)
    {
        TestShell.Click(test.Main.FindControl<Button>("SettingsButton")!);
        return await test.WaitForWindowAsync<SettingsWindow>();
    }
}
