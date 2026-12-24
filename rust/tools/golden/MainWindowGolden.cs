using System.Collections.ObjectModel;
using System.Collections.Specialized;
using System.Text.Encodings.Web;
using System.Text.Json;
using IsItGreenYet.App.ViewModels;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Core.Discovery;
using IsItGreenYet.Core.Display;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.Filtering;
using IsItGreenYet.Core.GitHub;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Tracking;
using static IsItGreenYet.Golden.LogicSamples;

namespace IsItGreenYet.Golden;

// 主畫面的 ViewModel（rust/crates/presenter 的 collection_sync、run_row_view_model、filter_view_model、main_view_model）。
// 同一個腳本（快照、點擊、計時器、換語言、調時鐘）交給 C# 版，每一步之後記下所有公開屬性裡「和上一步不同」的部分。
//
// 產生：dotnet run --project rust/tools/golden -c Release -- rust/crates/presenter/tests/golden main_collection_sync main_filter main_run_row main_view_model

/// <summary>可以調整時區、牆鐘與單調時鐘的時間來源。</summary>
internal sealed class PresenterClock : TimeProvider
{
    private TimeZoneInfo _zone = TimeZoneInfo.Utc;
    private DateTimeOffset _now = Now;
    private long _timestamp = TimeSpan.TicksPerDay;

    public override long TimestampFrequency => TimeSpan.TicksPerSecond;

    public override TimeZoneInfo LocalTimeZone => _zone;

    public override DateTimeOffset GetUtcNow() => _now;

    public override long GetTimestamp() => _timestamp;

    public void Advance(long ticks)
    {
        _now = _now.AddTicks(ticks);
        _timestamp += ticks;
    }

    public void SetZone(int minutes) =>
        _zone = TimeZoneInfo.CreateCustomTimeZone($"zone{minutes}", TimeSpan.FromMinutes(minutes), null, null);
}

/// <summary>每一步只寫出改變的屬性；Rust 的測試把它們疊回完整的內容再比對。</summary>
internal sealed class Changes
{
    private static readonly JsonSerializerOptions Json = new() { Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping };

    private Dictionary<string, string> _previous = [];

    /// <summary>
    /// 值是 null 的屬性照樣寫出來；這一步沒有的屬性（例如不在畫面上的列）下次出現時整筆重寫。
    /// 當場轉成 JSON：內容是還會改變的集合，不能等寫檔時才讀。
    /// </summary>
    public Dictionary<string, JsonElement> Next(Dictionary<string, object?> current)
    {
        var written = current.ToDictionary(pair => pair.Key, pair => JsonSerializer.Serialize(pair.Value, Json));
        var changed = written
            .Where(pair => !_previous.TryGetValue(pair.Key, out var before) || before != pair.Value)
            .ToDictionary(pair => pair.Key, pair => JsonSerializer.Deserialize<JsonElement>(pair.Value));
        _previous = written;
        return changed;
    }
}

internal static class PresenterSamples
{
    public static readonly AppLanguage[] Languages = [AppLanguage.TraditionalChinese, AppLanguage.English];

    public static readonly string[] Titles =
    [
        "Fix login button", "修正登入按鈕（第二版）", "🚀 deploy 🚀", "  spaces around  ", "line1\r\nline2\nline3", "\u3000", "", "a\u2028b\u0085c",
        "e\u0301 {0} } { \\ \"quoted\" <b>", string.Concat(Enumerable.Repeat("很長的標題 very long title ", 4)),
    ];

    public static readonly RepoInfo[] Repos =
    [
        Repo,
        Repo with { Id = 200, FullName = "alice/tools", Name = "tools", Category = RepoCategory.Own, HtmlUrl = "https://github.com/alice/tools" },
        Repo with { Id = 300, FullName = "octo-org/大型專案", Name = "大型專案", Category = RepoCategory.Organization, HtmlUrl = "https://github.com/octo-org/%E5%A4%A7" },
        Repo with { Id = 400, FullName = "bob/shared", Name = "", Category = RepoCategory.Own, HtmlUrl = "" },
        Repo with { Id = 500, FullName = "bob/shared", Name = "shared", Category = RepoCategory.Collaborator, HtmlUrl = "https://evil.example/bob/shared/" },
    ];

    /// <summary>不含 uri.rs 刻意比 System.Uri 嚴格的網址（那些在 display_web_links 比對）。</summary>
    private static readonly string[] RunUrls =
    [
        "https://github.com/octo-org/sample-app/actions/runs/1", "https://github.com/alice/tools/actions/runs/2", "", "not a url", "http://github.com/x/y",
        "https://evil.example/x?token=1", "https://github.com:444/x",
    ];

