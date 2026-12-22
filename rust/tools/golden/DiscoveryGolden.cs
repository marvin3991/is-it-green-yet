using System.Globalization;
using IsItGreenYet.Core.Discovery;
using IsItGreenYet.Core.Filtering;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Tracking;
using static IsItGreenYet.Golden.LogicSamples;

namespace IsItGreenYet.Golden;

internal sealed class DiscoveryClassifyGolden : IGolden
{
    private static readonly long?[] Ages =
        [null, 0, TimeSpan.TicksPerDay, 90 * TimeSpan.TicksPerDay, 90 * TimeSpan.TicksPerDay + 1, 200 * TimeSpan.TicksPerDay, -TimeSpan.TicksPerHour];

    public string Name => "discovery_classify";

    public IEnumerable<object> Lines()
    {
        foreach (var reason in Enum.GetValues<SkipReason>())
        {
            yield return new
            {
                reason = reason.ToString(),
                texts = new[] { RepoDiscovery.SkipReasonText(reason, AppLanguage.TraditionalChinese), RepoDiscovery.SkipReasonText(reason, AppLanguage.English) },
            };
        }

        var random = new Random(6);
        for (var index = 0; index < 600; index++)
        {
            DateTimeOffset? Ago(long? ticks) => ticks is { } value ? Now.AddTicks(-value) : null;
            // 前三條的機率壓低，後面的規則才輪得到。
            var repo = Repo with
            {
                IsArchived = random.Chance(0.08),
                IsDisabled = random.Chance(0.08),
                IsFork = random.Chance(0.3),
                Category = random.Pick(Enum.GetValues<RepoCategory>()),
                PushedAt = Ago(random.Pick(Ages)),
            };
            var choice = new RepoOverride(random.Chance(0.08), random.Chance(0.4));
            var options = new DiscoveryOptions(random.Chance(0.4), random.Chance(0.4));
            var latestRun = Ago(random.Pick(Ages));
            var workflows = random.Chance(0.2) ? null : new WorkflowCounts(random.Pick([0, 1, 3, -1]), random.Pick([0, 1, 2, -1]));
            var result = RepoDiscovery.Classify(repo, choice, options, latestRun, workflows, Now);
            yield return new
            {
                repo = new object?[] { repo.IsArchived, repo.IsDisabled, repo.IsFork, repo.Category.ToString(), repo.PushedAt?.UtcTicks },
                choice = new[] { choice.Muted, choice.ForceIncluded },
                options = new[] { options.IncludeForks, options.IncludeCollaborators },
                latestRun = latestRun?.UtcTicks,
                workflows = workflows is null ? null : new[] { workflows.Total, workflows.Active },
                result = new object[] { result.RepoId, result.Monitored, result.Reason.ToString(), result.CanForceInclude },
                needsList = RepoDiscovery.NeedsCollaboratorList(options, [(repo, choice)]),
            };
        }
    }
}

/// <summary>合併兩份清單、消失與改名；id 擠在 1～6，常常重複。</summary>
internal sealed class DiscoveryListingGolden : IGolden
{
    private static readonly string[] Names = ["o/a", "o/A", "o/b", "o/～", "o/🚀", "o/a "];

    public string Name => "discovery_listing";

    public IEnumerable<object> Lines()
    {
        var random = new Random(7);
        for (var index = 0; index < 300; index++)
        {
            RepoInfo Next() => Repo with { Id = random.Next(1, 7), FullName = random.Pick(Names), OwnerId = random.Next(1, 4) };
            var listA = random.Many(5, Next);
            var listB = random.Chance(0.3) ? null : random.Many(4, Next);
            var merged = RepoDiscovery.Merge(1, listA, listB);
            var known = random.Many(6, Next);
            var complete = random.Chance(0.6);
            var previous = Enumerable.Range(1, 7).Where(_ => random.Chance(0.4)).ToDictionary(id => (long)id, _ => random.Pick([1, 1, 2, 5, 0, -1, int.MaxValue]));
            var result = RepoDiscovery.EvaluateListing(known, merged, complete, previous);
            object[] Brief(RepoInfo repo) => [repo.Id, repo.FullName, repo.OwnerId];
            yield return new
            {
                listA = listA.Select(Brief),
                listB = listB?.Select(Brief),
                merged = merged.Select(repo => new object[] { repo.Id, repo.FullName, repo.Category.ToString() }),
                known = known.Select(Brief),
                complete,
                previous = previous.Select(pair => new[] { pair.Key, pair.Value }),
                missing = result.MissingRounds.OrderBy(pair => pair.Key).Select(pair => new[] { pair.Key, pair.Value }),
                remove = result.RemoveIds,
                renames = result.Renames.Select(rename => new object[] { rename.Id, rename.OldName, rename.NewName }),
            };
        }
    }
}

/// <summary>搜尋不分大小寫時哪些字算相同（OrdinalIgnoreCase）：整個 Unicode 逐字分組，只列有兩個字以上的組。</summary>
internal sealed class IgnoreCaseGolden : IGolden
{
    public string Name => "ignore_case";

