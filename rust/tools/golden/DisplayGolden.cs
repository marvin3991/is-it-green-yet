using IsItGreenYet.Core.Display;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Tracking;
using static IsItGreenYet.Golden.LogicSamples;

namespace IsItGreenYet.Golden;

/// <summary>開始時間：今天、今年、更早的分界，補零，以及換成本地時間會超出年份範圍的情況。</summary>
internal sealed class DisplayStartTimeGolden : IGolden
{
    private static readonly int[] OffsetMinutes = [0, 480, -300, 345, 840, -720];

    private static readonly long[] Ages =
    [
        -TimeSpan.TicksPerDay, -1, 0, 1, 599_999_999, 600_000_000, 600_000_001, 35_999_999_999, 36_000_000_000, 36_000_000_001, 5 * TimeSpan.TicksPerHour,
        10 * TimeSpan.TicksPerHour, 24 * TimeSpan.TicksPerHour, 40 * TimeSpan.TicksPerDay, 297 * TimeSpan.TicksPerDay, 298 * TimeSpan.TicksPerDay, 400 * TimeSpan.TicksPerDay, 9000 * TimeSpan.TicksPerDay,
    ];

    public string Name => "display_start_time";

    public IEnumerable<object> Lines()
    {
        var moments = new List<(DateTimeOffset Now, DateTimeOffset Start)>();
        foreach (var now in new[] { Now, new DateTimeOffset(2026, 1, 1, 0, 30, 0, TimeSpan.Zero), new DateTimeOffset(2024, 2, 29, 23, 59, 59, TimeSpan.Zero) })
        {
            moments.AddRange(Ages.Select(age => (now, now.AddTicks(-age))));
        }

        // 每個月一次：英文縮寫與中文的不補零。
        moments.AddRange(Enumerable.Range(1, 12).Select(month => (new DateTimeOffset(2026, 12, 31, 12, 0, 0, TimeSpan.Zero), new DateTimeOffset(2026, month, month, 1, 2, 3, TimeSpan.Zero))));
        moments.AddRange(new[] { DateTimeOffset.MinValue, DateTimeOffset.MinValue.AddHours(13), DateTimeOffset.MaxValue, new DateTimeOffset(999, 1, 2, 3, 4, 5, TimeSpan.Zero) }.Select(start => (Now, start)));
        moments.Add((DateTimeOffset.MaxValue, DateTimeOffset.MaxValue.AddHours(-2)));

        foreach (var (now, start) in moments)
        {
            foreach (var minutes in OffsetMinutes)
            {
                var zone = TimeZoneInfo.CreateCustomTimeZone($"zone{minutes}", TimeSpan.FromMinutes(minutes), null, null);
                var formatter = new DisplayFormatter(new LogicClock(now, zone));
                yield return new
                {
                    now = now.UtcTicks,
                    start = start.UtcTicks,
                    minutes,
                    texts = new[] { formatter.StartTime(start, AppLanguage.TraditionalChinese), formatter.StartTime(start, AppLanguage.English), formatter.FullLocal(start) },
                };
            }
        }
    }
}

internal sealed class DisplayDurationGolden : IGolden
{
    private static readonly long[] Ticks =
    [
        long.MinValue, -600_000_000, -1, 0, 1, 9_999_999, 10_000_000, 599_999_999, 600_000_000, 600_000_001, 650_000_000, 1_200_000_000, 35_999_999_999, 36_000_000_000,
        36_600_000_000, 864_000_000_000, 900_000_000_000, 3_600_000_000_000, long.MaxValue - 1, long.MaxValue,
    ];

    public string Name => "display_duration";