    private static readonly string?[] Logins = ["alice", "alice", "bob", null, "", " ", "renovate[bot]", "Alice"];
    private static readonly string?[] ForkNames = [null, "", " ", "fork-owner/sample-app", "noslash", "/x", "a/b/c"];
    private static readonly string?[] ForkUrls = [null, "", " ", "https://github.com/fork-owner/sample-app", "not a url"];
    private static readonly string[] Events = ["push", "push", "pull_request", "pull_request", "schedule", "workflow_dispatch", "dynamic", "", "Push"];
    private static readonly string[] Shas = ["dcf27ad4e5f60718293a4b5c6d7e8f9012345678", "abc", "", " "];
    private static readonly string[] Workflows = ["CI", "CI", "發佈", "", " lint ", "nightly 🚀"];

    /// <summary>開始時間在多久以前；包含未來（時鐘誤差）與很久以前。</summary>
    private static readonly long[] Ages =
    [
        0, -1, -5 * TimeSpan.TicksPerMinute, 10_000_000, 59 * TimeSpan.TicksPerSecond, 65 * TimeSpan.TicksPerSecond, 5 * TimeSpan.TicksPerMinute, (59 * TimeSpan.TicksPerMinute) + 1,
        TimeSpan.TicksPerHour, 26 * TimeSpan.TicksPerHour, 40 * TimeSpan.TicksPerDay, 400 * TimeSpan.TicksPerDay,
    ];

    private static readonly long[] Durations =
    [
        0, -1, 10_000_000, 45 * TimeSpan.TicksPerSecond, TimeSpan.TicksPerMinute, 200 * TimeSpan.TicksPerSecond, 10 * TimeSpan.TicksPerMinute, TimeSpan.TicksPerHour, 30 * TimeSpan.TicksPerHour,
    ];

    /// <summary>狀態以常見的為主，偶爾才是不認得的。</summary>
    private static readonly (string? Status, string? Conclusion)[] States =
    [
        ("in_progress", null), ("in_progress", null), ("in_progress", null), ("queued", null), ("queued", null), ("waiting", null), ("completed", "success"), ("completed", "success"),
        ("completed", "failure"), ("completed", "timed_out"), ("completed", "startup_failure"), ("completed", "cancelled"), ("completed", "skipped"), ("completed", "neutral"),
        ("completed", "action_required"), ("completed", "brand_new"), ("brand_new", null), (null, null),
    ];

    public static RunRow Row(this Random random, long id, RepoInfo repo, AppLanguage language)
    {
        var (status, conclusion) = random.Pick(States);
        var started = Now.AddTicks(-random.Pick(Ages));
        var run = Run with
        {
            Id = id,
            RepoId = repo.Id,
            RunNumber = random.Next(1, 200),
            RunAttempt = random.Pick([1, 1, 1, 2, 51]),
            DisplayTitle = random.Pick(Titles),
            Event = random.Pick(Events),
            Status = status,
            Conclusion = conclusion,
            HeadBranch = random.Chance(0.1) ? null : random.Pick(Branches),
            HeadSha = random.Pick(Shas),
            HeadRepoId = random.Chance(0.3) ? 999 : repo.Id,
            HeadRepoFullName = random.Pick(ForkNames),
            HeadRepoHtmlUrl = random.Pick(ForkUrls),
            ActorLogin = random.Pick(Logins),
            TriggeringActorLogin = random.Pick(Logins),
            RunStartedAt = random.Chance(0.25) ? null : started,
            CreatedAt = started.AddTicks(-random.Pick<long>([0, 0, 30_000_000])),
            HtmlUrl = random.Pick(RunUrls),
        };
        return new RunRow(run, repo, RunStateMapper.Map(run, language), random.Pick(Workflows), random.Chance(0.4));
    }

    public static object?[] Write(RunRow row) =>
    [
        row.Run.Id, Array.IndexOf(Repos, row.Repo), row.Run.RunNumber, row.Run.RunAttempt, row.Run.DisplayTitle, row.Run.Event, row.Run.Status, row.Run.Conclusion, row.Run.HeadBranch,
        row.Run.HeadSha, row.Run.HeadRepoId, row.Run.HeadRepoFullName, row.Run.HeadRepoHtmlUrl, row.Run.ActorLogin, row.Run.TriggeringActorLogin,
        row.Run.RunStartedAt?.UtcTicks - Now.UtcTicks, row.Run.CreatedAt.UtcTicks - Now.UtcTicks, row.Run.HtmlUrl, row.WorkflowName, row.IsTrackedFailure, row.State.Label,
    ];

