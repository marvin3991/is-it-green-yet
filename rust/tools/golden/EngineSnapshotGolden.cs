using System.Globalization;
using System.Net;
using System.Text.Json;
using IsItGreenYet.Core;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Core.Data;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.GitHub;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Logging;
using IsItGreenYet.Core.Models;

namespace IsItGreenYet.Golden;

/// <summary>
/// 引擎讀回一份 cache.db 之後發布的快照：分類、追蹤中的失敗、排序、ETA、PR 編號、可操作性、repo 清單、橫幅與原因行。
/// 輸入是寫進空白資料庫的 SQL（兩個版本執行同一份）；除了 E1 以外的請求一律連線失敗，所以快照只來自資料庫。
/// </summary>
internal sealed class EngineSnapshotGolden : IGolden
{
    private const int Seed = 20261223;
    private const int Cases = 38;

    private static readonly DateTimeOffset Start = new(2026, 10, 24, 2, 0, 0, TimeSpan.Zero);

    /// <summary>
    /// 未登入：立即看得到橫幅，超過 1 小時之後全部變成無法更新，剛好滿 1 小時時還不算。連不上：E1 一直失敗，3 次之後轉成離線，「最後更新」來自資料庫。
    /// 只有 E1 通：已登入時的可操作性，之後的請求失敗 3 次也轉成離線。
    /// </summary>
    private static readonly (string Network, int[] Steps)[] Variants = [("signed-out", [0, 3601]), ("down", [0, 60, 60, 60, 600]), ("user-only", [0, 1, 60, 60, 600]), ("signed-out", [0, 3600])];

    public string Name => "engine_snapshot";

    public IEnumerable<object> Lines()
    {
        var random = new Random(Seed);
        for (var index = 0; index < Cases; index++)
        {
            yield return Line(random, index);
        }
    }

    private static object Line(Random random, int index)
    {
        var (network, steps) = Variants[index % Variants.Length];
        var settings = new AppSettings
        {
            CheckForUpdates = false,
            Language = Flag(random) ? AppLanguage.TraditionalChinese : AppLanguage.English,
            IncludeForks = Flag(random),
            IncludeCollaboratorRepos = Flag(random),
            AllowWriteActions = Flag(random),
            RefreshMode = random.Next(4) == 0 ? RefreshMode.Paused : RefreshMode.Auto,
        };
        var sql = new Inputs(random).Sql();

        using var workspace = new DataWorkspace();
        File.WriteAllBytes(workspace.Database, DataWorkspace.EmptyDatabase);
        workspace.Execute(sql);
        var (first, afterStep, last, count) = Run(workspace, settings, network, steps).GetAwaiter().GetResult();
        return new
        {
            network,
            language = settings.Language.ToString(),
            forks = settings.IncludeForks,
            collaborators = settings.IncludeCollaboratorRepos,
            writes = settings.AllowWriteActions,
            paused = settings.RefreshMode == RefreshMode.Paused,
            steps,
            sql,
            count,
            first = Show(first),
            afterStep = Show(afterStep),
            last = Show(last),
        };
    }

    /// <returns>讀回資料庫之後的第一份、第一步結束時的、全部做完之後的快照，與發布過幾份。</returns>
    private static async Task<(MonitorSnapshot First, MonitorSnapshot AfterStep, MonitorSnapshot Last, int Count)> Run(
        DataWorkspace workspace, AppSettings settings, string network, int[] steps)
    {
        var time = new EngineTime { Now = Start };
        var paths = new AppPaths(workspace.Root);
        var redactor = new SecretRedactor();
        var snapshots = new List<MonitorSnapshot>();
        await using var engine = new MonitorEngine(new EngineDependencies(
            time,
            new Network(userOnly: network == "user-only"),
            paths,
            new CacheRepository(workspace.Database, time),
            settings,
            new Tokens(signedIn: network != "signed-out"),
            new ApiLog(paths.LogsDirectory, redactor, time),
            new ErrorLog(paths.RootDirectory, redactor, time),
            redactor,
            "golden",
            Start,
            "0.0.0"));
        engine.SnapshotPublished += snapshots.Add;
        MonitorSnapshot? afterStep = null;
        foreach (var seconds in steps)
        {
            time.Now += TimeSpan.FromSeconds(seconds);
            await engine.RunOnceAsync(CancellationToken.None);
            afterStep ??= snapshots[^1];
        }

        return (snapshots[0], afterStep!, snapshots[^1], snapshots.Count);
    }

