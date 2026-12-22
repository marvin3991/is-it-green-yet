using IsItGreenYet.Cli;
using IsItGreenYet.Core;
using IsItGreenYet.Core.Data;
using IsItGreenYet.Core.Status;

namespace IsItGreenYet.Golden;

/// <summary>
/// 整個命令列執行一次：同一份狀態表、時間與 App 的反應，比退出碼、stdout、stderr 與動作的順序。
/// 時間落在各個門檻的前後一個 tick；<c>--refresh</c> 的每次等待之後可以換一列。
/// </summary>
internal sealed class CliRunGolden : IGolden
{
    private const int Seed = 20261226;
    private const int StatusCases = 90;
    private const int RefreshCases = 60;
    private const string CliVersion = "0.4.1+abc";

    private static readonly DateTimeOffset Now = new(2026, 10, 29, 2, 0, 5, 250, TimeSpan.Zero);
    private static readonly string[] StatusArgs = ["status", "--json"];
    private static readonly string[] RefreshArgs = ["status", "--refresh", "--json"];
    private static readonly string[] Overalls = ["failure", "in_progress", "success", "no_data"];
    private static readonly string[] UnknownOveralls = ["unknown", "Success", "", "no data"];
    private static readonly long[] AroundThreshold = [-10_000_000, -1, 0, 1, 10_000_000];

    public string Name => "cli_run";

    public IEnumerable<object> Lines()
    {
        using var bench = new Bench();
        foreach (var args in new string[][]
                 {
                     [], ["--help"], ["notices"], ["status"], ["--json"], ["status", "--json", "--json"], ["status", "--json", ""], ["Status", "--json"], ["--help", "--help"], ["notices", "x"], ["狀態"],
                 })
        {
            yield return bench.Run(args, row: null);
        }

        // 沒有資料列：讀不到就照 §10.6 的第 5 列。
        yield return bench.Run(StatusArgs, row: null);
        yield return bench.Run(RefreshArgs, row: null);

        var random = new Random(Seed);
        for (var index = 0; index < StatusCases; index++)
        {
            yield return bench.Run(StatusArgs, Row(random));
        }

        foreach (var probe in Enum.GetValues<AppProbe>())
        {
            foreach (var signal in Enum.GetValues<SignalOpen>())
            {
                yield return bench.Run(RefreshArgs, Row(random), probe, signal, [Row(random) with { RefreshDoneSeq = 99 }]);
            }
        }

        for (var index = 0; index < RefreshCases; index++)
        {
            var first = Row(random);
            var polls = Enumerable.Range(0, random.Next(1, 6)).Select(_ => random.Next(3) == 0 ? null : Next(random, first)).ToList();

            // 最後一定讓它結束：做完，或寫下結束時間。
            polls.Add(random.Next(4) == 0
                ? first with { StoppedAt = Now, HeartbeatAt = Now }
                : first with { RefreshDoneSeq = Math.Max(first.RefreshStartedSeq, first.RefreshDoneSeq) + 1 + random.Next(2), RefreshPartial = random.Next(2) == 0 });
            yield return bench.Run(RefreshArgs, first, AppProbe.Running, SignalOpen.Opened, polls);
        }

        // 一直不結束：心跳沒動過等到 180 秒，動過一次等到 210 秒。
        var usable = Row(random) with { StatusJson = Json(random, "success", signedIn: true, apiVersionError: false, Now), HeartbeatAt = Now, StoppedAt = null };
        yield return bench.Run(RefreshArgs, usable, AppProbe.Running, SignalOpen.Opened, []);
        yield return bench.Run(RefreshArgs, usable, AppProbe.Running, SignalOpen.Opened, [null, usable with { HeartbeatAt = Now.AddTicks(1) }]);
        yield return bench.Run(RefreshArgs, usable with { StatusJson = "{" }, AppProbe.Running, SignalOpen.Opened, [usable with { HeartbeatAt = Now.AddTicks(-1), StatusJson = "[" }]);
    }

    /// <summary>App 之後寫的一列：心跳、結束時間與序號各自可能變。</summary>
    private static StatusSnapshotRow Next(Random random, StatusSnapshotRow first) => first with
    {
        HeartbeatAt = random.Next(2) == 0 ? first.HeartbeatAt : Now.AddSeconds(random.Next(-5, 5)),
        RefreshStartedSeq = first.RefreshStartedSeq + random.Next(2),
        RefreshDoneSeq = first.RefreshDoneSeq + (random.Next(4) == 0 ? 1 : 0),
    };

