using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Notifications;
using IsItGreenYet.Core.Tracking;
using static IsItGreenYet.Golden.LogicSamples;

namespace IsItGreenYet.Golden;

/// <summary>哪些完成觀察要通知，以及寫進 notified 的內容；同一個 planner 連續處理好幾批。</summary>
internal sealed class NotificationPlanGolden : IGolden
{
    private static readonly string?[] RunConclusions = ["success", "success", "failure", "failure", "timed_out", "cancelled", "action_required", null, "", " "];

    public string Name => "notifications_plan";

    public IEnumerable<object> Lines()
    {
        var random = new Random(12);
        for (var index = 0; index < 400; index++)
        {
            var status = random.Pick(Statuses);
            var conclusion = random.Pick(Conclusions);
            var run = Run with { RunAttempt = random.Next(1, 4), Status = status, Conclusion = conclusion };
            var previous = random.Chance(0.2) ? null : new RunAttemptRecord(run.Id, random.Next(1, 4), random.Pick(Statuses), random.Pick(Conclusions), null, Now);
            yield return new
            {
                attempt = run.RunAttempt,
                status,
                conclusion,
                previous = previous is null ? null : new object?[] { previous.Attempt, previous.Status, previous.Conclusion },
                isNew = NotificationPlanner.IsNewCompletion(previous, run),
            };
        }

        for (var index = 0; index < 220; index++)
        {
            var store = new RecordingStore();
            var planner = new NotificationPlanner(store);
            var batches = random.Many(2, () =>
            {
                var options = new NotificationOptions(random.Chance(0.8), random.Chance(0.8), random.Chance(0.8));
                long? me = random.Chance(0.2) ? null : 9;
                var observations = random.Many(5, () =>
                {
                    var run = Run with
                    {
                        Id = random.Next(1, 4),
                        RepoId = random.Next(1, 3),
                        RunAttempt = random.Next(1, 3),
                        Status = random.Chance(0.85) ? "completed" : random.Pick(["in_progress", "startup_failure"]),
                        Conclusion = random.Pick(RunConclusions),
                        ActorId = random.Pick<long?>([9, 9, 8, null]),
                        UpdatedAt = Now.AddTicks(random.Pick<long>([-1, 0, 1, 2])),
                    };
                    return new CompletionObservation(run, RunStateMapper.Map(run, AppLanguage.English), "o/r", random.Chance(0.5), random.Chance(0.25));
                });
                // 第 2 個 repo 的界線晚一個 tick。
                var planned = planner.Plan(observations, me, options, repoId => Now.AddTicks(repoId - 1), Now);
                return new
                {
                    options = new[] { options.TrackedFailure, options.MyRunSucceeded, options.WatchedRunDone },
                    me,
                    observations = observations.Select(o => new object?[]
                    {
                        o.Run.Id, o.Run.RepoId, o.Run.RunAttempt, o.Run.Status, o.Run.Conclusion, o.Run.ActorId, o.Run.UpdatedAt.UtcTicks - Now.UtcTicks, o.IsTracked, o.IsWatched,
                    }),
                    planned = planned.Select(p => new object?[] { p.Run.Id, p.Run.RunAttempt, p.Run.Conclusion, p.Kind.ToString() }),
                };
            });
            yield return new { batches, stored = store.Entries };
        }
    }

    private sealed class RecordingStore : INotifiedStore
    {
        public List<object?[]> Entries { get; } = [];

        public bool Contains(long runId, int runAttempt, string conclusion) =>
            Entries.Any(entry => (long)entry[0]! == runId && (int)entry[1]! == runAttempt && (string)entry[2]! == conclusion);

        public void Add(long runId, int runAttempt, string conclusion, NotificationKind? kind, bool suppressed, DateTimeOffset at) =>
            Entries.Add([runId, runAttempt, conclusion, kind?.ToString(), suppressed]);
    }
}

/// <summary>合併視窗、鎖定、新版本與文字：同一串操作之後，每一次送出的內容都相同。</summary>
internal sealed class NotificationQueueGolden : IGolden
{
    private static readonly TimeSpan FailureDuration = TimeSpan.FromSeconds(30);
    private static readonly TimeSpan SuccessDuration = TimeSpan.FromSeconds(7);

    private static readonly string?[] Texts = [null, "", " ", "CI", "  第一行\r\n第二行\n\n 第三行 ", "a\rb", "\u0085x\u2028y", "🚀 {0}", "\u3000\n\u3000"];

    private static readonly string[] Paths =
    [
        ".github/workflows/ci.yml", "", "ci.yml", "a/b/", "dynamic/dependabot/dependabot-updates", "a\\b.yml", "C:ci.yml", "C:\\x\\ci.yml", "1:ci.yml", "a:b/c:d", "x/C:ci.yml",
        ".github/workflows/ci.yml@refs/heads/main", " / x ",
    ];

    private static readonly string[] Urls = ["https://github.com/o/r/actions/runs/1", "https://github.com/o/r/actions/runs/2", "not a url", "", "http://evil.example/x"];