    public IEnumerable<object> Lines()
    {
        var groups = new Dictionary<string, List<int>>(StringComparer.OrdinalIgnoreCase);
        for (var code = 0; code <= 0x10FFFF; code++)
        {
            if (code is >= 0xD800 and <= 0xDFFF)
            {
                continue;
            }

            var text = char.ConvertFromUtf32(code);
            if (!groups.TryGetValue(text, out var group))
            {
                groups[text] = group = [];
            }

            group.Add(code);
        }

        foreach (var group in groups.Values.Where(group => group.Count > 1).Order(Comparer<List<int>>.Create((a, b) => a[0].CompareTo(b[0]))))
        {
            // 篩選用的是 Contains，不是比較器：確認同一組的字真的互相找得到。
            var found = group.All(a => group.All(b => FilterRows.Finds("x" + char.ConvertFromUtf32(a), "x" + char.ConvertFromUtf32(b))));
            yield return new { group, found };
        }
    }
}

internal sealed class RunFilterGolden : IGolden
{
    private static readonly string[] Pieces =
    [
        "a", "A", "k", "K", "\u212a", "s", "ſ", "ß", "ẞ", "SS", "i", "I", "ı", "İ", "é", "É", "e\u0301", "σ", "ς", "Σ", "µ", "μ", "Μ", "ﬁ", "FI", "ǆ", "ǅ", "Ǆ",
        "ᾳ", "ᾼ", "ω", "Ω", "\u2126", "ÿ", "Ÿ", "𐐨", "𐐀", "🚀", "建", "置", "ａ", "Ａ", "ⓐ", "Ⓐ", "ŉ", "ʼN", "\u0345", "ι", " ", "-",
    ];

    public string Name => "run_filter";

    public IEnumerable<object> Lines()
    {
        var random = new Random(8);
        for (var index = 0; index < 500; index++)
        {
            var text = string.Concat(random.Many(5, () => random.Pick(Pieces)));
            var search = random.Pick(OddTexts.Take(9).ToArray()) + string.Concat(random.Many(2, () => random.Pick(Pieces))) + random.Pick(["", " ", "\u3000"]);
            yield return new { text, search, found = FilterRows.Finds(text, search) };
        }

        string[] names = ["CI", "ci", "Lint", ""];
        string?[] maybe = [null, "", "main", "Main", "alice"];
        for (var index = 0; index < 300; index++)
        {
            var rows = random.Many(6, () => FilterRows.Row(
                random.Pick(["o/a", "o/b"]), random.Pick(names), random.Pick(["push", "schedule"]), random.Pick(Statuses), random.Pick(Conclusions),
                random.Pick(maybe), random.Pick(maybe), random.Pick(["Fix CI", "main", "建置"]), random.Chance(0.3)));
            HashSet<string> Set(string[] values) => random.Chance(0.6) ? [] : [.. random.Many(2, () => random.Pick(values))];
            var criteria = new RunFilterCriteria(
                Set(["o/a", "O/A", "o/c"]), Set(names), Set(["push", "schedule"]),
                random.Chance(0.6) ? new HashSet<DisplayState>() : [random.Pick(Enum.GetValues<DisplayState>()), random.Pick(Enum.GetValues<DisplayState>())],
                Set(["", "main", "Main"]), Set(["alice", ""]), random.Chance(0.5) ? null : random.Pick(["", " ", "ci", "MAIN", "o/", "建"]), random.Chance(0.3));
            var kept = RunFilter.Apply(rows, criteria);
            yield return new
            {
                rows = rows.Select(row => new object?[]
                {
                    row.Repo.FullName, row.WorkflowName, row.Run.Event, row.Run.Status, row.Run.Conclusion, row.Run.HeadBranch, row.Run.ActorLogin, row.Run.DisplayTitle, row.IsTrackedFailure,
                }),
                repos = criteria.Repos,
                workflows = criteria.Workflows,
                events = criteria.Events,
                statuses = criteria.Statuses.Select(status => status.ToString()),
                branches = criteria.Branches,
                actors = criteria.Actors,
                searchText = criteria.SearchText,
                attentionOnly = criteria.AttentionOnly,
                kept = kept.Select(row => rows.FindIndex(other => ReferenceEquals(other, row))),
            };
        }
    }
}

internal static class FilterRows
{
    public static RunRow Row(string repo, string workflow, string eventName, string? status, string? conclusion, string? branch, string? actor, string title, bool trackedFailure)
    {
        var run = Run with { Event = eventName, Status = status, Conclusion = conclusion, HeadBranch = branch, ActorLogin = actor, DisplayTitle = title };
        return new RunRow(run, Repo with { FullName = repo }, RunStateMapper.Map(run, AppLanguage.English), workflow, trackedFailure);
    }

    /// <summary>只有標題含 <paramref name="text"/> 的一列，用真正的篩選找。</summary>
    public static bool Finds(string text, string search) =>
        RunFilter.Apply([Row("", "", "", null, null, null, null, text, false)], RunFilterCriteria.Empty with { SearchText = search }).Count == 1;
}
