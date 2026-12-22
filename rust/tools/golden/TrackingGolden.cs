using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Tracking;
using static IsItGreenYet.Golden.LogicSamples;

namespace IsItGreenYet.Golden;

/// <summary>每一種 status × conclusion 的顯示狀態、類別、兩種語言的文字與原始值。</summary>
internal sealed class TrackingStateGolden : IGolden
{
    public string Name => "tracking_state";

    public IEnumerable<object> Lines()
    {
        string?[] odd = [" completed", "COMPLETED", "Success", "TIMED_OUT", .. OddTexts];
        foreach (var status in Statuses.Concat(odd).Distinct())
        {
            // 完成的狀態才看 conclusion，其他狀態配一個就夠。
            var conclusions = status == "completed" ? Conclusions.Concat(odd).Distinct() : [null, "failure"];
            foreach (var conclusion in conclusions)
            {
                var chinese = RunStateMapper.Map(status, conclusion, AppLanguage.TraditionalChinese);
                var english = RunStateMapper.Map(status, conclusion, AppLanguage.English);
                yield return new
                {
                    status,
                    conclusion,
                    display = chinese.Display.ToString(),
                    category = chinese.Category.ToString(),
                    raw = chinese.RawValue,
                    completed = chinese.IsCompleted,
                    labels = new[] { chinese.Label, english.Label, RunStateMapper.InLanguage(chinese, AppLanguage.English).Label },
                };
            }
        }
    }
}

/// <summary>哪些字元算空白（<c>string.IsNullOrWhiteSpace</c>）：整個移植都靠 <c>is_blank</c>。</summary>
internal sealed class BlankCharactersGolden : IGolden
{
    public string Name => "blank_characters";

    public IEnumerable<object> Lines() =>
        [new { blank = Enumerable.Range(0, 0x10000).Where(c => !char.IsSurrogate((char)c) && string.IsNullOrWhiteSpace(((char)c).ToString())).ToArray() }];
}

internal sealed class TrackingDurationGolden : IGolden
{
    private static readonly long[] Offsets =
        [0, 1, -1, 9_999_999, 10_000_000, 600_000_000, 1_200_000_001, 36_000_000_000, 864_000_000_000, 77_760_000_000_000, -600_000_000];

    private static readonly long[] Samples =
        [0, 1, 2, 3, -1, 10_000_000, 600_000_000, 600_000_001, 1_200_000_000, 36_000_000_000, long.MaxValue, long.MaxValue - 1, long.MinValue];

    public string Name => "tracking_duration";

    public IEnumerable<object> Lines()
    {
        var random = new Random(1);
        for (var index = 0; index < 500; index++)
        {
            // 大多用 in_progress：只有它會預估。
            var status = random.Chance(0.6) ? "in_progress" : random.Pick(Statuses);
            var conclusion = random.Pick(Conclusions);
            DateTimeOffset At() => Now.AddTicks(-random.Pick(Offsets));
            DateTimeOffset? started = random.Chance(0.2) ? null : At();
            var run = Run with { Status = status, Conclusion = conclusion, RunStartedAt = started, CreatedAt = At(), UpdatedAt = At() };
            var samples = random.Many(13, () => TimeSpan.FromTicks(random.Pick(Samples)));
            var eta = DurationEstimator.Estimate(run, samples, Now);
            yield return new
            {
                status,
                conclusion,
                started = started?.UtcTicks,
                created = run.CreatedAt.UtcTicks,
                updated = run.UpdatedAt.UtcTicks,
                samples = samples.Select(sample => sample.Ticks),
                completed = DurationEstimator.CompletedDuration(run)?.Ticks,
                median = DurationEstimator.Median(samples)?.Ticks,
                queued = DurationEstimator.QueuedDuration(run, Now).Ticks,
                eta = eta is null
                    ? null
                    : new object?[] { eta.Elapsed.Ticks, eta.Median?.Ticks, eta.Remaining?.Ticks, eta.Overrun?.Ticks, eta.Progress is { } progress ? Bits(progress) : null },
            };
        }
    }
}

/// <summary>追蹤鍵的判定與補抓候選。資料刻意擠在很少的 id、sha、時間上，才會常常同分。</summary>
internal sealed class TrackingEvaluateGolden : IGolden
{
    private static readonly string[] Shas = ["aaa", "bbb", "ccc", " "];
    private static readonly string[] Events = ["push", "pull_request", "pull_request_target", "schedule", "pull_reques", ""];
    private static readonly string?[] RunStatuses = ["completed", "completed", "completed", "in_progress", "queued", "waiting", null];
    private static readonly string?[] RunConclusions = ["success", "failure", "success", "failure", "cancelled", "timed_out", "action_required", null];

    public string Name => "tracking_evaluate";

