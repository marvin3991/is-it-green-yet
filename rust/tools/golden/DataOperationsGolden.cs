using System.Globalization;
using System.Text.Json.Nodes;
using IsItGreenYet.Core;
using IsItGreenYet.Core.Data;
using IsItGreenYet.Core.GitHub;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Notifications;
using Microsoft.Data.Sqlite;

namespace IsItGreenYet.Golden;

/// <summary>
/// 對 cache.db 做一連串操作，比對每一次讀到的內容、最後的查詢結果與每張表的每一列。
/// </summary>
/// <remarks>
/// 設定環境變數 IIGY_GOLDEN_DB_DIR 時另外檢查兩個版本能接著用對方的檔案：每一組做到一半，把當下的檔案（含還沒寫回主檔的 WAL，
/// 等於程式突然結束）存成那個資料夾裡的 csharp-N.db；如果有 Rust 版存的 rust-N.db，後半段改在那個檔案上做。
/// 不管有沒有接手，輸出都要和版本庫裡的一模一樣。由 Rust 的測試 <c>兩個版本接著用對方的資料庫</c> 呼叫。
/// </remarks>
internal sealed class DataOperationsGolden : IGolden
{
    private const int Scenarios = 34;
    private const int OperationsPerScenario = 26;
    private const int Half = OperationsPerScenario / 2;

    public string Name => "data_operations";

    public IEnumerable<object> Lines()
    {
        var exchange = Environment.GetEnvironmentVariable("IIGY_GOLDEN_DB_DIR");
        for (var number = 0; number < Scenarios; number++)
        {
            yield return Scenario(number, exchange);
        }
    }

    private static JsonObject Scenario(int number, string? exchange)
    {
        var inputs = new Inputs(number);
        using var workspace = new DataWorkspace();
        File.WriteAllBytes(workspace.Database, DataWorkspace.EmptyDatabase);
        var time = new DataTime(Inputs.Start);
        var repository = new CacheRepository(workspace.Database, time);

        var operations = new JsonArray();
        for (var index = 0; index < OperationsPerScenario; index++)
        {
            if (index == Half && exchange is not null)
            {
                Copy(workspace.Database, Path.Combine(exchange, $"csharp-{number}.db"));
                SqliteConnection.ClearAllPools();
                var other = Path.Combine(exchange, $"rust-{number}.db");
                if (File.Exists(other))
                {
                    Copy(other, workspace.Database);
                    // 刪掉代表真的接手了。
                    File.Delete(other);
                }
            }

            var (call, run) = inputs.Next(time);
            var operation = new JsonObject { ["do"] = call };
            if (DataJson.Try(() => run(repository)) is { } got)
            {
                operation["got"] = got;
            }

            operations.Add(operation);
        }

        return new JsonObject
        {
            ["half"] = Half,
            ["operations"] = operations,
            ["reads"] = Reads(repository),
            ["tables"] = DataJson.Dump(workspace.Database),
        };
    }

