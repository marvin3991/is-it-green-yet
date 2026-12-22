using IsItGreenYet.Core;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.GitHub;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Polling;

namespace IsItGreenYet.Golden;

/// <summary>只有單調時鐘的時間來源：排程器只看它。</summary>
internal sealed class EngineGoldenTime : TimeProvider
{
    public long Ticks { get; set; } = TimeSpan.TicksPerDay;

    public override long TimestampFrequency => TimeSpan.TicksPerSecond;

    public override long GetTimestamp() => Ticks;
}

/// <summary>PollScheduler：固定種子的操作序列，每個操作記下參數與回傳值。</summary>
internal sealed class PollSchedulerGolden : IGolden
{
    private const int Sequences = 60;
    private const int Operations = 45;

    /// <summary>延遲與推進的時間：負值、0、老化每一級的前後、很長而不能溢位的值。</summary>
    private static readonly long[] Spans =
    [
        long.MinValue, -1, 0, 1, TimeSpan.TicksPerSecond, 15 * TimeSpan.TicksPerSecond, 30 * TimeSpan.TicksPerSecond,
        (60 * TimeSpan.TicksPerSecond) - 1, 60 * TimeSpan.TicksPerSecond, (60 * TimeSpan.TicksPerSecond) + 1,
        120 * TimeSpan.TicksPerSecond, 300 * TimeSpan.TicksPerSecond, 420 * TimeSpan.TicksPerSecond, TimeSpan.TicksPerHour, long.MaxValue,
    ];

    /// <summary>推進時間用的最大值：再大單調時鐘就會溢位。</summary>
    private const long MaxAdvance = TimeSpan.TicksPerHour;

    public string Name => "engine_poll_scheduler";

    public IEnumerable<object> Lines()
    {
        for (var seed = 0; seed < Sequences; seed++)
        {
            var random = new Random(seed);
            var time = new EngineGoldenTime();
            var scheduler = new PollScheduler(time);
            var steps = new List<object>();
            for (var index = 0; index < Operations; index++)
            {
                steps.Add(Step(random, time, scheduler));
            }

            yield return new { steps };
        }
    }

    private static object Step(Random random, EngineGoldenTime time, PollScheduler scheduler)
    {
        var target = Target(random);
        var priority = (RequestPriority)random.Next(Enum.GetValues<RequestPriority>().Length);
        var span = Spans[random.Next(Spans.Length)];
        switch (random.Next(14))
        {
            case 0 or 1 or 2:
                scheduler.Schedule(target, new TimeSpan(span), priority);
                return new { op = "schedule", target = Text(target), ticks = span, priority = (int)priority };

            case 3 or 4 or 5:
                scheduler.ScheduleNow(target, priority);
                return new { op = "now", target = Text(target), priority = (int)priority };

            case 6 or 7:
                var delta = Math.Clamp(span, 0, MaxAdvance);
                time.Ticks += delta;
                return new { op = "advance", ticks = delta };

            case 8 or 9:
                return new { op = "take", result = scheduler.TakeNextDue() is { } taken ? Text(taken) : null };

            case 10:
                return new
                {
                    op = "look",
                    target = Text(target),
                    next = scheduler.TimeUntilNextDue()?.Ticks,
                    due = scheduler.TimeUntilDue(target)?.Ticks,
                    priority = scheduler.PriorityOf(target) is { } known ? (int?)known : null,
                    contains = scheduler.Contains(target),

                    // 移除過之後 .NET 的 Dictionary 會把空格拿來重用，走訪順序不是排入順序，所以只比內容。
                    scheduled = scheduler.Scheduled.Select(Text).Order(StringComparer.Ordinal).ToArray(),
                };

            case 11:
                return new { op = "takeIfDue", target = Text(target), taken = scheduler.TryTakeIfDue(target) };

            case 12:
                scheduler.Remove(target);
                return new { op = "remove", target = Text(target) };

            default:
                var repoId = target.RepoId ?? 1;
                scheduler.RemoveRepo(repoId);
                return new { op = "removeRepo", repoId };
        }
    }

    private static PollTarget Target(Random random)
    {
        long repoId = random.Next(1, 4);
        return random.Next(9) switch
        {
            0 => new PollTarget(TargetKind.Probe),
            1 => new PollTarget(TargetKind.Probe, ItemId: 1),
            2 => new PollTarget(TargetKind.RepoList),
            3 or 4 => new PollTarget(TargetKind.Runs, repoId),
            5 => new PollTarget(TargetKind.PullRequests, repoId),
            6 or 7 => new PollTarget(TargetKind.RunDetail, repoId, random.Next(1, 4)),
            _ => new PollTarget(TargetKind.PullRequestSeed, repoId, Sha: random.Next(2) == 0 ? "aa" : "AA"),
        };
    }

    private static string Text(PollTarget target) => $"{(int)target.Kind}|{target.RepoId}|{target.ItemId}|{target.Sha}";
}

/// <summary>ActionRules.Evaluate：status × conclusion 的每一種組合，配上固定種子選出的其他條件。</summary>
internal sealed class ActionRulesGolden : IGolden
{
    private const int ContextsPerState = 6;