    public static object[] WriteRepos() =>
        [.. Repos.Select(repo => new object[] { repo.Id, repo.FullName, repo.Name, repo.Category.ToString(), repo.HtmlUrl })];

    public static EtaInfo Eta(this Random random) =>
        new(TimeSpan.FromTicks(random.Pick(Durations)), random.Chance(0.2) ? null : TimeSpan.FromTicks(random.Pick(Durations)), null, null, null);

    public static object?[] Write(EtaInfo eta) => [eta.Elapsed.Ticks, eta.Median?.Ticks];

    public static TimeSpan Duration(this Random random) => TimeSpan.FromTicks(random.Pick(Durations));

    public static RunActions Actions(this Random random)
    {
        var blocks = Enum.GetValues<ActionBlock>();
        ActionBlock Block() => random.Chance(0.5) ? ActionBlock.None : random.Chance(0.2) ? ActionBlock.InFlight : random.Pick(blocks);
        return new RunActions(1, 1, Block(), Block(), Block(), random.Chance(0.4), Block());
    }

    public static object?[] Write(RunActions actions) =>
        [actions.RerunFailedJobs.ToString(), actions.RerunAll.ToString(), actions.Cancel.ToString(), actions.ShowForceCancel, actions.ForceCancel.ToString()];

    public static IReadOnlyList<int> PullRequests(this Random random) => random.Pick<int[]>([[], [17], [17], [17, 18, 1234], [0], [-1, 5]]);

    /// <summary>連結：沒有是 null，網址解析不了是空字串。</summary>
    public static string? Link(Uri? uri) => uri is null ? null : uri.IsAbsoluteUri ? uri.AbsoluteUri : string.Empty;

    /// <summary>一列的全部公開屬性。</summary>
    public static Dictionary<string, object?> Show(RunRowViewModel row) => new()
    {
        ["ids"] = new object[] { row.RunId, row.RepoId, row.RunAttempt },
        ["state"] = new[] { row.State!.Display.ToString(), row.State.Category.ToString(), row.State.Label, row.State.RawValue },
        ["title"] = row.Title,
        ["titleTooltip"] = row.TitleTooltip,
        ["repo"] = new[] { row.RepoName, row.RepoFullName },
        ["workflow"] = row.WorkflowSegment,
        ["trigger"] = new object?[] { row.TriggerSeparator, row.HasTriggerLink ? row.TriggerLinkText : row.TriggerPlainText, row.HasTriggerLink, row.TriggerTooltip },
        ["actor"] = new[] { row.ActorSegment, row.ActorTooltip },
        ["meta"] = row.MetaTooltip,
        ["attempt"] = new object[] { row.AttemptText, row.HasAttempt },
        ["branch"] = new object[] { row.BranchText, row.ShowBranchChip, row.CanOpenBranch },
        ["watched"] = row.IsWatched,
        ["start"] = new object?[] { row.StartText, row.StartTooltip, row.ShowStartTime },
        ["duration"] = new[] { row.DurationText, row.DurationTooltip },
        ["progress"] = new object?[] { row.ShowProgress, Bits(row.ProgressPercent), row.ProgressTone },
        ["name"] = row.AutomationName,
        ["menu"] = new object?[] { row.HasPullRequest, row.CanCopyFailedLog, row.CanWatch ? row.WatchMenuAutomationName : null },
        ["write"] = !row.ShowWriteActions ? null : new object?[]
        {
            new object?[] { row.CanRerunFailed, row.RerunFailedReason },
            new object?[] { row.CanRerunAll, row.RerunAllReason },
            new object?[] { row.CanCancel, row.CancelReason },
            row.ShowForceCancel ? new object?[] { row.CanForceCancel, row.ForceCancelReason } : null,
        },
        ["cancelling"] = row.IsCancelling,
        ["ticking"] = row.IsTicking,
        ["links"] = new[] { row.RunUrlText, Link(row.RunUri), Link(row.RepoActionsUri), Link(row.CommitUri), Link(row.PullRequestUri), Link(row.TriggerUri), Link(row.BranchUri) },
        ["confirm"] = row.ToConfirmTarget() is var target ? new object?[] { target.RepoFullName, target.Workflow, target.RunNumber, target.Attempt, target.Branch } : null,
    };

    /// <summary>換語言是整個行程共用的：每一個腳本從繁體中文開始，做完換回來。</summary>
    public static IEnumerable<object> InChinese(IEnumerable<object> lines)
    {
        try
        {
            foreach (var line in lines)
            {
                UiText.Current = AppLanguage.TraditionalChinese;
                yield return line;
            }
        }
        finally
        {
            UiText.Current = AppLanguage.TraditionalChinese;
        }
    }
}