    // 操作的編號；其他數字見 Lines 的 switch。
    private const int Add = 0;
    private const int Lock = 20;
    private const int Unlock = 21;
    private const int Flush = 10;
    private const int LockedRound = 14;

    public string Name => "notifications_queue";

    public IEnumerable<object> Lines()
    {
        var random = new Random(13);
        for (var index = 0; index < 200; index++)
        {
            var time = new LogicClock(Now);
            var queue = new NotificationQueue(time);
            var steps = new List<object?[]>();
            var count = random.Next(5, 22);
            var script = new Queue<int>();
            for (var step = 0; step < count; step++)
            {
                if (script.Count == 0)
                {
                    // 「鎖定、加入、解鎖、送出」一輪隨機很難湊齊，排成固定的一串。
                    var next = random.Next(LockedRound + 1);
                    foreach (var operation in next == LockedRound ? [Lock, Add, Unlock, Flush] : new[] { next })
                    {
                        script.Enqueue(operation);
                    }
                }

                object? input = null;
                object? output = null;
                string name;
                switch (script.Dequeue())
                {
                    case <= 3:
                        name = "add";
                        var items = random.Many(random.Chance(0.15) ? 8 : 2, () => Planned(random));
                        queue.Add(items);
                        input = items.Select(item => new object?[]
                        {
                            item.Run.Id, item.Run.RunNumber, item.Run.RunAttempt, item.Run.Status, item.Run.Conclusion, item.Run.WorkflowName, item.Run.Path, item.Run.DisplayTitle, item.Run.HeadBranch, item.Run.ActorLogin,
                            item.Run.HtmlUrl, item.RepoFullName,
                        });
                        break;
                    case <= 5:
                        name = "advance";
                        var ticks = random.Pick<long>([1, 10_000_000, 19_999_999, 20_000_000]);
                        time.Advance(TimeSpan.FromTicks(ticks));
                        input = ticks;
                        break;
                    case (6 or Lock or Unlock) and var operation:
                        name = "lock";
                        var locked = operation == 6 ? random.Chance(0.5) : operation == Lock;
                        queue.SetLocked(locked);
                        input = locked;
                        break;
                    case 7:
                        name = "notice";
                        var version = random.Pick(["0.3.0", "0.4.0"]);
                        queue.AddNotice(new UpdateNotice(version, new Uri($"https://github.com/o/r/releases/tag/v{version}")));
                        input = version;
                        break;
                    case 8:
                        name = random.Chance(0.5) ? "dismiss" : "drop";
                        if (name == "dismiss")
                        {
                            queue.Dismissed();
                        }
                        else
                        {
                            queue.DropNotice();
                        }

                        break;
                    case 9:
                        name = "take";
                        output = queue.TakeFlushedNotice()?.Version;
                        break;
                    default:
                        name = "flush";
                        // 大多先等滿合併視窗，不然多半送不出東西。
                        var wait = random.Chance(0.8);
                        if (wait)
                        {
                            time.Advance(TimeSpan.FromSeconds(2));
                        }

                        var language = random.Pick([AppLanguage.TraditionalChinese, AppLanguage.English]);
                        input = new object[] { wait, language.ToString() };
                        output = Brief(queue.TryFlush(FailureDuration, SuccessDuration, language));
                        break;
                }

                steps.Add([name, input, output]);
            }

            yield return new { steps };
        }
    }

    private static PlannedNotification Planned(Random random)
    {
        var id = random.Next(1, 12);
        var run = Run with
        {
            Id = id,
            RunNumber = id * 10,
            RunAttempt = random.Next(1, 3),
            Status = "completed",
            Conclusion = random.Pick(["success", "success", "failure", "timed_out", "cancelled", "neutral", "brand_new", null]),
            WorkflowName = random.Chance(0.5) ? "CI" : random.Pick(Texts),
            Path = random.Pick(Paths),
            DisplayTitle = random.Pick(Texts) ?? "",
            HeadBranch = random.Pick(Texts),
            ActorLogin = random.Pick(Texts),
            HtmlUrl = random.Pick(Urls),
        };
        return new PlannedNotification(run, RunStateMapper.Map(run, AppLanguage.English), random.Pick(["o/r", " o/r\n"]), NotificationKind.TrackedFailure);
    }

    /// <summary>C# 版沒有合法網址的行是 about:blank，Rust 版是 None：都寫成 null。</summary>
    private static object? Brief(ToastContent? toast) =>
        toast is null
            ? null
            : new object?[]
            {
                toast.Title, toast.Lines.Select(line => new object?[] { line.Text, Url(line.Url), line.Tone.ToString() }), toast.MoreText, toast.Tone.ToString(), toast.Duration.Ticks, Url(toast.OpenUrl),
            };

    private static string? Url(Uri? uri) => uri is null || uri.Scheme == "about" ? null : uri.AbsoluteUri;
}