    public IEnumerable<object> Lines()
    {
        var languages = new[] { AppLanguage.TraditionalChinese, AppLanguage.English };
        foreach (var ticks in Ticks)
        {
            var span = TimeSpan.FromTicks(ticks);
            yield return new
            {
                ticks,
                duration = DisplayFormatter.Duration(span),
                approx = languages.Select(language => DisplayFormatter.Approx(span, language)),
                queued = languages.Select(language => DisplayFormatter.Queued(span, language)),
            };
        }

        var random = new Random(9);
        for (var index = 0; index < 300; index++)
        {
            TimeSpan? Maybe() => random.Chance(0.35) ? null : TimeSpan.FromTicks(random.Pick(Ticks));
            var eta = new EtaInfo(TimeSpan.FromTicks(random.Pick(Ticks)), null, Maybe(), Maybe(), null);
            yield return new
            {
                elapsed = eta.Elapsed.Ticks,
                remaining = eta.Remaining?.Ticks,
                overrun = eta.Overrun?.Ticks,
                running = languages.Select(language => DisplayFormatter.Running(eta, language)),
            };
        }
    }
}

/// <summary>標題單行化、短 sha、觸發者、觸發說明與 PR 編號。</summary>
internal sealed class DisplayTextGolden : IGolden
{
    private static readonly string[] Pieces =
        ["a", " ", "\r", "\n", "\r\n", "\u0085", "\u2028", "\u2029", "\t", "\v", "\f", "\u3000", "\u200b", "中文", "🚀", "{0}", "\0"];

    private static readonly string[] Shas = ["", " ", "abc", "dcf27ad", "dcf27ad4e5f60718", "\u3000", "提交提交提交提交提交", "abcde🚀f"];
    private static readonly string[] Events = ["push", "pull_request", "schedule", "workflow_dispatch", "pull_request_target", "dynamic", "Push", "", " ", "{0}", "推送"];

    public string Name => "display_text";

    public IEnumerable<object> Lines()
    {
        var random = new Random(10);
        for (var index = 0; index < 300; index++)
        {
            var text = string.Concat(random.Many(8, () => random.Pick(Pieces)));
            var actor = DisplayFormatter.ActorText(Run with { ActorLogin = text });
            yield return new { text, line = DisplayFormatter.SingleLine(text), actor };
        }

        foreach (var sha in Shas)
        {
            yield return new { sha, shortSha = DisplayFormatter.ShortSha(sha) };
        }

        foreach (var eventName in Events)
        {
            foreach (var sha in Shas)
            {
                foreach (var number in new int?[] { null, 17, 0, -1, int.MaxValue })
                {
                    var run = Run with { Event = eventName, HeadSha = sha };
                    var chinese = DisplayFormatter.Trigger(run, number, AppLanguage.TraditionalChinese);
                    var english = DisplayFormatter.Trigger(run, number, AppLanguage.English);
                    // 只有 push 看 sha、只有 pull_request 看編號：其他組合一筆就夠。
                    if ((eventName == "push" || sha == "abc") && (eventName == "pull_request" || number is null or 17))
                    {
                        yield return new { eventName, sha, number, trigger = new object?[] { chinese.Text, english.Text, chinese.LinkKind.ToString(), chinese.PullRequestNumber } };
                    }
                }
            }
        }
    }
}

internal sealed class PrNumbersGolden : IGolden
{
    public string Name => "display_pr_numbers";

    public IEnumerable<object> Lines()
    {
        var random = new Random(11);
        string[] shas = ["aaa", "AAA", " ", "🚀"];
        for (var index = 0; index < 400; index++)
        {
            List<int> Numbers() => random.Many(4, () => random.Next(-1, 6));
            var run = Run with
            {
                Event = random.Chance(0.75) ? "pull_request" : random.Pick(["push", "pull_request_target", "PULL_REQUEST"]),
                HeadSha = random.Pick(shas),
                HeadRepoId = random.Pick<long>([100, 200]),
                PullRequestNumbers = Numbers(),
            };
            var open = random.Chance(0.15)
                ? null
                : random.Many(6, () => new PullRequestInfo(random.Pick<long>([100, 100, 300]), random.Next(-1, 12), random.Pick<long?>([100, 200, null]), null, "", random.Pick(shas), ""));
            var stored = Numbers();
            yield return new
            {
                eventName = run.Event,
                sha = run.HeadSha,
                headRepoId = run.HeadRepoId,
                numbers = run.PullRequestNumbers,
                open = open?.Select(pr => new object?[] { pr.RepoId, pr.Number, pr.HeadRepoId, pr.HeadSha }),
                stored,
                result = PrNumberResolver.Resolve(run, open, stored),
            };
        }
    }
}