/// <summary>CollectionSync：ObservableCollection 收到的每一個變更。</summary>
internal sealed class MainCollectionSyncGolden : IGolden
{
    private sealed record Item(int Key);

    public string Name => "main_collection_sync";

    public string Crate => "presenter";

    public IEnumerable<object> Lines()
    {
        var random = new Random(41);
        for (var index = 0; index < 500; index++)
        {
            var size = random.Pick([3, 6, 12]);
            var items = Enumerable.Range(0, size).Select(key => new Item(key)).ToArray();
            List<Item> Some() => [.. items.OrderBy(_ => random.Next()).Take(random.Next(size + 1))];
            var current = Some();

            // 一半是「只差一點」的目標：平常就是這樣。
            var target = random.Chance(0.5) ? Some() : [.. current];
            for (var edit = random.Next(3); edit > 0 && target.Count > 1; edit--)
            {
                var moved = target[random.Next(target.Count)];
                target.Remove(moved);
                target.Insert(random.Next(target.Count + 1), moved);
            }

            var steps = new List<object>();
            var collection = new ObservableCollection<Item>(current);
            collection.CollectionChanged += (_, e) => steps.Add(e.Action switch
            {
                NotifyCollectionChangedAction.Remove => new object[] { "remove", e.OldStartingIndex },
                NotifyCollectionChangedAction.Move => ["move", e.OldStartingIndex, e.NewStartingIndex],
                _ => ["insert", e.NewStartingIndex],
            });
            var same = CollectionSync.SameSequence(collection, target);
            CollectionSync.Apply(collection, target);
            yield return new { current = current.Select(item => item.Key), target = target.Select(item => item.Key), same, steps };
        }
    }
}

/// <summary>一列的所有文字與選單：更新、寬度斷點、計時器、換語言、時鐘。</summary>
internal sealed class MainRunRowGolden : IGolden
{
    public string Name => "main_run_row";

    public string Crate => "presenter";

    public IEnumerable<object> Lines() => PresenterSamples.InChinese(Scenarios());

    private static IEnumerable<object> Scenarios()
    {
        for (var seed = 0; seed < 95; seed++)
        {
            var random = new Random(seed);
            var clock = new PresenterClock();
            var layout = random.Chance(0.5) ? RowLayout.Full : Layout(random);
            var row = new RunRowViewModel(1, new DisplayFormatter(clock), layout);
            var changes = new Changes();
            var steps = new List<object>();
            var repo = random.Pick(PresenterSamples.Repos);
            for (var step = 0; step < 6; step++)
            {
                // 第一步一定是更新：Rust 的列一建立就有內容。
                object op = step == 0 ? Update(random, clock, row, repo) : Next(random, clock, row, repo);
                steps.Add(new { op, changed = changes.Next(PresenterSamples.Show(row)) });
            }

            yield return new { layout = Write(layout), repos = PresenterSamples.WriteRepos(), steps };
        }
    }

    private static object Next(Random random, PresenterClock clock, RunRowViewModel row, RepoInfo repo)
    {
        switch (random.Next(10))
        {
            case 0 or 1 or 2:
                return Update(random, clock, row, repo);

            case 3:
                var layout = Layout(random);
                row.SetLayout(layout, clock.GetUtcNow());
                return new object[] { "layout", Write(layout) };

            case 4 or 5:
                var ticks = random.Pick<long>([TimeSpan.TicksPerSecond, 61 * TimeSpan.TicksPerSecond, 2 * TimeSpan.TicksPerHour]);
                clock.Advance(ticks);
                row.RefreshElapsed(clock.GetUtcNow());
                return new object[] { "elapsed", ticks };

            case 6 or 7:
                var minutes = random.Pick([0, 480, -300]);
                clock.SetZone(minutes);
                clock.Advance(TimeSpan.TicksPerMinute);
                row.RefreshStartTime();
                return new object[] { "start", minutes };

            default:
                UiText.Current = random.Pick(PresenterSamples.Languages);
                row.RefreshLanguage(clock.GetUtcNow());
                return new object[] { "language", UiText.Current.ToString() };
        }
    }

    private static object Update(Random random, PresenterClock clock, RunRowViewModel row, RepoInfo repo)
    {
        var next = random.Row(1, repo, random.Pick(PresenterSamples.Languages));
        var extras = new RunRowExtras(
            random.Chance(0.3), random.Chance(0.7) ? random.Eta() : null, random.Chance(0.5) ? random.Duration() : null, random.PullRequests(), random.Chance(0.8) ? random.Actions() : null,
            random.Chance(0.2) ? new CancellingInfo(Now, false) : null, random.Chance(0.6), random.Chance(0.15));
        row.Update(next, extras, clock.GetUtcNow());
        return new object?[]
        {
            "update", PresenterSamples.Write(next),
            new object?[]
            {
                extras.IsWatched, extras.Eta is { } eta ? PresenterSamples.Write(eta) : null, extras.CompletedDuration?.Ticks, extras.PullRequestNumbers,
                extras.Actions is { } actions ? PresenterSamples.Write(actions) : null, extras.Cancelling is not null, extras.WritesEnabled, extras.Sending,
            },
        };
    }