    private static StatusSnapshotRow Row(Random random)
    {
        var heartbeat = random.Next(3) > 0 ? Now : Now - Tuning.StatusHeartbeatStale + TimeSpan.FromTicks(Pick(random, AroundThreshold));
        var updated = random.Next(8) == 0 ? (DateTimeOffset?)null : random.Next(2) == 0 ? Now : Now - Tuning.StaleDataThreshold + TimeSpan.FromTicks(Pick(random, AroundThreshold));
        var json = Json(random, Pick(random, random.Next(20) == 0 ? UnknownOveralls : Overalls), random.Next(8) switch { 0 => null, 1 => false, _ => true }, random.Next(8) == 0, updated);
        var started = random.Next(10);
        return new StatusSnapshotRow(
            Now, heartbeat, random.Next(10) == 0 ? Now.AddTicks(-random.Next(3)) : null, random.Next(8) == 0 ? "版本 <1>" : "0.4.1+def",
            random.Next(40) switch { 0 => json[..^1], 1 => "null", 2 => json.Replace("\"runs\":[", "\"runs\":[null,", StringComparison.Ordinal), _ => json },
            started, started - random.Next(2), random.Next(2) == 0);
    }

    private static string Json(Random random, string overall, bool? signedIn, bool apiVersionError, DateTimeOffset? updated) => StatusJson.Serialize(new StatusPayload(
        "0.4.1+ghi", Now.AddTicks(-random.Next(3)), overall, signedIn, apiVersionError, "auto", new StatusCounts(random.Next(3), random.Next(3)), random.Next(2), random.Next(2),
        new StatusConnection(random.Next(2) == 0, random.Next(2) == 0 ? Now : null, random.Next(2) == 0), updated,
        random.Next(3) == 0 ? [new StatusRun("o/r", "建置", 1, 2, 3, "標題 & 😀", null, "push", null, "", "pending", true, Now, "https://github.com/o/r?a=1&b=2")] : []));

    private static T Pick<T>(Random random, IReadOnlyList<T> values) => values[random.Next(values.Count)];

    /// <summary>一個資料庫檔案重複用：每次執行前換掉（或刪掉）那一列。</summary>
    private sealed class Bench : IDisposable
    {
        private readonly string _root = Directory.CreateTempSubdirectory("iigy-golden-").FullName;
        private readonly CacheRepository _cache;

        public Bench()
        {
            DatabaseInitializer.Ensure(DatabasePath);
            _cache = new CacheRepository(DatabasePath);
        }

        private string DatabasePath => Path.Combine(_root, "cache.db");

        public object Run(string[] args, StatusSnapshotRow? row, AppProbe probe = AppProbe.Running, SignalOpen signal = SignalOpen.Opened, IReadOnlyList<StatusSnapshotRow?>? polls = null)
        {
            Execute("DELETE FROM status_snapshot;");
            if (row is not null)
            {
                _cache.SaveStatusSnapshot(row);
            }

            var time = new SteppedTime(Now);
            var events = new List<string>();
            var delays = 0;
            using var stdout = new StringWriter();
            using var stderr = new StringWriter();
            using var raw = new MemoryStream();
            var environment = new CliEnvironment(
                time, DatabasePath, CliVersion,
                () =>
                {
                    events.Add("probe");
                    return probe;
                },
                () =>
                {
                    events.Add("open");
                    return (signal, signal == SignalOpen.Opened ? new Signal(events) : null);
                },
                (delay, _) =>
                {
                    time.Advance(delay);
                    if (polls is not null && delays < polls.Count && polls[delays] is { } next)
                    {
                        _cache.SaveStatusSnapshot(next);
                    }

                    delays++;
                    return Task.CompletedTask;
                },
                () => "聲明\r\n", () => raw);
            var exitCode = CliApp.RunAsync(args, stdout, stderr, environment, CancellationToken.None).GetAwaiter().GetResult();
            return new
            {
                args, row = Describe(row), probe = probe.ToString(), signal = signal.ToString(), polls = polls?.Select(Describe).ToArray(),
                exitCode, stdout = stdout.ToString(), stderr = stderr.ToString(), raw = System.Text.Encoding.UTF8.GetString(raw.ToArray()), events, delays,
            };
        }

        public void Dispose()
        {
            Microsoft.Data.Sqlite.SqliteConnection.ClearAllPools();
            Directory.Delete(_root, recursive: true);
        }

        private void Execute(string sql)
        {
            using var connection = new Microsoft.Data.Sqlite.SqliteConnection("Data Source=" + DatabasePath);
            connection.Open();
            using var command = connection.CreateCommand();
            command.CommandText = sql;
            command.ExecuteNonQuery();
        }

        private static object? Describe(StatusSnapshotRow? row) => row is null ? null : new
        {
            times = new[] { row.WrittenAt.UtcTicks, row.HeartbeatAt.UtcTicks }, stopped = row.StoppedAt?.UtcTicks, version = row.AppVersion, json = row.StatusJson,
            seq = new[] { row.RefreshStartedSeq, row.RefreshDoneSeq }, partial = row.RefreshPartial,
        };
    }

    private sealed class Signal(List<string> events) : IRefreshSignal
    {
        public void Set() => events.Add("set");

        public void Dispose() => events.Add("dispose");
    }

    private sealed class SteppedTime(DateTimeOffset now) : TimeProvider
    {
        private TimeSpan _elapsed;

        public override long TimestampFrequency => TimeSpan.TicksPerSecond;

        public void Advance(TimeSpan delta) => _elapsed += delta;

        public override DateTimeOffset GetUtcNow() => now + _elapsed;

        public override long GetTimestamp() => _elapsed.Ticks;
    }
}