    /// <summary>主檔與 WAL；目的地原本的附屬檔要先刪掉。-shm 不必複製，開啟時會重建。</summary>
    private static void Copy(string from, string to)
    {
        foreach (var suffix in new[] { "", "-wal", "-shm" })
        {
            File.Delete(to + suffix);
        }

        foreach (var suffix in new[] { "", "-wal" })
        {
            if (File.Exists(from + suffix))
            {
                // 連線可能還開著檔案，要和 SQLite 一樣允許別人讀寫才打得開。
                using var source = new FileStream(from + suffix, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
                using var target = new FileStream(to + suffix, FileMode.CreateNew);
                source.CopyTo(target);
            }
        }
    }

    /// <summary>每一種查詢各做一次。</summary>
    private static JsonObject Reads(CacheRepository repository)
    {
        var reads = new JsonObject
        {
            ["account"] = DataJson.Try(repository.GetAccount),
            ["repos"] = DataJson.Try(() => repository.GetRepos().Select(repo => repo.Id).ToList()),
            ["states"] = DataJson.Try(repository.GetRepoStates),
            ["overrides"] = DataJson.Try(repository.GetOverrides),
            ["watched"] = DataJson.Try(repository.GetWatched),
            ["reruns"] = DataJson.Try(() => repository.GetPendingReruns()),
            ["snapshot"] = DataJson.Try(repository.GetStatusSnapshot),
        };
        foreach (var repoId in Inputs.RepoIds)
        {
            // 內容已經在 tables 裡，這裡看的是哪幾筆、什麼順序。
            reads["repo " + repoId.ToString(CultureInfo.InvariantCulture)] = new JsonArray(
                DataJson.Try(() => repository.GetRuns(repoId).Select(run => run.Id).ToList()),
                DataJson.Try(() => (System.Collections.IDictionary)repository.GetAttempts(repoId).ToDictionary(pair => pair.Key, pair => pair.Value.Select(attempt => attempt.Attempt).ToList())),
                DataJson.Try(() => repository.GetWorkflows(repoId).Select(workflow => workflow.Id).ToList()),
                DataJson.Try(() => repository.GetPullRequests(repoId).Select(pullRequest => pullRequest.Number).ToList()),
                DataJson.Try(() => repository.GetDurationSamples(repoId, Inputs.WorkflowIds[0])));
        }

        return reads;
    }

    /// <summary>固定的亂數產生的操作。值故意挑兩個版本容易不一樣的：非 ASCII、NUL、上下限、各種時差、剛好在界線上的時間。</summary>
    private sealed class Inputs(int seed)
    {
        public static readonly DateTimeOffset Start = new(2026, 10, 24, 2, 0, 0, TimeSpan.Zero);

        /// <summary>1 與 10 的十進位開頭相同，刪快取時不可以混在一起。</summary>
        public static readonly long[] RepoIds = [1, 10, long.MaxValue];

        public static readonly long[] WorkflowIds = [7, long.MinValue];

        private static readonly long[] RunIds = [0, 5, 6, 7, 8, 9, 9_007_199_254_740_993, long.MaxValue, long.MinValue];

        private static readonly string[] Texts =
            ["", "a", "A", "é", "É", "中文", "\U0001F680x", "～", "%", "_", "a\0b", "it's \"q\"", " x ", "\uFEFFb", "l1\nl2\r\n", "\u0130i\u0307", "\\", "nul\u0001"];

        private static readonly string[] FullNames = ["b/a", "B/A", "a/B", "\u00C4/x", "\u00E4/X", "_x/y", "中/文", "a/b_c", "a/bxc", "a/b", "a/b-v2", "\U0001F680/r", "～/r", "o/100%"];

        private static readonly string?[] Statuses = [null, "", "queued", "in_progress", "waiting", "completed", "completed", "completed", "COMPLETED", "requested", "未知"];

        private static readonly string?[] Conclusions = [null, "", "success", "failure", "timed_out", "cancelled", "skipped", "action_required", "stale", "startup_failure", "Success", "未知"];

        private static readonly TimeSpan[] Offsets = [TimeSpan.Zero, TimeSpan.Zero, TimeSpan.FromHours(8), new(-3, -30, 0), TimeSpan.FromHours(14), TimeSpan.FromHours(-14)];

        private static readonly long[] DurationTicks = [0, 1, -1, 3, 1_234_567, 10_000_001, 999_999_999, 36_000_000_001, 864_000_000_007, long.MaxValue, long.MinValue, 9_007_199_254_740_993];

        private readonly Random _random = new(seed);

        public (JsonArray Call, Func<CacheRepository, object?> Run) Next(DataTime time)
        {
            switch (_random.Next(30))
            {
                case 0:
                    time.Now += TimeSpan.FromTicks(_random.NextInt64(TimeSpan.TicksPerDay));
                    return Call("time", _ => null, time.Now);
                case 1:
                    var account = new AccountInfo(Id(), Text());
                    return Call("save_account", repository => Done(() => repository.SaveAccount(account)), account);
                case 2 or 3 or 4:
                    var repos = List(3, Repo);
                    var entries = List(2, () => Cache());
                    var permissions = _random.Next(3) == 0 ? null : new RepoPermissionsUpdate(Pick<long>([42, 43]), RepoIds.Where(_ => _random.Next(3) > 0).ToDictionary(id => id, _ => Pick<bool?>([true, false, null])));
                    return Call("upsert_repos", repository => Done(() => repository.UpsertRepos(repos, entries, permissions)), repos, entries, permissions);
                case 5:
                    var deleted = Pick(RepoIds);
                    return Call("delete_repo", repository => Done(() => repository.DeleteRepo(deleted)), deleted);
                case 6 or 7:
                    var state = new RepoState(Pick(RepoIds), Maybe(Int), Maybe(Int), MaybeTime(), MaybeText(), MaybeText(), MaybeTime(), Int(), MaybeTime());
                    return Call("save_repo_state", repository => Done(() => repository.SaveRepoState(state)), state);
                case 8:
                    var overridden = Id();
                    var value = new RepoOverride(Flag(), Flag());
                    return Call("set_override", repository => Done(() => repository.SetOverride(overridden, value)), overridden, value);
                case 9 or 10:
                    var workflowRepo = Pick(RepoIds);
                    var workflows = List(4, () => new WorkflowInfo(_random.Next(30) == 0 ? 99 : workflowRepo, _random.Next(6), Text(), Text(), Text(), Text()));
                    var workflowCache = MaybeCache();
                    return Call("replace_workflows", repository => Done(() => repository.ReplaceWorkflows(workflowRepo, workflows, workflowCache)), workflowRepo, workflows, workflowCache);
                case 11 or 12 or 13 or 14 or 15 or 16:
                    var runRepo = Pick(RepoIds);
                    var runs = List(4, () => Run(_random.Next(30) == 0 ? 99 : runRepo));
                    var isLatestPage = Flag();
                    var runCache = MaybeCache();
                    return Call("save_runs_page", repository => Done(() => repository.SaveRunsPage(runRepo, runs, isLatestPage, runCache)), runRepo, runs, isLatestPage, runCache);
                case 17:
                    var gone = Pick(RunIds);
                    return Call("mark_run_gone", repository => Done(() => repository.MarkRunGone(gone)), gone);
                case 18 or 19:
                    // 一次加很多筆，超過保留的上限才看得出剔除的是哪幾筆。
                    var (sampleRepo, first, count, duration, completedAt) = (Pick(RepoIds), _random.Next(100), _random.Next(1, Tuning.DurationSamplesKept + 5), Duration(), Time());
                    return Call("add_duration_samples", repository => Done(() =>
                    {
                        for (var index = 0; index < count; index++)
                        {
                            // 完成時間三筆一組相同，順序由 run_id、attempt 決定；attempt 大的先加，才看得出不是照加入的先後。
                            repository.AddDurationSample(first + index / 2, 1 - index % 2, sampleRepo, WorkflowIds[0], duration, completedAt.AddTicks(index / 3));
                        }
                    }), sampleRepo, first, count, duration, completedAt);
                case 20 or 21:
                    var pullRepo = Pick(RepoIds);
                    var pulls = List(4, () => new PullRequestInfo(_random.Next(30) == 0 ? 99 : pullRepo, Int(), Maybe(Id), MaybeText(), Text(), Text(), Text()));
                    var pullCache = MaybeCache();
                    return Call("replace_pull_requests", repository => Done(() => repository.ReplacePullRequests(pullRepo, pulls, pullCache)), pullRepo, pulls, pullCache);
                case 22:
                    var (seedRepo, sha, seedAt) = (Pick(RepoIds), Text(), Time());
                    return Call("mark_pr_seed_checked", repository =>
                    {
                        repository.MarkPrSeedChecked(seedRepo, sha, seedAt);
                        return new[] { repository.PrSeedChecked(seedRepo, sha), repository.PrSeedChecked(seedRepo, sha + "x") };
                    }, seedRepo, sha, seedAt);
                case 23:
                    var (watchedRun, watched) = (Pick(RunIds), _random.Next(3) > 0);
                    return Call("set_watched", repository => Done(() => repository.SetWatched(watchedRun, watched)), watchedRun, watched);
                case 24:
                    var entry = Cache();
                    return Call("put_cache", repository =>
                    {
                        repository.PutCache(entry);
                        return repository.Get(entry.Url);
                    }, entry);
                case 25:
                    var prefix = Pick(["/repos/a/b", "/repos/a/b_c/", "https://api.github.com/", "/", "", "中", "\U0001F680", "a\0", "/repos/O/100%"]);
                    return Call("delete_cache_for_prefix", repository => Done(() => repository.DeleteCacheForPrefix(prefix)), prefix);
                case 26:
                    var (notifiedRun, attempt, conclusion, kind, suppressed, at) = (Pick(RunIds), _random.Next(1, 3), Pick(["success", "failure", "Success", ""]), Pick<NotificationKind?>([null, NotificationKind.TrackedFailure, NotificationKind.MyRunSucceeded, NotificationKind.WatchedRunDone]), Flag(), Time());
                    return Call("add_notified", repository =>
                    {
                        repository.Add(notifiedRun, attempt, conclusion, kind, suppressed, at);
                        return new[] { repository.Contains(notifiedRun, attempt, conclusion), repository.Contains(notifiedRun, attempt, conclusion + " ") };
                    }, notifiedRun, attempt, conclusion, kind, suppressed, at);
                case 27:
                    var rerun = new PendingRerun(Pick(RunIds), Pick(RepoIds), Int(), Time(), Flag());
                    return Call("upsert_pending_rerun", repository => Done(() => repository.UpsertPendingRerun(rerun)), rerun);
                case 28:
                    var row = new StatusSnapshotRow(Time(), Time(), MaybeTime(), Text(), Text(), Id(), Id(), Flag());
                    return Call("save_status_snapshot", repository => Done(() => repository.SaveStatusSnapshot(row)), row);
                default:
                    var cleanupAt = time.Now.ToOffset(Pick(Offsets));
                    var kept = RunIds.Where(_ => _random.Next(4) == 0).ToHashSet();
                    return Call("cleanup", repository => Done(() => repository.Cleanup(cleanupAt, kept)), cleanupAt, kept);
            }
        }

        private static (JsonArray Call, Func<CacheRepository, object?> Run) Call(string name, Func<CacheRepository, object?> run, params object?[] arguments) =>
            (new JsonArray([name, .. arguments.Select(DataJson.Show)]), run);

        private static object? Done(Action write)
        {
            write();
            return null;
        }

        private RepoInfo Repo()
        {
            var fullName = Pick(FullNames);
            return new RepoInfo(Pick(RepoIds), fullName, fullName.Split('/')[1], Id(), fullName.Split('/')[0], "User", Flag(), Flag(), Flag(), Flag(), Text(), Text(), MaybeTime(), Pick([RepoCategory.Own, RepoCategory.Organization, RepoCategory.Collaborator]));
        }

        private RunInfo Run(long repoId) => new(
            Pick(RunIds), repoId, Pick(WorkflowIds), MaybeText(), Text(), Int(), _random.Next(1, 4), Text(), "push", Pick(Statuses), Pick(Conclusions), MaybeText(), Text(), Id(), MaybeText(), MaybeText(),
            Maybe(Id), MaybeText(), MaybeText(), List(4, () => Pick([1, 2, 3, 40, -5, int.MaxValue, int.MinValue])), MaybeTime(), RunTime(), Time(), Text());

        private HttpCacheEntry Cache()
        {
            var url = _random.Next(25) == 0
                ? " "
                : Pick(["", Tuning.ApiBaseUrl]) + Pick(["/user", "/user/repos?page=2", $"/repos/{Pick(FullNames)}/actions/runs?per_page=30", $"/repositories/{Pick(RepoIds)}/pulls?page=2", "/中\0文"]);
            return new HttpCacheEntry(url, MaybeText(), MaybeText(), _random.Next(4) == 0 ? null : List(3, Id));
        }

        private HttpCacheEntry? MaybeCache() => Flag() ? Cache() : null;

        /// <summary>剛好滿保留期、差一個 tick、早就過期、最近的，都要有。</summary>
        private DateTimeOffset RunTime() =>
            (Start.AddDays(-Tuning.RunRetentionDays) + Pick([TimeSpan.Zero, TimeSpan.FromTicks(-1), TimeSpan.FromTicks(1), TimeSpan.FromDays(-30), TimeSpan.FromDays(60), TimeSpan.FromDays(91)])).ToOffset(Pick(Offsets));

        private DateTimeOffset Time() => _random.Next(12) switch
        {
            0 => DateTimeOffset.MinValue,
            1 => DateTimeOffset.MaxValue,
            _ => (Start + TimeSpan.FromTicks(_random.NextInt64(-TimeSpan.TicksPerDay, TimeSpan.TicksPerDay))).ToOffset(Pick(Offsets)),
        };

        private DateTimeOffset? MaybeTime() => Flag() ? Time() : null;

        private TimeSpan Duration() => _random.Next(3) == 0 ? TimeSpan.FromTicks(Pick(DurationTicks)) : TimeSpan.FromTicks(_random.NextInt64(TimeSpan.TicksPerHour));

        private long Id() => Pick([0, 1, 42, 9001, 9_007_199_254_740_993, -1, long.MaxValue, long.MinValue]);

        private int Int() => Pick([0, 1, 2, 77, -1, int.MaxValue, int.MinValue]);

        private string Text() => Pick(Texts);

        private string? MaybeText() => _random.Next(3) == 0 ? null : Text();

        private bool Flag() => _random.Next(2) == 0;

        private T? Maybe<T>(Func<T> next) where T : struct => _random.Next(3) == 0 ? null : next();

        private T Pick<T>(T[] values) => values[_random.Next(values.Length)];

        private List<T> List<T>(int max, Func<T> next) => [.. Enumerable.Range(0, _random.Next(max + 1)).Select(_ => next())];
    }
}