    private static readonly DateTimeOffset Now = new(2026, 10, 29, 2, 0, 0, TimeSpan.Zero);

    /// <summary>大小寫、頭尾空白與空字串都不等於那個值。</summary>
    private static readonly string?[] Statuses =
        [null, "", "queued", "in_progress", "waiting", "completed", "Completed", "completed ", "startup_failure", "brand_new"];

    private static readonly string?[] Conclusions =
        [null, "", "success", "failure", "Failure", "timed_out", "cancelled", "action_required", "startup_failure", "skipped", "brand_new"];

    private static readonly string?[] WorkflowStates = [null, "active", "active", "active", "Active", "disabled_manually", ""];

    private static readonly long[] Ages =
        [-1, 0, TimeSpan.TicksPerDay, (30 * TimeSpan.TicksPerDay) - 1, 30 * TimeSpan.TicksPerDay, (30 * TimeSpan.TicksPerDay) + 1];

    private static readonly int[] Attempts = [0, 1, 1, 1, 50, 51, int.MaxValue];

    public string Name => "engine_action_rules";

    public IEnumerable<object> Lines()
    {
        var random = new Random(1);
        foreach (var status in Statuses)
        {
            foreach (var conclusion in Conclusions)
            {
                for (var index = 0; index < ContextsPerState; index++)
                {
                    yield return Line(random, status, conclusion);
                }
            }
        }
    }

    private static object Line(Random random, string? status, string? conclusion)
    {
        var age = Ages[random.Next(Ages.Length)];
        var attempt = Attempts[random.Next(Attempts.Length)];
        var state = WorkflowStates[random.Next(WorkflowStates.Length)];
        var block = random.Next(4) == 0 ? (ActionBlock)random.Next(1, 7) : ActionBlock.None;
        var inFlight = random.Next(6) == 0;
        var rerunPending = random.Next(4) == 0;
        bool? forceSent = random.Next(3) switch { 0 => true, 1 => false, _ => null };
        var graceElapsed = random.Next(2) == 0;

        var created = Now - new TimeSpan(age);
        var run = new RunInfo(
            Id: 1, RepoId: 7, WorkflowId: 3, WorkflowName: null, Path: "", RunNumber: 1, RunAttempt: attempt, DisplayTitle: "", Event: "push",
            Status: status, Conclusion: conclusion, HeadBranch: null, HeadSha: "", HeadRepoId: 7, HeadRepoFullName: null, HeadRepoHtmlUrl: null,
            ActorId: null, ActorLogin: null, TriggeringActorLogin: null, PullRequestNumbers: [], RunStartedAt: null, CreatedAt: created,
            UpdatedAt: created, HtmlUrl: "");
        var workflow = state is null ? null : new WorkflowInfo(7, 3, "CI", "", state, "");
        var context = new ActionContext(block, inFlight, rerunPending, forceSent is { } sent ? new CancellingInfo(Now, sent) : null, graceElapsed);
        var actions = ActionRules.Evaluate(run, workflow, Now, context);
        return new
        {
            status,
            conclusion,
            age,
            attempt,
            state,
            block = block.ToString(),
            inFlight,
            rerunPending,
            forceSent,
            graceElapsed,
            finished = ActionRules.IsFinished(run),
            result = new object[]
            {
                actions.RepoId, actions.RunAttempt, actions.RerunFailedJobs.ToString(), actions.RerunAll.ToString(), actions.Cancel.ToString(),
                actions.ShowForceCancel, actions.ForceCancel.ToString(),
            },
        };
    }
}

/// <summary>EngineText：每個有參數的函式，兩種語言（只寫進 error.log 的只有中文）。</summary>
internal sealed class EngineTextGolden : IGolden
{
    private static readonly AppLanguage[] Languages = [AppLanguage.TraditionalChinese, AppLanguage.English];

    /// <summary>空的、各種空白（U+200B 不算空白）、像格式字串的內容、補充平面的字。</summary>
    private static readonly string?[] Texts =
        [null, "", " ", "\t\r\n", "\u3000", "\u00A0", "\u200B", "\uFEFF", "\u180E", "\u0085", "repo", "{0}", "{1} {", "actions=read", "失敗 \U0001F600"];

    private static readonly int[] Numbers = [0, 1, 2, -1, 11, 404, 502, 1000, 1234567, int.MaxValue, int.MinValue];

    public string Name => "engine_text";