    private static RowLayout Layout(Random random) => new(random.Chance(0.5), random.Chance(0.5), random.Chance(0.5));

    private static bool[] Write(RowLayout layout) => [layout.ShowActor, layout.ShowBranch, layout.ShowTimeDetail];
}

/// <summary>篩選列：偏好、選項、勾選、搜尋、換語言。</summary>
internal sealed class MainFilterGolden : IGolden
{
    private static readonly string[] Values =
    [
        "main", "Main", "MAIN", "feature/login", "～wave", "🚀launch", "功能/登入", "straße", "STRASSE", "ßa", "Émile", "émile", "ﬁx", "𐐨deseret", "𐐀deseret", "ı", "I", "i", "_x", "-x", "Zz", " lead", "ᾳ", "ᾼ",
    ];

    private static readonly string[] StatusNames = ["Success", "Failure", "InProgress", "Queued", "failure", "Broken", "", " ", "3", "Unknown"];

    public string Name => "main_filter";

    public string Crate => "presenter";

    public IEnumerable<object> Lines() => PresenterSamples.InChinese(Scenarios());

    private static IEnumerable<object> Scenarios()
    {
        for (var seed = 0; seed < 70; seed++)
        {
            var random = new Random(1000 + seed);
            List<string> Some() => random.Chance(0.4) ? [] : random.Many(4, () => random.Chance(0.05) ? random.Pick(OddTexts) : random.Pick(Values));
            var preferences = new FilterPreferences
            {
                Repos = Some(), Workflows = Some(), Events = Some(), Branches = Some(), Actors = Some(),
                Statuses = random.Many(4, () => random.Pick(StatusNames)),
                AttentionOnly = random.Chance(0.2),
            };
            var input = Write(preferences);
            var filter = new FilterViewModel(preferences);
            var raised = new List<bool>();
            filter.Changed += raised.Add;
            var changes = new Changes();
            var start = changes.Next(Show(filter));
            var steps = new List<object>();
            for (var step = 0; step < 9; step++)
            {
                raised.Clear();
                var op = Next(random, filter);
                steps.Add(new { op, raised = raised.ToArray(), changed = changes.Next(Show(filter)) });
            }

            yield return new { preferences = input, start, steps };
        }
    }

    private static object Next(Random random, FilterViewModel filter)
    {
        switch (random.Next(12))
        {
            case 0 or 1 or 2 or 3:
                var rows = random.Many(7, () =>
                {
                    var row = random.Row(1, Repo with { FullName = random.Pick(Values) }, AppLanguage.English);
                    return row with
                    {
                        WorkflowName = random.Pick(Values),
                        Run = row.Run with { Event = random.Pick(Values), HeadBranch = random.Chance(0.2) ? null : random.Pick(Values), ActorLogin = random.Chance(0.2) ? random.Pick(OddTexts) : random.Pick(Values) },
                    };
                });
                filter.UpdateOptions(rows);
                return new object[]
                {
                    "options",
                    rows.Select(row => new[] { row.Repo.FullName, row.WorkflowName, row.Run.Event, row.State.Display.ToString(), row.Run.HeadBranch, row.Run.ActorLogin }),
                };

            case 4 or 5 or 6 or 7:
                var field = random.Pick(filter.Fields);
                if (field.Options.Count == 0)
                {
                    goto case 8;
                }

                var option = random.Pick(field.Options);
                var isChecked = random.Chance(0.8) ? !option.IsChecked : option.IsChecked;
                option.IsChecked = isChecked;
                return new object[] { "check", field.Field.ToString(), option.Value, isChecked };

            case 8:
                filter.SearchText = random.Pick(["", " ", "login", "登入"]);
                return new object[] { "search", filter.SearchText };

            case 9:
                filter.AttentionOnly = random.Chance(0.5);
                return new object[] { "attention", filter.AttentionOnly };

            case 10:
                filter.ClearAll();
                return new object[] { "clear" };

            default:
                UiText.Current = random.Pick(PresenterSamples.Languages);
                filter.RefreshLanguage();
                return new object[] { "language", UiText.Current.ToString() };
        }
    }