/// <summary>網頁連結。無法解析時 C# 版給空的相對網址，這裡寫成 null。</summary>
internal sealed class WebLinksGolden : IGolden
{
    private static readonly string[] Bases =
    [
        "https://github.com/octo-org/sample-app", "https://github.com/octo-org/sample-app/", "https://github.com/octo-org/sample-app///", "https://github.com",
        "HTTPS://GitHub.COM/Octo-Org/Sample_App", "https://github.com:443/o/r", "http://github.com/o/r", "https://github.com:8443/o/r", "https://github.com:80/o/r",
        "http://github.com:80/o/r", "https://github.com/o/r/../x", "https://github.com/o/./r", "https://github.com/o/%7Euser", "https://github.com/o/%2e%2e/x", "https://github.com/o/%2F",
        "https://github.com/o/中文", "https://github.com/o/r?tab=x", "https://github.com/o/r?q=中 文", "https://github.com/o/r b", "https://github.com/o/r%", "https://github.com/o/a'b(c)!*",
        "https://github.com/o/a[b]", "https://github.com/o/{x}|^`\"<>", "https://api.github.com/repos/o/r", "https://gist.github.com/o", "https://github.com.evil.example/o", "https://github.com./o/r",
        "", " ", "not a url", "/o/r", "//github.com/o/r", "github.com/o/r", "https:", "https://", "https:///o/r", "https://github.com:/o/r", "https://github.com:99999/o/r", "https://-x.com/o",
        "https://a_b.com/o", "https://1.2.3.4/o", "ftp://github.com/o/r", "file:///C:/Windows", "javascript:alert(1)", "https://user@github.com/o/r", "https://github.com@evil.example/o",
        "https://github.com\\@evil.example/o", "https:\\\\github.com\\o\\r", " https://github.com/o/r", "https://github.com/o/r ", "https://ｇithub.com/o/r", "https://例え.jp/o", "https://github.com/o\tr", "https://github.com/o\nr",
    ];

    private static readonly string[] BranchNames =
    [
        "main", "feature/a#1", "100%", "fix login", "功能/登入", "a?b", "a+b", "a&b=c", "release/v1.2", "user/feature/%20 #中", "🚀/launch", "a//b", "/a", "a/", ".", "..", "a/../b", "a/./b",
        "...", "~x_y-z.", "!*'()", "a\\b", "a:b@c", "[x]{y}|^`\"<>", "\u3000", " ", "e\u0301", "%2e%2e", "a\0b", "tab\tx",
    ];

    public string Name => "display_web_links";

    public IEnumerable<object> Lines()
    {
        foreach (var url in Bases)
        {
            var repo = Repo with { HtmlUrl = url };
            var parsed = Uri.TryCreate(url, UriKind.Absolute, out var uri) ? uri : null;
            yield return new
            {
                url,
                parsed = Text(parsed),
                parsedAllowed = parsed is not null && WebLinks.IsAllowed(parsed),
                actions = Text(WebLinks.RepoActions(repo)),
                pull = Text(WebLinks.PullRequest(repo, 17)),
                allowed = WebLinks.IsAllowed(WebLinks.RepoActions(repo)),
            };
        }

        foreach (var name in BranchNames)
        {
            yield return new { name, branch = Text(WebLinks.Branch(Run with { HeadBranch = name, HeadRepoHtmlUrl = Repo.HtmlUrl }, Repo)), commit = Text(WebLinks.Commit(Repo, name)) };
        }

        foreach (var head in new[] { null, "", " ", "https://github.com/fork/r", "bad" })
        {
            foreach (var headRepoId in new long[] { 100, 200 })
            {
                foreach (var name in new[] { null, "", "main" })
                {
                    var run = Run with { HeadBranch = name, HeadRepoHtmlUrl = head, HeadRepoId = headRepoId };
                    yield return new { head, headRepoId, name, from = Text(WebLinks.Branch(run, Repo)) };
                }
            }
        }
    }

    private static string? Text(Uri? uri) => uri is { IsAbsoluteUri: true } ? uri.AbsoluteUri : null;
}