    public IEnumerable<object> Lines()
    {
        foreach (var language in Languages)
        {
            foreach (var text in Texts)
            {
                yield return Line("offline", language, [text], EngineText.Offline(text, language));
                yield return Line("serverErrors", language, [text], EngineText.ServerErrors(text, language));
                yield return Line("primaryLimit", language, [text ?? ""], EngineText.PrimaryLimit(text ?? "", language));
                yield return Line("jobHeader", language, [text ?? "", "{0}"], EngineText.JobHeader(text ?? "", "{0}", language));
                foreach (var other in new[] { null, "  ", "scope" })
                {
                    yield return Line("needs", language, [text, other], EngineText.Forbidden(true, text, other, "不看", language));
                }

                yield return Line("denied", language, [text], EngineText.Forbidden(false, "不看", "不看", text, language));
            }

            foreach (var number in Numbers)
            {
                yield return Line("staleRepos", language, [number], EngineText.StaleRepos(number, language));
                yield return Line("logUnavailable", language, [number], EngineText.LogUnavailable(number, language));
                yield return Line("jobsUnavailable", language, [number], EngineText.JobsUnavailable(number, language));
                yield return Line("connectionFailed", language, [number], EngineText.ConnectionFailed(number, language));
                yield return Line("reposUnavailable", language, [number], EngineText.ReposUnavailable(number, language));
                yield return Line("secondary", language, [number, number % 2 == 0, "10:31"],
                    EngineText.SecondaryLimitWithoutRetryAfter(number, number % 2 == 0, "10:31", language));
                yield return Line("copied", language, [number, 0], EngineText.Copied(number, 0, language));
                yield return Line("copied", language, [1, number], EngineText.Copied(1, number, language));
                yield return Line("visibleRepos", language, [number, 3], EngineText.VisibleRepos(number, 3, language));
            }

            yield return Line("fixed", language, [], string.Join("|",
                EngineText.Unauthorized(language), EngineText.UnauthorizedFromEnvironment(language), EngineText.VersionError(language),
                EngineText.Deprecated(language), EngineText.UnexpectedError(language), EngineText.TrayUnauthorized(language),
                EngineText.TrayOffline(language), EngineText.TrayServerErrors(language), EngineText.TrayVersionError(language),
                EngineText.ProblemSeparator(language), EngineText.ActionsNotFound(language), EngineText.PullRequestsUnavailable(language),
                EngineText.NoFailedJobs(language), EngineText.NotLoggedIn(language), EngineText.RepoUnknown(language),
                EngineText.ScopesWithoutRepo(language), EngineText.SecondaryLimitWithRetryAfter("10:31", language),
                EngineText.ForbiddenBurst("10:31", language), EngineText.TrayRateLimited("10:31", language), EngineText.Paused("10:31", language),
                EngineText.ForbiddenBurstLog, EngineText.Separator));
        }

        foreach (var ticks in WaitTicks())
        {
            yield return Line("capped", AppLanguage.TraditionalChinese, [ticks], EngineText.RateLimitWaitCappedLog(new TimeSpan(ticks), "primary {0}"));
        }

        foreach (var kind in Enum.GetValues<TargetKind>())
        {
            var target = new PollTarget(kind, (int)kind % 2 == 0 ? null : 2001, 5, "abc");
            foreach (var text in new[] { null, "", "Bad {0}" })
            {
                yield return Line("target", AppLanguage.TraditionalChinese, [(int)kind, target.RepoId, (int)kind * 100, text],
                    EngineText.TargetErrorLog(target, "ServerError", (int)kind * 100, text));
            }
        }

        foreach (var action in Enum.GetValues<WriteAction>())
        {
            yield return Line("write", AppLanguage.TraditionalChinese, [(int)action, 502, null], EngineText.WriteErrorLog(action, "o/r", 502, null));
            yield return Line("write", AppLanguage.TraditionalChinese, [(int)action, 0, "x"], EngineText.WriteErrorLog(action, "o/r", 0, "x"));
        }

        foreach (var text in Texts)
        {
            yield return Line("badTag", AppLanguage.TraditionalChinese, [text], EngineText.UpdateCheckBadTagLog(text));
            yield return Line("badUrl", AppLanguage.TraditionalChinese, [text, null], EngineText.UpdateCheckBadUrlLog(text, null));
            yield return Line("badUrl", AppLanguage.TraditionalChinese, [null, text], EngineText.UpdateCheckBadUrlLog(null, text));
        }

        yield return Line("misc", AppLanguage.TraditionalChinese, [], string.Join("|", EngineText.UpdateCheckFailedLog("ParseError", 200),
            EngineText.UpdateCheckFailedLog("NetworkError", 0), EngineText.UpdateCheckBadCurrentLog("v?"), EngineText.DatabaseDiscardedLog(4096, 3)));
    }

    /// <summary>秒數的捨入：剛好一半、差一個 tick、.NET 只取 15 位有效數字會進位的大數、上下限。</summary>
    private static IEnumerable<long> WaitTicks()
    {
        const long Half = TimeSpan.TicksPerSecond / 2;
        foreach (var seconds in new[] { 0, 1, 2, 59, 4200, 4201, 1_000_000_000, 9_999_999_999, 99_999_999_999, 922_337_203_684 })
        {
            foreach (var extra in new[] { 0, 1, Half - 10_000, Half - 1000, Half - 100, Half - 10, Half - 1, Half, Half + 1, TimeSpan.TicksPerSecond - 1 })
            {
                yield return (seconds * TimeSpan.TicksPerSecond) + extra;
                yield return -((seconds * TimeSpan.TicksPerSecond) + extra);
            }
        }

        yield return long.MaxValue;
        yield return long.MinValue;
    }

    private static object Line(string function, AppLanguage language, object?[] args, string text) =>
        new { function, english = language == AppLanguage.English, args, text };
}