    private static Dictionary<string, object?> Show(FilterViewModel filter)
    {
        var criteria = filter.ToCriteria();
        var shown = new Dictionary<string, object?>
        {
            ["search"] = new object[] { filter.SearchText, filter.IsSearchEmpty },
            ["attention"] = filter.AttentionOnly,
            ["active"] = filter.HasActiveFilter,
            ["preferences"] = Write(filter.ToPreferences()),
            ["criteria"] = new object?[]
            {
                // 其他欄位就是勾選的值（各欄位的選項裡有），這裡只比個數。
                criteria.Repos.Count, criteria.Workflows.Count, criteria.Events.Count, criteria.Statuses.Order().Select(state => state.ToString()),
                criteria.Branches.Count, criteria.Actors.Count, criteria.SearchText, criteria.AttentionOnly,
            },
        };
        foreach (var field in filter.Fields)
        {
            shown[field.AutomationId] = new object?[] { field.Label, field.HasOptions, field.HasSelection, field.Options.Select(option => new object[] { option.Value, option.Text, option.IsChecked }) };
        }

        return shown;
    }

    private static object[] Write(FilterPreferences preferences) =>
        [preferences.Repos, preferences.Workflows, preferences.Events, preferences.Statuses, preferences.Branches, preferences.Actors, preferences.AttentionOnly];
}

/// <summary>整個主畫面：快照、延後重排、送出中、橫幅、空狀態、摘要、篩選、寬度、換語言。</summary>
internal sealed class MainViewModelGolden : IGolden
{
    private static readonly long[] Advances =
    [
        1, TimeSpan.TicksPerSecond, 10 * TimeSpan.TicksPerSecond, (30 * TimeSpan.TicksPerSecond) - 1, (30 * TimeSpan.TicksPerSecond) - 1, 30 * TimeSpan.TicksPerSecond, 30 * TimeSpan.TicksPerSecond,
        61 * TimeSpan.TicksPerSecond, TimeSpan.TicksPerHour,
    ];

    /// <summary>前三個在斷點兩邊各一個，其餘是不能用的值。</summary>
    private static readonly double[] Widths = [980, 979.9, 890, 889.99, 710, 709.5, 1200, 100, 0, -5, double.NaN, double.PositiveInfinity];

    public string Name => "main_view_model";

    public string Crate => "presenter";

    public IEnumerable<object> Lines() => PresenterSamples.InChinese(Scenarios());

    private static IEnumerable<object> Scenarios()
    {
        for (var seed = 0; seed < 38; seed++)
        {
            yield return new Scenario(new Random(5000 + seed)).Run();
        }
    }

    private sealed class Scenario(Random random)
    {
        private readonly PresenterClock _clock = new();
        private readonly List<RunRow> _pool = [];

        /// <summary>
        /// 只有兩三筆 run 時，同一筆 run 消失又出現、快照和寫入回傳時同一份、剛好延後 30 秒這些情況才常常遇到。
        /// 這種腳本的選單也大多開著。
        /// </summary>
        private readonly int _ids = random.Pick([2, 2, 3, 6]);
        private long _sequence;
        private long _sending = 1;
        private MainViewModel _main = null!;

        public object Run()
        {
            for (var index = 0; index < _ids * 2; index++)
            {
                // 每筆 run 兩個版本，repo 相同。
                var id = (index % _ids) + 1;
                _pool.Add(random.Row(id, PresenterSamples.Repos[id % PresenterSamples.Repos.Length], AppLanguage.TraditionalChinese));
            }

            var warning = random.Pick<BannerKind?>([null, null, BannerKind.DatabaseRecovered, BannerKind.SettingsRecovered]);
            var mode = random.Pick(Enum.GetValues<RefreshMode>());
            Func<AppLanguage, BannerInfo>? factory = warning is { } kind
                ? language => new BannerInfo(kind, "startup " + language, null) { NoticeId = 900 }
                : null;
            _main = new MainViewModel(_clock, new FilterViewModel(new FilterPreferences()), factory, mode);
            var changes = new Changes();
            var start = changes.Next(Show());
            var steps = new List<object>();
            for (var step = 0; step < 22; step++)
            {
                var op = Next(step);
                steps.Add(new { op, changed = changes.Next(Show()) });
            }

            return new { repos = PresenterSamples.WriteRepos(), pool = _pool.Select(PresenterSamples.Write), warning = warning?.ToString(), mode = mode.ToString(), start, steps };
        }

