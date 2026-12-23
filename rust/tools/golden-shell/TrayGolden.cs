using IsItGreenYet.App.Services;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Logging;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Tracking;
using Forms = System.Windows.Forms;

namespace IsItGreenYet.Golden;

/// <summary>系統匣說明文字的截短（兩種語言）：長度剛好在上限附近、代理對、分隔在截斷處、空白。</summary>
internal sealed class TrayTooltipGolden : IGolden
{
    private static readonly AppLanguage[] Languages = [AppLanguage.TraditionalChinese, AppLanguage.English];

    private static readonly DateTimeOffset?[] Times = [null, new(2026, 10, 24, 9, 5, 59, TimeSpan.FromHours(8))];

    private static readonly (int Pending, int Failing)[] Counts = [(0, 0), (2, 1), (12345, 678), (int.MaxValue, int.MaxValue)];

    /// <summary>重複之後切成各種長度；每一種都有不同的東西會落在截斷處。</summary>
    private static readonly string[] Patterns =
        ["x", "離線 · ", "a · b", "😀", "x😀", "e\u0301", " ", "·", "中文\u3000", "👩‍💻 ", "\u00a0x", "Offline · 2 repos can't be updated · "];

    private static readonly string?[] Special =
        [null, "", " ", "\u3000", "\u200b", "離線", "  離線  ", "\t離線\n", "第一行\n第二行", " · ", "{0}", new string(' ', 200) + "x", "x" + new string(' ', 200)];

    public string Name => "tray_tooltip";

    public string Crate => "presenter";

    public IEnumerable<object> Lines()
    {
        foreach (var language in Languages)
        {
            UiText.Current = language;
            foreach (var time in Times)
            {
                foreach (var counts in Counts)
                {
                    foreach (var issue in Special)
                    {
                        yield return Line(language, counts, time, issue);
                    }
                }
            }

            foreach (var pattern in Patterns)
            {
                foreach (var length in (int[])[60, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 200])
                {
                    yield return Line(language, Counts[1], Times[1], Cut(pattern, length));
                }
            }
        }

        UiText.Current = AppLanguage.TraditionalChinese;
    }

    private static object Line(AppLanguage language, (int Pending, int Failing) counts, DateTimeOffset? time, string? issue)
    {
        var summary = new StatusSummary(OverallState.NoData, counts.Pending, counts.Failing, 0, ConnectionIssue.None);
        return new
        {
            language = language.ToString(),
            pending = counts.Pending,
            failing = counts.Failing,
            minute = time is not null,
            issue,
            text = TrayIconController.FitTooltip(summary, time, issue),
        };
    }

    /// <summary>剛好這麼多個 UTF-16 字元；切到代理對中間時少一個（Rust 的字串放不下半個）。</summary>
    private static string Cut(string pattern, int length)
    {
        var text = string.Concat(Enumerable.Repeat(pattern, length))[..length];
        return char.IsHighSurrogate(text[^1]) ? text[..^1] : text;
    }
}

/// <summary>一連串快照、換語言、開選單與點擊之後的系統匣：說明文字與圖示各設了幾次也要相同。</summary>
internal sealed class TrayScriptsGolden : IGolden
{
    private const int Scripts = 40;
    private const int StepsPerScript = 20;

    private static readonly string?[] Issues = [null, "離線", "需要重新登入 · GitHub 回應異常", "Offline"];

    public string Name => "tray_scripts";

    public string Crate => "presenter";

    public IEnumerable<object> Lines()
    {
        var random = new Random(1224);
        for (var script = 0; script < Scripts; script++)
        {
            yield return new { steps = Run(random).ToList() };
        }

        UiText.Current = AppLanguage.TraditionalChinese;
    }

