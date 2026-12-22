using System.Net;
using System.Text.Json.Nodes;
using Avalonia;
using Avalonia.Controls;
using Avalonia.Headless;
using Avalonia.Headless.XUnit;
using Avalonia.Input;
using Avalonia.Styling;
using Avalonia.VisualTree;
using IsItGreenYet.App.Localization;
using IsItGreenYet.Core;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Tests.Engine;
using IsItGreenYet.Core.Tests.TestSupport;
using IsItGreenYet.Mac.Views;
using Path = Avalonia.Controls.Shapes.Path;

namespace IsItGreenYet.Mac.Tests;

/// <summary>使用者實際會走的流程，從模擬的滑鼠鍵盤一路到假 GitHub 收到的請求。環境見 <see cref="TestShell"/>。</summary>
public class EndToEndTests
{
    private const string FailedTitle = "Fix login flow";
    private const string RunningTitle = "Update dependencies";
    private const string PassedTitle = "Add contributor guide";
    private const long FailedRun = 9001;
    private const long RunningRun = 9002;
    private const int FilterCount = 6;

    /// <summary>一筆失敗、一筆進行中、一筆成功，分屬三個 workflow。</summary>
    private static TestShell WithThreeRuns()
    {
        var test = new TestShell();
        var now = TestShell.Now;
        test.Repo.Workflows.Add(FakeData.Workflow(2, "Lint", ".github/workflows/lint.yml"));
        test.Repo.Workflows.Add(FakeData.Workflow(3, "Docs", ".github/workflows/docs.yml"));
        test.Repo.Runs.Add(FakeData.Run(RunningRun, 57, "in_progress", null, now.AddMinutes(-2), title: RunningTitle, workflowId: 2, name: "Lint"));
        test.Repo.Runs.Add(FakeData.Run(FailedRun, 128, "completed", "failure", now.AddMinutes(-8), now.AddMinutes(-5), title: FailedTitle));
        test.Repo.Runs.Add(FakeData.Run(9003, 9, "completed", "success", now.AddMinutes(-30), now.AddMinutes(-28),
            title: PassedTitle, workflowId: 3, name: "Docs", eventName: "pull_request", branch: "docs/guide", pullRequests: [17]));
        return test;
    }