        private object Next(int step)
        {
            var id = (long)random.Next(1, _ids + 1);
            switch (step == 1 ? 0 : random.Next(34))
            {
                case <= 10:
                    var (snapshot, written) = Snapshot();
                    _main.Apply(snapshot);
                    return written;

                case <= 13:
                    var ticks = random.Pick(Advances);
                    _clock.Advance(ticks);
                    _main.OnElapsedTick();
                    return new object[] { "elapsed", ticks };

                case 14:
                    var minutes = random.Pick([0, 480, -300]);
                    _clock.SetZone(minutes);
                    _main.OnRelativeTick();
                    return new object[] { "relative", minutes };

                case <= 17:
                    var open = random.Chance(_ids < 6 ? 0.8 : 0.5);
                    _main.SetMenuOpen(open);
                    return new object[] { "menu", open };

                case 18 or 19:
                    var over = random.Chance(_ids < 6 ? 0.7 : 0.5);
                    _main.SetPointerOverButton(over);
                    return new object[] { "pointer", over };

                case 20:
                    var width = random.Pick(Widths);
                    _main.SetListWidth(width);
                    return new object[] { "width", Bits(width) };

                case 21 or 22:
                    _main.BeginSending(id);
                    _sending = id;
                    return new object[] { "begin", id };

                case 23 or 24:
                    // 大多是真的在送出中的那一筆。
                    var ended = random.Chance(0.8) ? _sending : id;
                    var returned = _sequence + random.Pick([0, 0, 1, -1, -1, -2]);
                    _main.EndSending(ended, returned);
                    return new object[] { "end", ended, returned };

                case 25:
                    _main.CancelSending(id);
                    return new object[] { "cancel", id };

                case 26:
                    _main.Filter.SearchText = random.Pick(["", "login", "octo", "nothing matches"]);
                    return new object[] { "search", _main.Filter.SearchText };

                case 27:
                    _main.Filter.AttentionOnly = random.Chance(0.5);
                    return new object[] { "attention", _main.Filter.AttentionOnly };

                case 28:
                    if (_main.Filter.Fields[3].Options.Count == 0)
                    {
                        goto case 29;
                    }

                    var option = random.Pick(_main.Filter.Fields[3].Options);
                    option.IsChecked = !option.IsChecked;
                    return new object[] { "check", option.Value, option.IsChecked };

                case 29:
                    _main.Filter.ClearAll();
                    return new object[] { "clear" };

                case 30:
                    UiText.Current = random.Pick(PresenterSamples.Languages);
                    _main.RefreshLanguage();
                    return new object[] { "language", UiText.Current.ToString() };

                case 31:
                    var notice = random.Next(1, 4);
                    _main.SetBackgroundError(new BannerInfo(BannerKind.UnexpectedError, "background " + notice, null) { NoticeId = notice });
                    return new object[] { "background", notice };

                case 32:
                    _main.DismissBanner();
                    return new object[] { "dismiss" };

                default:
                    var mode = random.Pick(Enum.GetValues<RefreshMode>());
                    _main.ShowRefreshMode(mode);
                    return new object[] { "mode", mode.ToString() };
            }
        }