    private static object Show(MonitorSnapshot snapshot) => new
    {
        rows = snapshot.Rows.Select(row => new object?[] { row.Run.Id, row.Repo.Id, row.State.Label, row.WorkflowName, row.IsTrackedFailure }),
        summary = new object[]
        {
            snapshot.Summary.State.ToString(), snapshot.Summary.PendingCount, snapshot.Summary.FailingCount, snapshot.Summary.StaleRepoCount, (int)snapshot.Summary.Issues,
        },
        updated = snapshot.LastUpdatedUtc?.UtcTicks,
        repos = snapshot.Repos.Select(row => new object?[]
        {
            row.Repo.Id, row.Monitored, row.Reason.ToString(), row.CanForceInclude, row.Override.Muted, row.Override.ForceIncluded, row.ProblemNote,
        }),
        banner = snapshot.Banner is { } banner ? new[] { banner.Kind.ToString(), banner.Text } : null,
        loading = new[] { snapshot.Loading.Completed, snapshot.Loading.Total },
        auth = snapshot.Auth.ToString(),
        source = snapshot.TokenSource.ToString(),
        tray = snapshot.TrayIssueLine,
        offline = snapshot.Offline,
        watched = snapshot.WatchedRunIds.Order(),
        eta = snapshot.Eta.OrderBy(pair => pair.Key).Select(pair => new object?[]
        {
            pair.Key, pair.Value.Elapsed.Ticks, pair.Value.Median?.Ticks, pair.Value.Remaining?.Ticks, pair.Value.Overrun?.Ticks, pair.Value.Progress,
        }),
        durations = snapshot.CompletedDurations.OrderBy(pair => pair.Key).Select(pair => new[] { pair.Key, pair.Value.Ticks }),
        pulls = snapshot.PullRequestNumbers.OrderBy(pair => pair.Key).Select(pair => new object[] { pair.Key, pair.Value }),
        fetched = snapshot.RepoListFetched,
        actions = snapshot.Actions.OrderBy(pair => pair.Key).Select(pair => new object[]
        {
            pair.Key, pair.Value.RepoId, pair.Value.RunAttempt, pair.Value.RerunFailedJobs.ToString(), pair.Value.RerunAll.ToString(),
            pair.Value.Cancel.ToString(), pair.Value.ForceCancel.ToString(), pair.Value.ShowForceCancel,
        }),
        writes = snapshot.WritesEnabled,
    };

    private static bool Flag(Random random) => random.Next(2) == 0;

    private sealed class EngineTime : TimeProvider
    {
        public DateTimeOffset Now { get; set; }

        public override DateTimeOffset GetUtcNow() => Now;

        /// <summary>牆鐘與單調時鐘一起走。</summary>
        public override long GetTimestamp() => Now.UtcTicks;

        public override long TimestampFrequency => TimeSpan.TicksPerSecond;

        public override TimeZoneInfo LocalTimeZone { get; } = TimeZoneInfo.CreateCustomTimeZone("golden", TimeSpan.FromHours(8), "golden", "golden");
    }

    private sealed class Tokens(bool signedIn) : ITokenProvider
    {
        public Task<TokenResult> GetTokenAsync(CancellationToken ct) => Task.FromResult(signedIn
            ? new TokenResult("ghp_TESTTOKEN000000000000000000000000000000", TokenSource.GhStored, null)
            : new TokenResult(null, TokenSource.None, "gh 沒有登入"));
    }