    [AvaloniaFact]
    public async Task 啟動後列出執行狀況而且選單列的數量一致()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);

        Assert.Equal([RunningTitle, FailedTitle, PassedTitle], test.Main.ViewModel.Rows.Select(row => row.Title));
        Assert.StartsWith("3 筆執行 · 1 進行中 · 1 失敗", test.Main.ViewModel.SummaryText, StringComparison.Ordinal);
        await test.WaitUntilAsync(() => test.MenuBarHeaders()[0].StartsWith("1 進行中 · 1 失敗", StringComparison.Ordinal), "選單列的數量");
        Assert.False(test.Shell.MenuBar.ShowsBadge);
        Assert.False(test.Main.ViewModel.HasBanner);
        Assert.Equal([true], test.DockChanges);
        Assert.Empty(test.ErrorLog);
        Assert.Empty(test.GitHub.Posts);

        // 圖示的顏色是繫結來的，繫結錯了不會報錯，只會整個看不見。
        var icons = TestShell.Find<Path>(test.Main).Where(path => path.IsEffectivelyVisible && path.FindAncestorOfType<Button>() is not null).ToList();
        Assert.True(icons.Count >= 3 + FilterCount + 1 + 3, $"只有 {icons.Count} 個圖示");
        Assert.All(icons, icon => Assert.NotNull(icon.StrokeThickness > 0 ? icon.Stroke : icon.Fill));

        foreach (var (variant, name) in new[] { (ThemeVariant.Dark, "dark"), (ThemeVariant.Light, "light") })
        {
            Application.Current!.RequestedThemeVariant = variant;
            TestShell.Capture(test.Main, "main-" + name);
        }

        Application.Current!.RequestedThemeVariant = ThemeVariant.Default;
    }

    [AvaloniaFact]
    public async Task 進行中的執行失敗時跳出提示_點了開啟該筆執行()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);

        // GitHub 的時間只到秒；往後加，免得捨去小數之後變成「程式啟動前就完成」而不通知。
        FakeData.Complete(test.Repo.Runs[0], "failure", TestShell.Now.AddSeconds(2));
        test.ClickMenuBar(Loc.Texts.TrayRefresh);
        await test.WaitUntilAsync(() => test.Shell.Toast.IsVisible, "失敗的提示");
        TestShell.Capture(test.Shell.Toast, "toast");

        TestShell.Click(test.Shell.Toast.FindControl<TextBlock>("TitleText")!);

        Assert.Equal([$"https://github.com/octo-org/sample-app/actions/runs/{RunningRun}"], test.Opened);
        Assert.False(test.Shell.Toast.IsVisible);
    }

    [AvaloniaFact]
    public async Task 搜尋與篩選只影響清單_Esc清空搜尋_篩選重新啟動後還在()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);

        test.Main.FocusSearch();
        test.Main.KeyTextInput("login");
        await test.WaitForRowsAsync(1);
        Assert.StartsWith("3 筆執行", test.Main.ViewModel.SummaryText, StringComparison.Ordinal);
        TestShell.Press(test.Main, Key.Escape);
        await test.WaitForRowsAsync(3);

        TestShell.Click(TestShell.ButtonNamed(test.Main, "Workflow"));
        var flyout = (Flyout)TestShell.ButtonNamed(test.Main, "Workflow").Flyout!;
        var option = TestShell.Find<CheckBox>((Visual)flyout.Content!).Single(box => box.DataContext!.ToString() == "Docs");
        TestShell.Click(option);
        flyout.Hide();
        await test.WaitForRowsAsync(1);
        Assert.Equal(["Docs"], test.SavedSettings.Filters.Workflows);

        test.Restart();
        await test.WaitForRowsAsync(1);
        TestShell.Click(test.Main.FindControl<Button>("ClearFiltersButton")!);
        await test.WaitForRowsAsync(3);
    }

    [AvaloniaFact]
    public async Task 列上的連結與選單開啟對應的網頁()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);

        var row = test.RunItems().Last();
        TestShell.Click(TestShell.ButtonNamed(row, "octo-org/sample-app"));
        TestShell.Click(TestShell.ButtonNamed(row, "Pull request #17"));
        TestShell.Click(TestShell.ButtonNamed(row, "docs/guide"));
        TestShell.Click(test.OpenRunMenu(FailedTitle).Single(item => (string?)item.Header == Loc.Texts.MenuOpenCommit));

        const string repo = "https://github.com/octo-org/sample-app";
        Assert.Equal([$"{repo}/actions", $"{repo}/pull/17", $"{repo}/tree/docs/guide", $"{repo}/commit/{FakeData.MainSha}"], test.Opened);

        test.RunItems().First().Focus();
        TestShell.Press(test.Main, Key.Enter);
        Assert.Equal($"{repo}/actions/runs/{RunningRun}", test.Opened[^1]);
    }

    [AvaloniaFact]
    public async Task 寫入預設關閉_開啟後要確認才送出()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);
        Assert.DoesNotContain(test.OpenRunMenu(FailedTitle), item => (string?)item.Header == Loc.Texts.MenuRerunFailedJobs);
        TestShell.Press(test.Main, Key.Escape);
        ((ContextMenu)test.Main.Resources["RunMenu"]!).Close();

        TestShell.Click(test.Main.FindControl<Button>("SettingsButton")!);
        var settings = await test.WaitForWindowAsync<SettingsWindow>();
        TestShell.Click(settings.FindControl<CheckBox>("AllowWriteActionsBox")!);
        TestShell.Click(settings.FindControl<Button>("SaveButton")!);
        await test.WaitUntilAsync(() => test.Main.ViewModel.Rows.Any(run => run.Title == FailedTitle && run.CanRerunFailed), "可以重跑");

        // 開啟時焦點在「不要」：按 Return 不會送出。
        await ChooseRerunAsync(test);
        var dialog = await test.WaitForWindowAsync<MessageDialog>();
        TestShell.Capture(dialog, "confirm");
        TestShell.Press(dialog, Key.Enter);
        await test.WaitUntilAsync(() => !dialog.IsVisible, "確認對話框關閉");
        Assert.False(dialog.Confirmed);
        Assert.Empty(test.GitHub.Posts);

        await ChooseRerunAsync(test);
        dialog = await test.WaitForWindowAsync<MessageDialog>();
        TestShell.Click(dialog.FindControl<Button>("ConfirmButton")!);
        await test.WaitUntilAsync(() => test.GitHub.Posts.Count > 0, "送出重跑");
        Assert.Equal([$"/repos/octo-org/sample-app/actions/runs/{FailedRun}/rerun-failed-jobs"], test.GitHub.Posts);
        await test.WaitUntilAsync(() => test.Main.FindControl<TextBlock>("SnackbarText")!.Text?.StartsWith("已送出重跑", StringComparison.Ordinal) == true, "已送出的訊息");
    }

    [AvaloniaFact]
    public async Task GitHub拒絕寫入時用錯誤對話框說明()
    {
        using var test = WithThreeRuns();
        test.GitHub.Override(
            $"/repos/octo-org/sample-app/actions/runs/{FailedRun}/rerun-failed-jobs",
            _ => test.GitHub.Error(HttpStatusCode.Conflict, "This workflow run cannot be retried"));
        test.Start(settings => settings.AllowWriteActions = true);
        await test.WaitForRowsAsync(3);
        await test.WaitUntilAsync(() => test.Main.ViewModel.Rows.Any(run => run.CanRerunFailed), "可以重跑");

        await ChooseRerunAsync(test);
        TestShell.Click((await test.WaitForWindowAsync<MessageDialog>()).FindControl<Button>("ConfirmButton")!);
        await test.WaitUntilAsync(
            () => test.Main.OwnedWindows.OfType<MessageDialog>().Any(window =>
                window.FindControl<SelectableTextBlock>("MessageText")!.Text!.Contains("cannot be retried", StringComparison.Ordinal)),
            "錯誤對話框");
    }

    [AvaloniaFact]
    public async Task 換成英文後整個介面立即更新並存檔()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);

        TestShell.Click(test.Main.FindControl<Button>("SettingsButton")!);
        var settings = await test.WaitForWindowAsync<SettingsWindow>();
        TestShell.Capture(settings, "settings");
        TestShell.Click(settings.FindControl<RadioButton>("EnglishRadio")!);
        TestShell.Click(settings.FindControl<Button>("SaveButton")!);
        await test.WaitUntilAsync(() => test.Main.ViewModel.SummaryText.StartsWith("3 runs", StringComparison.Ordinal), "英文的摘要");

        Assert.Equal(AppLanguage.English, test.SavedSettings.Language);
        Assert.Equal("Search (⌘F)", test.Main.FindControl<TextBox>("SearchBox")!.PlaceholderText);
        Assert.Contains("Quit", test.MenuBarHeaders());
        Assert.Equal(["View", "Window"], NativeMenu.GetMenu(test.Main)!.Items.OfType<NativeMenuItem>().Select(item => item.Header));
        Assert.Contains("1 failed", test.MenuBarHeaders()[0], StringComparison.Ordinal);
    }

    [AvaloniaFact]
    public async Task 貼上PAT先驗證再存進鑰匙圈_被拒絕的不會存()
    {
        const string rejected = "github_pat_REJECTED";
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);
        TestShell.Click(test.Main.FindControl<Button>("SettingsButton")!);
        var settings = await test.WaitForWindowAsync<SettingsWindow>();
        TestShell.Click(settings.FindControl<RadioButton>("PatRadio")!);
        var box = settings.FindControl<TextBox>("PatBox")!;

        test.GitHub.Override("/user", _ => test.GitHub.Error(HttpStatusCode.Unauthorized, "Bad credentials"), times: 1);
        box.Focus();
        settings.KeyTextInput(rejected);
        TestShell.Click(settings.FindControl<Button>("SaveButton")!);
        await test.WaitUntilAsync(() => settings.FindControl<TextBlock>("ErrorText")!.IsVisible, "401 的錯誤");
        Assert.Empty(test.Credentials.Items);
        Assert.True(string.IsNullOrEmpty(box.Text));

        box.Focus();
        settings.KeyTextInput(Fixture.FakeToken);
        TestShell.Click(settings.FindControl<Button>("SaveButton")!);
        await test.WaitUntilAsync(() => !settings.IsVisible, "設定頁關閉");
        Assert.Equal(Fixture.FakeToken, test.Credentials.Items[Tuning.CredentialTarget]);
        Assert.Equal(AuthMode.Pat, test.SavedSettings.AuthMode);
        Assert.DoesNotContain(rejected, test.ErrorLog, StringComparison.Ordinal);
    }

    [AvaloniaFact]
    public async Task 沒有安裝gh時顯示橫幅與角標_裝好後按重新檢查就恢復()
    {
        using var test = WithThreeRuns();
        test.Gh.Installed = false;
        test.Start();
        await test.WaitUntilAsync(() => test.Main.ViewModel.HasBanner && test.Shell.MenuBar.ShowsBadge, "未登入的橫幅與角標");
        Assert.Empty(test.GitHub.ApiRequests);
        TestShell.Capture(test.Main, "signed-out");

        test.Gh.Installed = true;
        TestShell.Click(TestShell.ButtonNamed(test.Main.FindControl<Border>("Banner")!, Loc.Texts.CommonRecheck));
        await test.WaitForRowsAsync(3);
        await test.WaitUntilAsync(() => !test.Shell.MenuBar.ShowsBadge, "角標消失");
    }

    [AvaloniaFact]
    public async Task repo管理靜音後從主清單移除_取消靜音後回來()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);

        TestShell.Click(test.Main.FindControl<Button>("RepoManagerButton")!);
        var repos = await test.WaitForWindowAsync<RepoManagerWindow>();
        TestShell.Capture(repos, "repos");
        TestShell.Click(TestShell.ButtonNamed(repos, Loc.Texts.ReposMute + " octo-org/sample-app"));
        await test.WaitUntilAsync(() => test.Main.ViewModel.Rows.Count == 0, "主清單清空");
        TestShell.Click(TestShell.ButtonNamed(repos, Loc.Texts.ReposUnmute + " octo-org/sample-app"));
        await test.WaitForRowsAsync(3);

        TestShell.Press(repos, Key.Escape);
        Assert.False(repos.IsVisible);
    }

    [AvaloniaFact]
    public async Task 關閉視窗留在選單列_再開啟時內容是最新的()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);

        test.Main.Close();
        Assert.False(test.Main.IsVisible);
        Assert.False(test.ExitRequested);

        test.Repo.Runs.RemoveAt(2);
        test.ClickMenuBar(Loc.Texts.TrayRefresh);
        await test.WaitUntilAsync(() => test.GitHub.Count(EngineRunsPath) >= 2, "收起來時照常刷新");
        test.ClickMenuBar(Loc.Texts.TrayOpen);
        await test.WaitForRowsAsync(2);
        Assert.Equal([true, false, true], test.DockChanges);
    }

    [AvaloniaFact]
    public async Task 設定成關閉就結束時_關閉視窗會要求結束()
    {
        using var test = WithThreeRuns();
        test.Start(settings => settings.MinimizeToTray = false);
        await test.WaitForRowsAsync(3);

        test.Main.Close();
        Assert.False(test.ExitRequested);

        await test.WaitUntilAsync(() => test.ExitRequested, "關閉處理完之後要求結束");
    }

    [AvaloniaFact]
    public async Task 登入時啟動只出現在選單列_選單可以暫停與恢復()
    {
        using var test = WithThreeRuns();
        test.Start(startInMenuBar: true);
        await test.WaitUntilAsync(() => test.MenuBarHeaders()[0].Contains("1 失敗", StringComparison.Ordinal), "選單列的數量");
        Assert.False(test.Main.IsVisible);
        Assert.Empty(test.DockChanges);

        test.ClickMenuBar(Loc.Texts.TrayPause);
        Assert.Equal(RefreshMode.Paused, test.SavedSettings.RefreshMode);
        Assert.Contains(Loc.Texts.TrayResume, test.MenuBarHeaders());

        test.Restart(startInMenuBar: true);
        test.ClickMenuBar(Loc.Texts.TrayResume);
        Assert.Equal(RefreshMode.Auto, test.SavedSettings.RefreshMode);
    }

    [AvaloniaFact]
    public async Task 登入時自動啟動的勾選寫出LaunchAgent_取消後移除()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);

        foreach (var expected in new[] { true, false })
        {
            TestShell.Click(test.Main.FindControl<Button>("SettingsButton")!);
            var settings = await test.WaitForWindowAsync<SettingsWindow>();
            TestShell.Click(settings.FindControl<CheckBox>("RunAtStartupBox")!);
            TestShell.Click(settings.FindControl<Button>("SaveButton")!);
            await test.WaitUntilAsync(() => !settings.IsVisible, "設定頁關閉");
            Assert.Equal(expected, File.Exists(test.LoginItems.PlistPath));
        }
    }

    [AvaloniaFact]
    public async Task 離線時保留清單並標示_恢復後自動更新()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);

        test.GitHub.NetworkDown = true;
        await test.WaitUntilAsync(
            () =>
            {
                test.Main.RefreshNow();
                return test.Main.ViewModel.BannerShowRetry;
            },
            "離線的橫幅");
        Assert.Equal(3, test.Main.ViewModel.Rows.Count);

        test.GitHub.NetworkDown = false;
        TestShell.Click(TestShell.ButtonNamed(test.Main.FindControl<Border>("Banner")!, Loc.Texts.CommonRetryNow));
        await test.WaitUntilAsync(() => !test.Main.ViewModel.HasBanner, "橫幅消失");
    }

    [AvaloniaFact]
    public async Task 快取資料庫損毀時重建並提示()
    {
        using var test = WithThreeRuns();
        File.WriteAllText(test.DatabasePath, "這不是 SQLite 資料庫，內容長度要超過檔頭才會被當成損毀。".PadRight(4096, 'x'));
        test.Start();
        await test.WaitForRowsAsync(3);

        Assert.True(test.Main.ViewModel.BannerShowOpenRepoManager);
        TestShell.Click(TestShell.ButtonNamed(test.Main.FindControl<Border>("Banner")!, Loc.Texts.CommonClose));
        Assert.False(test.Main.ViewModel.HasBanner);
    }

    [AvaloniaFact]
    public async Task 重複開啟設定只會有一個視窗_授權聲明包含兩份內容()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);
        test.ClickMenuBar(Loc.Texts.CommonSettings);
        var settings = await test.WaitForWindowAsync<SettingsWindow>();
        test.ClickMenuBar(Loc.Texts.CommonSettings);
        Assert.Single(test.Main.OwnedWindows.OfType<SettingsWindow>());

        TestShell.Click(settings.FindControl<Button>("NoticesLink")!);
        MessageDialog? notices = null;
        await test.WaitUntilAsync(() => (notices = settings.OwnedWindows.OfType<MessageDialog>().FirstOrDefault()) is not null, "授權聲明");
        Assert.NotNull(notices);
        var text = notices.FindControl<SelectableTextBlock>("MessageText")!.Text!;
        Assert.Contains("AvaloniaUI", text, StringComparison.Ordinal);
        Assert.Contains("SQLitePCLRaw", text, StringComparison.Ordinal);
        TestShell.Press(notices, Key.Escape);
        Assert.False(notices.IsVisible);
    }

    [AvaloniaFact]
    public async Task 主視窗縮到Dock時_設定是獨立視窗_叫回來時維持最大化()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);
        test.Main.WindowState = WindowState.Maximized;
        test.Main.WindowState = WindowState.Minimized;

        // 附在縮小的視窗上會一起看不到。
        var dialog = MessageDialog.Error("x");
        var closed = Dialogs.ShowAsync(dialog, test.Main);
        Assert.True(dialog.IsVisible);
        Assert.Empty(test.Main.OwnedWindows);
        dialog.Close();
        await closed;

        test.ClickMenuBar(Loc.Texts.TrayOpen);
        Assert.Equal(WindowState.Maximized, test.Main.WindowState);

        test.Main.WindowState = WindowState.Minimized;
        test.Restart();
        Assert.True(test.SavedSettings.Window.Maximized);
        Assert.Equal(WindowState.Maximized, test.Main.WindowState);
    }

    [AvaloniaFact]
    public async Task 錯誤對話框開著時又有錯誤_關掉後接著顯示()
    {
        using var test = WithThreeRuns();
        test.Start();
        await test.WaitForRowsAsync(3);

        var shown = Task.WhenAll(test.Shell.ShowErrorAsync("第一個"), test.Shell.ShowErrorAsync("第二個"));
        foreach (var expected in new[] { "第一個", "第二個" })
        {
            var dialog = await test.WaitForWindowAsync<MessageDialog>();
            Assert.Equal(expected, dialog.FindControl<SelectableTextBlock>("MessageText")!.Text);
            dialog.Close();
        }

        await shown;
    }

    private const string EngineRunsPath = "/repos/octo-org/sample-app/actions/runs?per_page=30";

    private static async Task ChooseRerunAsync(TestShell test)
    {
        await test.WaitUntilAsync(() => !test.Main.OwnedWindows.Any(window => window.IsVisible), "其他視窗關閉");
        TestShell.Click(test.OpenRunMenu(FailedTitle).Single(item => (string?)item.Header == Loc.Texts.MenuRerunFailedJobs));
    }
}
