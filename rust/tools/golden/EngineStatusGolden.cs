using System.Collections.Frozen;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.Filtering;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Status;
using IsItGreenYet.Core.Tracking;

namespace IsItGreenYet.Golden;

/// <summary>MonitorEngine.BuildStatusPayload：快照轉成狀態表的內容（固定種子），結果是寫進 DB 的 JSON。</summary>
internal sealed class EngineStatusPayloadGolden : IGolden
{
    private const int Seed = 20261223;
    private const int RandomCases = 180;
    private const int MaxRows = 5;
    private const int AllIssues = 32;

    private static readonly DateTimeOffset Start = new(2026, 10, 24, 2, 0, 0, TimeSpan.Zero);

    private static readonly string?[] Statuses = ["completed", "completed", "completed", "in_progress", "queued", "waiting", "startup_failure", "brand_new", "", null];

    private static readonly string?[] Conclusions =
        ["success", "failure", "timed_out", "startup_failure", "cancelled", "skipped", "neutral", "stale", "action_required", "brand_new", "", null];

    private static readonly string[] Texts = ["main", "feature/x", "修正登入按鈕", "", "a\"b\\c", "😀"];

    /// <summary>不足一秒的部分與時差：寫出時換成 UTC。</summary>
    private static readonly long[] Fractions = [0, 1, 1_234_500, 9_999_999];
    private static readonly int[] Offsets = [0, 480, -210];

    public string Name => "engine_status_payload";

    public IEnumerable<object> Lines()
    {
        var random = new Random(Seed);
        for (var index = 0; index < RandomCases; index++)
        {
            yield return Line(random);
        }
    }

    private static object Line(Random random)
    {
        var rows = Enumerable.Range(0, random.Next(MaxRows + 1)).Select(index => new
        {
            Id = 9000L + index,
            Number = random.Next(100),
            Attempt = random.Next(1, 4),
            Status = Pick(random, Statuses),
            Conclusion = Pick(random, Conclusions),
            Title = Pick(random, Texts),
            Workflow = Pick(random, Texts),
            Branch = Flag(random) ? Pick(random, Texts) : null,
            Failure = Flag(random),
            Cancelling = random.Next(3) == 0,
            StartedAt = Flag(random) ? Time(random) : (DateTimeOffset?)null,
        }).ToArray();
        var state = Any<OverallState>(random);
        var auth = Any<AuthStatus>(random);
        var mode = Any<RefreshMode>(random);
        var issues = random.Next(AllIssues);
        var counts = new[] { random.Next(4), random.Next(4), random.Next(4), random.Next(4), random.Next(4) };
        var offline = Flag(random);
        var snapshotAt = Time(random);
        DateTimeOffset? pausedUntil = Flag(random) ? Time(random) : null;
        DateTimeOffset? lastSuccess = Flag(random) ? Time(random) : null;

        var snapshot = new MonitorSnapshot(
            rows.Select(row => Row(row.Id, row.Number, row.Attempt, row.Status, row.Conclusion, row.Title, row.Workflow, row.Branch, row.Failure, row.StartedAt)).ToArray(),
            new StatusSummary(state, PendingCount: counts[0], FailingCount: counts[1], StaleRepoCount: counts[2], (ConnectionIssue)issues),
            LastUpdatedUtc: Start,
            RateLimit: null,
            Repos: [],
            Banner: null,
            new LoadingProgress(Completed: counts[3], Total: counts[4]),
            auth,
            TokenSource.GhStored,
            TrayIssueLine: null,
            offline,
            mode,
            WatchedRunIds: FrozenSet<long>.Empty,
            Eta: FrozenDictionary<long, EtaInfo>.Empty,
            CompletedDurations: FrozenDictionary<long, TimeSpan>.Empty,
            PullRequestNumbers: FrozenDictionary<long, IReadOnlyList<int>>.Empty)
        {
            Cancelling = rows.Where(row => row.Cancelling).ToFrozenDictionary(row => row.Id, _ => new CancellingInfo(Start, ForceSent: false)),
        };

        return new
        {
            rows = rows.Select(row => new
            {
                id = row.Id, number = row.Number, attempt = row.Attempt, status = row.Status, conclusion = row.Conclusion, title = row.Title,
                workflow = row.Workflow, branch = row.Branch, failure = row.Failure, cancelling = row.Cancelling, startedAt = Ticks(row.StartedAt),
            }).ToArray(),
            state = state.ToString(),
            auth = auth.ToString(),
            mode = mode.ToString(),
            issues,
            counts,
            offline,
            snapshotAt = Ticks(snapshotAt),
            pausedUntil = Ticks(pausedUntil),
            lastSuccess = Ticks(lastSuccess),
            json = StatusJson.Serialize(MonitorEngine.BuildStatusPayload(snapshot, "0.4.1+dcf27ad", snapshotAt, pausedUntil, lastSuccess)),
        };
    }

    private static RunRow Row(long id, int number, int attempt, string? status, string? conclusion, string title, string workflow, string? branch,
        bool failure, DateTimeOffset? startedAt)
    {
        var repo = new RepoInfo(2001, "octo-org/sample-app", "sample-app", 3001, "octo-org", "Organization",
            IsPrivate: false, IsFork: false, IsArchived: false, IsDisabled: false, "main", "https://github.com/octo-org/sample-app", Start, RepoCategory.Organization);
        var run = new RunInfo(id, 2001, 161335, "CI", ".github/workflows/ci.yml", number, attempt, title, "push", status, conclusion, branch,
            "dcf27ad0c1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6", 2001, "octo-org/sample-app", "https://github.com/octo-org/sample-app", 1001, "alice", "alice", [],
            startedAt, Start, Start, $"https://github.com/octo-org/sample-app/actions/runs/{id}");
        return new RunRow(run, repo, RunStateMapper.Map(run), workflow, failure);
    }

    /// <summary>UTC 的 tick 與時差（分鐘）。</summary>
    private static long[]? Ticks(DateTimeOffset? value) => value is { } at ? [at.UtcTicks, (long)at.Offset.TotalMinutes] : null;

    private static T Any<T>(Random random) where T : struct, Enum => Pick(random, Enum.GetValues<T>());

    private static T Pick<T>(Random random, IReadOnlyList<T> values) => values[random.Next(values.Count)];

    private static bool Flag(Random random) => random.Next(2) == 1;

    private static DateTimeOffset Time(Random random) =>
        Start.AddSeconds(random.Next(100_000)).AddTicks(Pick(random, Fractions)).ToOffset(TimeSpan.FromMinutes(Pick(random, Offsets)));
}