    private sealed class Network(bool userOnly) : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken) =>
            userOnly && request.RequestUri!.AbsolutePath == "/user"
                ? Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content = new StringContent("""{"login":"alice","id":1001,"type":"User"}""") })
                : Task.FromException<HttpResponseMessage>(new HttpRequestException("模擬的連線失敗"));
    }

    /// <summary>一份資料庫的內容。值故意挑兩個版本容易不一樣的：同分、界線、排序時大小寫與非 ASCII、重複的 attempt。</summary>
    private sealed class Inputs(Random random)
    {
        private const string ObservedAt = "2026-10-24T01:00:00.0000000+00:00";

        /// <summary>不分大小寫比較時的先後：_ 在大小寫字母之間；表情符號與全形字的 UTF-16 和 UTF-8 順序相反。</summary>
        private static readonly string[] FullNames =
            ["octo/a_b", "octo/aXb", "Octo/ab", "octo/AB", "octo/é", "OCTO/É", "octo/\U0001F600", "octo/～", "octo/ß", "octo/ss", "octo/ı", "octo/i", "a/z", "B/a"];

        private static readonly string[] Categories = ["Own", "Own", "Organization", "Organization", "Organization", "Collaborator"];

        private static readonly string?[] Statuses = ["completed", "completed", "completed", "completed", "in_progress", "in_progress", "queued", "waiting", "startup_failure", "brand_new", null];

        private static readonly string?[] Conclusions = ["success", "success", "success", "failure", "failure", "failure", "timed_out", "cancelled", "skipped", "neutral", "action_required", "startup_failure", "brand_new", null];

        private static readonly string?[] Branches = ["main", "main", "main", "main", "main", "feature/x", "feature/x", "Main", "", null];

        private static readonly string[] Events = ["push", "push", "push", "schedule", "pull_request", "pull_request_target"];

        private static readonly string[] Shas = ["aaa", "bbb", "ccc"];

        private static readonly long[] WorkflowIds = [7, 8, 9];

        /// <summary>90 天與 30 天的界線、同一刻、幾分鐘前、時鐘誤差造成的未來。</summary>
        private static readonly TimeSpan[] Ages =
        [
            TimeSpan.Zero, TimeSpan.FromMinutes(1), TimeSpan.FromMinutes(1), TimeSpan.FromMinutes(10), TimeSpan.FromMinutes(10), TimeSpan.FromHours(3), TimeSpan.FromMinutes(-1),
            TimeSpan.FromDays(30), TimeSpan.FromDays(30) + TimeSpan.FromTicks(1), TimeSpan.FromDays(90) - TimeSpan.FromHours(2), TimeSpan.FromDays(90), TimeSpan.FromDays(90) + TimeSpan.FromTicks(1),
        ];

        private readonly List<string> _sql = [];

        private long _lastRunId = 9000;

        public string Sql()
        {
            if (random.Next(3) > 0)
            {
                Insert("account", 1, 1001L, "alice", ObservedAt);
            }

            var ids = Enumerable.Range(1, random.Next(1, 5)).Select(number => 2000L + number).OrderBy(_ => random.Next()).ToList();
            foreach (var (id, name) in ids.Zip(FullNames.OrderBy(_ => random.Next())))
            {
                AddRepo(id, name);
            }

            return string.Join("\n", _sql);
        }

        private void AddRepo(long id, string fullName)
        {
            int? workflows = Maybe(random.Next(10) == 0 ? 0 : 3);
            Insert("repos", id, fullName, fullName.Split('/')[1], Pick([1001L, 3001L]), fullName.Split('/')[0], "Organization", Pick(Categories),
                random.Next(8) == 0, random.Next(20) == 0, random.Next(20) == 0, Flag(), "main", "", MaybeTime(),
                workflows, workflows is null ? null : Maybe(random.Next(10) == 0 ? 0 : 2), MaybeTime(), null, random.Next(4) == 0 ? "上一次的問題" : null,
                MaybeTime(), random.Next(2), MaybeTime());
            if (random.Next(4) == 0)
            {
                Insert("repo_overrides", id, random.Next(3) == 0, Flag(), ObservedAt);
            }

            if (Flag())
            {
                Insert("repo_permissions", id, 1001L, Flag(), ObservedAt);
            }

            foreach (var workflow in WorkflowIds.Where(_ => random.Next(4) > 0))
            {
                var state = random.Next(5) == 0 ? "disabled_manually" : "active";
                Insert("workflows", id, workflow, Pick(["CI", "部署", ""]), ".github/workflows/w.yml", state, "", null, null);
            }

            // 少於 3 個樣本不預估。
            for (var sample = random.Next(2, 6); sample > 0; sample--)
            {
                Insert("duration_samples", 100L * id + sample, 1, id, WorkflowIds[0], Pick([0.0, 30.0, 95.5, 600.0, 7200.25]), Time());
            }

            var runs = Enumerable.Range(0, random.Next(1, 7)).Select(_ => AddRun(id)).ToList();
            if (random.Next(5) > 0)
            {
                // 第 1 頁：有的 run 不在上面，也可能有本地沒有的 run。
                var page = JsonSerializer.Serialize(runs.Where(_ => random.Next(3) > 0).Append(8000L));
                var url = Tuning.ApiBaseUrl + GitHubClient.RepoPath(fullName) + "/actions/runs?per_page=30";
                Insert("http_cache", url, "W/\"e\"", null, random.Next(8) == 0 ? null : page, ObservedAt);
            }

            foreach (var number in Enumerable.Range(1, random.Next(3)))
            {
                Insert("pull_requests", id, 20 - number, random.Next(5) == 0 ? null : HeadRepo(id), "octo/fork", Pick(["feature/x", "main"]), Pick(Shas), "", ObservedAt);
            }

            foreach (var run in runs.Append(8000L).Where(_ => random.Next(6) == 0))
            {
                _sql.Add(string.Create(CultureInfo.InvariantCulture, $"INSERT OR IGNORE INTO watched_runs VALUES ({run}, '{ObservedAt}');"));
            }

            foreach (var run in runs.Where(_ => random.Next(12) == 0))
            {
                Insert("pending_reruns", run, id, random.Next(1, 3), ObservedAt, Flag());
            }
        }

        private long AddRun(long repoId)
        {
            var id = ++_lastRunId;
            var attempt = random.Next(3) == 0 ? random.Next(2, 52) : 1;
            var created = Pick(Ages);
            var updated = random.Next(3) == 0 ? created : created - TimeSpan.FromSeconds(random.Next(900));
            var started = random.Next(4) == 0 ? (TimeSpan?)null : random.Next(3) == 0 ? created - TimeSpan.FromSeconds(30) : created;
            var status = Pick(Statuses);
            var conclusion = status == "completed" ? Pick(Conclusions) : null;
            Insert("runs", id, repoId, Pick([7L, 7L, 7L, 8L, 9L, 99L]), Pick(["CI", null, ""]), Pick([".github/workflows/ci.yml", ""]), random.Next(1, 5), attempt, "標題", Pick(Events),
                status, conclusion, Pick(Branches), Pick(Shas), HeadRepo(repoId), null, null, 1001L, "alice", "alice", Pick(["[]", "[17]", "[17,3,17,-1]"]),
                started is { } at ? Text(Start - at) : null, Text(Start - created), Text(Start - updated), "", Flag(), random.Next(10) == 0, ObservedAt);

            // 看過的 attempt：重跑前的結論，也可能有一份和 run 本身同一個號碼而結論不同。
            foreach (var seen in new[] { attempt - 2, attempt - 1, attempt }.Where(seen => seen > 0 && random.Next(3) > 0))
            {
                var seenStatus = random.Next(5) == 0 ? "in_progress" : "completed";
                Insert("run_attempts", id, seen, seenStatus, seenStatus == "completed" ? Pick(Conclusions) : null, null, Text(Start - Pick(Ages)), null);
            }

            return id;
        }

        private long HeadRepo(long repoId) => random.Next(8) == 0 ? 5555L : repoId;

        private string Time() => Text(Start - Pick(Ages));

        private string? MaybeTime() => random.Next(4) == 0 ? null : Time();

        private int? Maybe(int value) => random.Next(5) == 0 ? null : value;

        private bool Flag() => random.Next(2) == 0;

        private T Pick<T>(T[] values) => values[random.Next(values.Length)];

        private static string Text(DateTimeOffset at) => at.ToString("O", CultureInfo.InvariantCulture);

        private void Insert(string table, params object?[] values) => _sql.Add($"INSERT INTO {table} VALUES ({string.Join(", ", values.Select(Literal))});");

        private static string Literal(object? value) => value switch
        {
            null => "NULL",
            bool flag => flag ? "1" : "0",
            string text => "'" + text.Replace("'", "''", StringComparison.Ordinal) + "'",
            IFormattable number => number.ToString(null, CultureInfo.InvariantCulture),
            _ => throw new ArgumentException(value.GetType().Name, nameof(value)),
        };
    }
}