    public IEnumerable<object> Lines()
    {
        var random = new Random(2);
        for (var index = 0; index < 380; index++)
        {
            // 只有兩個分支的那三分之一，「最新的 run」才常常 created_at 同分。
            string[] branches = (index % 3) switch
            {
                0 => Branches,
                1 => ["main", "feature/login"],
                _ => ["main", "feature/login", "～wave", "🚀launch"],
            };
            // 剛好 90 天、差一個 tick、未來。
            DateTimeOffset At() => Now.AddTicks(random.Pick<long>([0, -1, -1, -36_000_000_000, -36_000_000_000, 1, -90 * TimeSpan.TicksPerDay, -90 * TimeSpan.TicksPerDay - 1]));
            long RepoId() => random.Chance(0.05) ? 300 : Repo.Id;
            long HeadRepoId() => random.Chance(0.15) ? 200 : Repo.Id;

            var runs = random.Many(9, () => Run with
            {
                Id = random.Next(1, 9),
                RepoId = RepoId(),
                WorkflowId = random.Next(1, 4),
                RunNumber = random.Next(1, 4),
                RunAttempt = random.Next(1, 4),
                Event = random.Pick(Events),
                Status = random.Pick(RunStatuses),
                Conclusion = random.Pick(RunConclusions),
                HeadBranch = random.Chance(0.05) ? null : random.Pick(branches),
                HeadSha = random.Pick(Shas),
                HeadRepoId = HeadRepoId(),
                CreatedAt = At(),
                UpdatedAt = At(),
            });
            var attempts = Enumerable.Range(1, 8).Where(_ => random.Chance(0.5)).ToDictionary(id => (long)id, id =>
                (IReadOnlyList<RunAttemptRecord>)random.Many(4, () => new RunAttemptRecord(
                    random.Chance(0.05) ? 99 : id, random.Next(1, 4), random.Pick(RunStatuses), random.Pick(RunConclusions), null, At())));
            var workflows = random.Many(4, () => new WorkflowInfo(RepoId(), random.Next(1, 4), "", "", random.Chance(0.7) ? "active" : "disabled_manually", ""));
            var pullRequests = random.Chance(0.15)
                ? null
                : random.Many(4, () => new PullRequestInfo(RepoId(), random.Next(1, 5), random.Chance(0.1) ? null : HeadRepoId(), null, random.Pick(branches), random.Pick(Shas), ""));
            var defaultBranch = random.Chance(0.9) ? "main" : random.Pick(["", " ", "🚀launch"]);
            var input = new RepoTrackingInput(Repo with { DefaultBranch = defaultBranch }, workflows, runs, attempts, pullRequests);
            var keys = TrackedRunSelector.Evaluate(input, Now);

            yield return new
            {
                defaultBranch,
                workflows = workflows.Select(w => new object[] { w.RepoId, w.Id, w.State }),
                runs = runs.Select(r => new object?[]
                {
                    r.Id, r.RepoId, r.WorkflowId, r.RunNumber, r.RunAttempt, r.Event, r.Status, r.Conclusion, r.HeadBranch, r.HeadSha, r.HeadRepoId,
                    r.CreatedAt.UtcTicks - Now.UtcTicks, r.UpdatedAt.UtcTicks - Now.UtcTicks,
                }),
                attempts = attempts.Select(pair => new object[]
                {
                    pair.Key, pair.Value.Select(a => new object?[] { a.RunId, a.Attempt, a.Status, a.Conclusion, a.UpdatedAt.UtcTicks - Now.UtcTicks }),
                }),
                pullRequests = pullRequests?.Select(p => new object?[] { p.RepoId, p.Number, p.HeadRepoId, p.HeadRef, p.HeadSha }),
                keys = keys.Select(k => new object?[]
                {
                    k.Kind.ToString(), k.Key.RepoId, k.Key.WorkflowId, k.Key.HeadRepoId, k.Key.HeadBranch,
                    // latest 是哪一份：id 可能重複，加上 attempt 與 updated_at 才分得出來。
                    k.Latest.Id, k.Latest.RunAttempt, k.Latest.UpdatedAt.UtcTicks - Now.UtcTicks,
                    k.Pending, k.LastDecisive?.ToString(), k.LastDecisiveGroupRunIds, k.LastDecisiveAt?.UtcTicks - Now.UtcTicks, k.Failing,
                }),
                unknown = TrackedRunSelector.UnknownWorkflowIds(input),
                branchSeeds = TrackedRunSelector.DefaultBranchSeedCandidates(input, keys),
                pullRequestSeeds = TrackedRunSelector.PullRequestSeedCandidates(input).Select(p => new object?[] { p.Number, p.HeadRepoId, p.HeadRef, p.HeadSha }),
            };
        }
    }
}

internal sealed class TrackingSummaryGolden : IGolden
{
    public string Name => "tracking_summary";

    public IEnumerable<object> Lines()
    {
        var random = new Random(3);
        RunCategory?[] decisives = [null, RunCategory.Success, RunCategory.Failure];
        for (var index = 0; index < 300; index++)
        {
            var keys = random.Many(6, () => new KeyEvaluation(
                new TrackingKey(random.Next(1, 4), random.Next(1, 3), random.Next(1, 3), random.Pick(["main", "x"])),
                KeyKind.DefaultBranch, Run, random.Chance(0.3), random.Pick(decisives), [], null, random.Chance(0.25)));
            var stale = random.Many(3, () => (long)random.Next(1, 5)).ToHashSet();
            var issues = (ConnectionIssue)random.Next(0, 32);
            var summary = StatusAggregator.Aggregate(keys, stale, issues);
            DateTimeOffset? local = random.Chance(0.2) ? null : Now.AddMinutes(random.Next(0, 1440)).ToOffset(TimeSpan.FromMinutes(random.Pick([0, 480, -300, 345, -30])));
            var issueLine = random.Chance(0.4) ? null : random.Pick(OddTexts);
            yield return new
            {
                keys = keys.Select(k => new object?[] { k.Key.RepoId, k.Key.WorkflowId, k.Key.HeadRepoId, k.Key.HeadBranch, k.Pending, k.LastDecisive?.ToString(), k.Failing }),
                stale = stale.ToArray(),
                issues = (int)issues,
                local = local is { } at ? new[] { at.UtcTicks, (long)at.Offset.TotalMinutes } : null,
                issueLine,
                summary = new object[] { summary.State.ToString(), summary.PendingCount, summary.FailingCount, summary.StaleRepoCount, (int)summary.Issues },
                tooltips = new[]
                {
                    StatusAggregator.TrayTooltip(summary, local, issueLine, AppLanguage.TraditionalChinese),
                    StatusAggregator.TrayTooltip(summary, local, issueLine, AppLanguage.English),
                },
            };
        }
    }
}