    private static IEnumerable<object> Run(Random random)
    {
        UiText.Current = AppLanguage.TraditionalChinese;
        var time = Fake.Time = new ManualTime(new DateTimeOffset(2026, 10, 24, 2, 0, 0, TimeSpan.Zero), TimeSpan.FromHours(8));
        var dispatcher = new System.Windows.Threading.Dispatcher();
        var events = new List<string>();
        var paused = false;
        var folder = Path.Combine(Path.GetTempPath(), "iigy-golden-not-written");
        var tray = new TrayIconController(
            () => paused, _ => null, (context, _) => events.Add("error:" + context), new ErrorLog(folder, new SecretRedactor(), time), dispatcher, time);
        tray.OpenRequested += () => events.Add("Open");
        tray.RefreshRequested += () => events.Add("Refresh");
        tray.PauseToggleRequested += () => events.Add("TogglePause");
        tray.RepoManagerRequested += () => events.Add("RepoManager");
        tray.SettingsRequested += () => events.Add("Settings");
        tray.OpenFolderRequested += () => events.Add("OpenFolder");
        tray.ExitRequested += () => events.Add("Exit");
        var icon = Forms.NotifyIcon.Last!;
        yield return State("create", null, icon, events, null);

        for (var step = 0; step < StepsPerScript; step++)
        {
            var (textChanges, iconChanges) = (icon.TextChanges, icon.IconChanges);
            string[]? menu = null;
            object? value = null;
            string op;
            switch (random.Next(10))
            {
                case < 5:
                    op = "snapshot";
                    var issues = random.Chance(0.5) ? ConnectionIssue.None : random.Pick((ConnectionIssue[])[ConnectionIssue.Offline, ConnectionIssue.Unauthorized, ConnectionIssue.RateLimited | ConnectionIssue.ServerErrors]);
                    var minutes = random.Next(-1, 3);
                    var (pending, failing, line) = (random.Next(3), random.Next(2), random.Pick(Issues));
                    value = new { issues = (int)issues, minutes, pending, failing, line };
                    tray.PostSnapshot(Snapshot(new StatusSummary(OverallState.NoData, pending, failing, 0, issues), minutes < 0 ? null : time.GetUtcNow().AddMinutes(minutes), line));
                    break;
                case < 7:
                    op = "language";
                    UiText.Current = random.Chance(0.5) ? AppLanguage.English : AppLanguage.TraditionalChinese;
                    value = UiText.Current.ToString();
                    tray.RefreshLanguage();
                    break;
                case < 9:
                    op = "menu";
                    paused = random.Chance(0.5);
                    value = paused;
                    icon.ContextMenuStrip!.Open();
                    menu = [.. icon.ContextMenuStrip.Items.Select(item => item.Text)];

                    // 每一項各按一次；分隔線沒有動作。
                    foreach (var item in icon.ContextMenuStrip.Items.OfType<Forms.ToolStripMenuItem>())
                    {
                        item.PerformClick();
                    }

                    break;
                default:
                    op = "click";
                    icon.Click(Forms.MouseButtons.Right);
                    icon.Click(Forms.MouseButtons.Left);
                    break;
            }

            while (dispatcher.RunNext())
            {
            }

            yield return new
            {
                op,
                value,
                tooltip = icon.Text,
                badge = icon.Icon!.Badge,
                tooltipChanged = icon.TextChanges > textChanges,
                badgeChanged = icon.IconChanges > iconChanges,
                menu,
                events = events.ToArray(),
            };
            events.Clear();
        }
    }

    private static object State(string op, object? value, Forms.NotifyIcon icon, List<string> events, string[]? menu) => new
    {
        op,
        value,
        tooltip = icon.Text,
        badge = icon.Icon!.Badge,
        tooltipChanged = true,
        badgeChanged = true,
        menu,
        events = events.ToArray(),
    };

    private static MonitorSnapshot Snapshot(StatusSummary summary, DateTimeOffset? updated, string? issueLine) => new(
        [], summary, updated, null, [], null, new LoadingProgress(0, 0), AuthStatus.Ok, TokenSource.GhStored, issueLine, false,
        RefreshMode.Auto, new HashSet<long>(), new Dictionary<long, EtaInfo>(), new Dictionary<long, TimeSpan>(), new Dictionary<long, IReadOnlyList<int>>());
}
