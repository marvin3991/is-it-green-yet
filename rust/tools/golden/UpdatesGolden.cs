using IsItGreenYet.Core.GitHub;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Updates;
using static IsItGreenYet.Golden.LogicSamples;

namespace IsItGreenYet.Golden;

internal sealed class SemVersionGolden : IGolden
{
    private static readonly string[] Pieces =
        ["0", "1", "01", "10", "9", "123", "a", "Z", "-", "--", "rc", "alpha1", "1a", "0a", "00", "", ".", "+", "-", ".", "v", "V", " ", "\n", "１", "é", "_", "99999999999999999999"];

    private static readonly string[] Ordered =
    [
        "0.0.0", "0.0.1", "0.1.0", "1.0.0", "1.0.0-0", "1.0.0-1", "1.0.0-9", "1.0.0-10", "1.0.0--", "1.0.0--1", "1.0.0-A", "1.0.0-Z", "1.0.0-a", "1.0.0-a.1", "1.0.0-a.a", "1.0.0-a-b", "1.0.0-rc9",
        "1.0.0-rc10", "1.0.0-rc.9", "1.0.0-rc.10", "1.0.0-rc.10.1", "1.0.0+x", "1.9.0", "1.10.0", "2.0.0", "10.0.0", "9223372036854775807.0.0", "9223372036854775808.0.0", "18446744073709551616.0.0",
    ];

    public string Name => "sem_version";

    public IEnumerable<object> Lines()
    {
        var random = new Random(14);
        var texts = new List<string>
        {
            "1.2.3", "v1.2.3", "vv1.2.3", "V1.2.3", "1.2.3+a-b", "1.2.3+a.b-c.01", "1.2.3-a+b+c", "1.2.3-", "1.2.3+", "1.2.3-+x", "1.2.3-0", "1.2.3-00", "1.2.3-0-0", "1.2.3-1.01", "1.2.3--.-", "+1.2.3", "-1.2.3",
        };
        for (var index = 0; index < 500; index++)
        {
            // 一半從合法的開頭接上零件，否則幾乎都不合法。
            texts.Add((random.Chance(0.7) ? random.Pick(["1.2.3", "0.1.0-", "1.2.3+", "v1.2.3-rc."]) : "") + string.Concat(random.Many(4, () => random.Pick(Pieces))));
        }

        foreach (var text in texts.Distinct())
        {
            yield return new
            {
                text,
                strict = SemVersion.TryParse(text, out var strict) ? strict.ToString() : null,
                tag = SemVersion.TryParseTag(text, out var tag) ? tag.ToString() : null,
                current = SemVersion.TryParseCurrent(text, out var current) ? current.ToString() : null,
            };
        }

        foreach (var left in Ordered)
        {
            yield return new { left, order = Ordered.Select(right => new object[] { right, Math.Sign(Parse(left).CompareTo(Parse(right))), Parse(left).Equals(Parse(right)) }) };
        }
    }

    private static SemVersion Parse(string text) => SemVersion.TryParse(text, out var version) ? version : throw new InvalidOperationException(text);
}

internal sealed class UpdateRulesGolden : IGolden
{
    private static readonly long[] Ages =
        [-1, 0, 1, TimeSpan.TicksPerHour - 1, TimeSpan.TicksPerHour, TimeSpan.TicksPerHour + 1, 3 * TimeSpan.TicksPerDay - 1, 3 * TimeSpan.TicksPerDay, 3 * TimeSpan.TicksPerDay + 1, -TimeSpan.TicksPerDay];

    public string Name => "update_rules";

    public IEnumerable<object> Lines()
    {
        yield return new { completed = Enum.GetValues<ApiOutcome>().Where(UpdateCheckRules.IsCompleted).Select(outcome => outcome.ToString()) };

        long?[] ages = [null, .. Ages.Select(age => (long?)age)];
        foreach (var completed in ages)
        {
            foreach (var failed in ages)
            {
                DateTimeOffset? At(long? age) => age is { } ticks ? Now.AddTicks(-ticks) : null;
                var due = UpdateCheckRules.Evaluate(Now, At(completed), At(failed));
                yield return new { lastCompleted = completed, lastFailed = failed, due = due.Due, fixedFailed = due.LastFailedUtc?.UtcTicks, etag = UpdateCheckRules.ShouldSendEtag(At(completed)) };
            }
        }

        string?[] tags = [null, "", "v0.3.0", "0.3.0", "v0.3.0-rc.1", "v0.2.0", "v0.4.0+x", "V0.3.0", "latest"];
        string?[] urls = [null, "", "https://github.com/o/r/releases/tag/v0.3.0", "https://github.com/o/r/releases/tag/v0.3.0-中", "http://github.com/o/r", "https://github.com:443/o", "https://evil.example/o"];
        string?[] stored = [null, "", "0.3.0", "0.2.9", "0.3.0-rc.1", "v0.3.0", "9.0.0"];
        foreach (var tag in tags)
        {
            foreach (var url in urls)
            {
                foreach (var notified in stored)
                {
                    SemVersion.TryParse("0.2.0", out var current);
                    var decision = UpdateCheckRules.Decide(current!, new ReleaseInfo(tag, url), notified);
                    // 沒到看網址的那一步時，網址不影響結果：一種就夠。
                    if (url == urls[2] || decision.Kind is UpdateDecisionKind.Notify or UpdateDecisionKind.BadUrl)
                    {
                        yield return new { tag, url, notified, kind = decision.Kind.ToString(), version = decision.Notice?.Version, opens = decision.Notice?.Url.AbsoluteUri };
                    }
                }
            }
        }
    }
}