        private (MonitorSnapshot Snapshot, object Written) Snapshot()
        {
            // 小的清單、偶爾重複的 id；大多和前一份差不多（順序照 pool）。
            var rows = _pool.Select((row, index) => (row, index)).Where(_ => random.Chance(0.45)).ToList();
            if (random.Chance(0.3))
            {
                rows = [.. rows.OrderBy(_ => random.Next())];
            }

            if (random.Chance(0.15))
            {
                rows.Clear();
            }

            Dictionary<long, T> Some<T>(double probability, Func<T> next) =>
                Enumerable.Range(1, _ids).Where(_ => random.Chance(probability)).ToDictionary(key => (long)key, _ => next());

            var summary = new StatusSummary(OverallState.NoData, random.Next(3), random.Next(3), random.Next(3), ConnectionIssue.None);
            DateTimeOffset? updated = random.Chance(0.2) ? null : _clock.GetUtcNow();
            var limit = random.Chance(0.3) ? null : new RateLimitSnapshot(random.Chance(0.1) ? null : 5000, random.Chance(0.1) ? null : random.Next(5000), null, null, null, null);
            var repos = random.Many(2, () => new RepoStatusRow(
                random.Pick(PresenterSamples.Repos), true, SkipReason.None, false, new RepoOverride(random.Chance(0.3), random.Chance(0.5)), null));
            var kind = random.Chance(0.4) ? null : (BannerKind?)random.Pick(Enum.GetValues<BannerKind>());
            var noticeId = kind is BannerKind.Deprecated or BannerKind.DatabaseRecovered or BannerKind.UnexpectedError or BannerKind.SettingsRecovered ? random.Next(10, 13) : 0;
            var banner = kind is { } known ? new BannerInfo(known, "engine " + known, null) { NoticeId = noticeId } : null;
            var loading = new LoadingProgress(random.Next(3), random.Next(3));
            var auth = random.Pick([AuthStatus.Ok, AuthStatus.Ok, AuthStatus.Ok, AuthStatus.Unknown, AuthStatus.Unauthorized]);
            var source = random.Pick(Enum.GetValues<TokenSource>());
            var offline = random.Chance(0.2);
            var mode = random.Pick([RefreshMode.Auto, RefreshMode.Auto, RefreshMode.Paused]);
            var watched = Some(0.3, () => 0);
            var eta = Some(0.6, random.Eta);
            var completed = Some(0.6, random.Duration);
            var pulls = Some(0.4, random.PullRequests);
            var fetched = random.Chance(0.7);
            var actions = Some(0.8, random.Actions);
            var cancelling = Some(0.1, () => new CancellingInfo(Now, false));
            var writes = random.Chance(0.7);
            _sequence++;
            var snapshot = new MonitorSnapshot(
                [.. rows.Select(row => row.row)], summary, updated, limit, repos, banner, loading, auth, source, null, offline, mode, watched.Keys.ToHashSet(), eta, completed, pulls)
            {
                RepoListFetched = fetched, Actions = actions, Cancelling = cancelling, WritesEnabled = writes, Sequence = _sequence,
            };
            return (snapshot, new object?[]
            {
                "snapshot", rows.Select(row => row.index), new[] { summary.PendingCount, summary.FailingCount, summary.StaleRepoCount }, updated is not null,
                limit is null ? null : new[] { limit.Remaining, limit.Limit }, repos.Select(repo => new object[] { Array.IndexOf(PresenterSamples.Repos, repo.Repo), repo.Override.Muted, repo.Override.ForceIncluded }),
                kind is null ? null : new object[] { kind.Value.ToString(), noticeId }, new[] { loading.Completed, loading.Total }, auth.ToString(), source.ToString(), offline, mode.ToString(),
                watched.Keys, Pairs(eta, PresenterSamples.Write), Pairs(completed, value => value.Ticks), Pairs(pulls, value => value), fetched, Pairs(actions, PresenterSamples.Write), cancelling.Keys, writes, _sequence,
            });
        }

        private static IEnumerable<object?[]> Pairs<T>(Dictionary<long, T> values, Func<T, object?> write) => values.Select(pair => new[] { pair.Key, write(pair.Value) });

        private Dictionary<string, object?> Show()
        {
            var shown = new Dictionary<string, object?>
            {
                ["rows"] = _main.Rows.Select(row => row.RunId),
                ["summary"] = _main.SummaryText == string.Concat(_main.SummaryParts) ? _main.SummaryParts : throw new InvalidOperationException(_main.SummaryText),
                ["mode"] = new object[] { _main.RefreshMode.ToString(), _main.RefreshModeText, _main.RefreshModes.Select(option => option.Text), _main.RefreshModes.Single(option => option.IsSelected).Mode.ToString() },
                ["banner"] = !_main.HasBanner ? null : new object?[]
                {
                    _main.BannerText, _main.BannerTone, _main.BannerCanDismiss, _main.BannerShowRecheck, _main.BannerShowOpenSettings, _main.BannerShowRetry, _main.BannerShowOpenRepoManager,
                    _main.BannerShowOpenFolder,
                },
                ["empty"] = !_main.HasEmptyState ? null : new object?[]
                {
                    _main.EmptyState.ToString(), _main.EmptyTitle, _main.EmptyDetail, _main.HasEmptyDetail, _main.EmptyShowRecheck, _main.EmptyShowOpenSettings, _main.EmptyShowRetry,
                    _main.EmptyShowOpenRepoManager, _main.EmptyShowClearFilters,
                },
                ["tick"] = _main.NeedsElapsedTick,
                ["filters"] = new object[] { _main.Filter.Fields.Select(field => field.Label), _main.Filter.HasActiveFilter },
                ["overrides"] = PresenterSamples.Repos.Select(repo => _main.OverrideOf(repo.Id)).Select(value => new[] { value.Muted, value.ForceIncluded }),
            };
            foreach (var row in _main.Rows)
            {
                shown["row" + row.RunId] = new object?[]
                {
                    row.Title.Length, row.State!.Label, row.ActorSegment, row.ShowBranchChip, row.StartText, row.ShowStartTime, row.DurationText, Bits(row.ProgressPercent), row.IsWatched, row.HasPullRequest,
                    row.RunAttempt, row.ShowWriteActions ? row.RerunAllReason ?? "ok" : null,
                };
            }

            return shown;
        }
    }
}
