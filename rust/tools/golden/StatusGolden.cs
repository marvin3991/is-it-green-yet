using IsItGreenYet.Core.Status;

namespace IsItGreenYet.Golden;

/// <summary>狀態 JSON 的寫出：一行、純 ASCII、時間是 UTC。</summary>
internal sealed class StatusWriteGolden : IGolden
{
    private const int Seed = 20261225;
    private const int RandomCases = 120;

    private static readonly string[] Texts =
    [
        "", "main", "octo-org/sample-app", "修正登入", "功能/登入", "a\"b\\c/d", "<b>&'+`", "tab\tnew\nline\r\b\f", "\u0001\u001F\u007F\u0085", "nbsp\u00A0", "\u2028\u2029\uFEFF", "😀𠮷", "\uE000\uFFFD", "é",
        "0.2.0+0123456789abcdef0123456789abcdef01234567", "https://github.com/octo-org/sample-app/actions/runs/30433642?a=1&b=%20",
    ];

    private static readonly long[] Fractions = [0, 1, 10, 1_234_500, 1_000_000, 9_999_999, 5_000_000];
    private static readonly int[] Offsets = [0, 480, -210, 840, -840];
    private static readonly int[] Numbers = [0, 1, -1, 123, int.MaxValue, int.MinValue];
    private static readonly long[] Ids = [0, 30433642, long.MaxValue, long.MinValue, 9007199254740993];

    public string Name => "status_write";

    public IEnumerable<object> Lines()
    {
        // App 比較內容有沒有變時用這個快照時間（MonitorEngine.Status.cs）。
        yield return Line(new StatusPayload("", default, "", null, false, "", new StatusCounts(0, 0), 0, 0, new StatusConnection(false, null, false), null, []));
        yield return Line(new StatusPayload("", DateTimeOffset.MaxValue, "", null, false, "", new StatusCounts(0, 0), 0, 0, new StatusConnection(false, null, false), null, []));

        var random = new Random(Seed);
        for (var index = 0; index < RandomCases; index++)
        {
            yield return Line(new StatusPayload(
                Pick(random, Texts),
                Time(random),
                Pick(random, Texts),
                random.Next(3) switch { 0 => null, 1 => true, _ => false },
                Flag(random),
                Pick(random, Texts),
                new StatusCounts(Pick(random, Numbers), Pick(random, Numbers)),
                Pick(random, Numbers),
                Pick(random, Numbers),
                new StatusConnection(Flag(random), Flag(random) ? Time(random) : null, Flag(random)),
                Flag(random) ? Time(random) : null,
                Enumerable.Range(0, random.Next(3)).Select(_ => new StatusRun(
                    Pick(random, Texts), Pick(random, Texts), Pick(random, Ids), Pick(random, Numbers), Pick(random, Numbers), Pick(random, Texts),
                    Flag(random) ? Pick(random, Texts) : null, Pick(random, Texts), Flag(random) ? Pick(random, Texts) : null, Flag(random) ? Pick(random, Texts) : null,
                    Pick(random, Texts), Flag(random), Flag(random) ? Time(random) : null, Pick(random, Texts))).ToList()));
        }
    }

    private static object Line(StatusPayload payload) => new
    {
        input = new
        {
            payload.AppVersion,
            SnapshotAt = Ticks(payload.SnapshotAt),
            payload.Overall,
            payload.SignedIn,
            payload.ApiVersionError,
            payload.RefreshMode,
            Numbers = new[] { payload.Counts.Failing, payload.Counts.InProgress, payload.MonitoredRepos, payload.StaleRepos },
            Offline = payload.Connection.Offline,
            PausedUntil = Ticks(payload.Connection.PausedUntil),
            ServerErrors = payload.Connection.ServerErrors,
            LastUpdatedAt = Ticks(payload.LastUpdatedAt),
            Runs = payload.Runs.Select(run => new
            {
                Texts = new[] { run.Repo, run.Workflow, run.Title, run.Branch, run.Event, run.Status, run.Conclusion, run.State, run.Url },
                run.RunId,
                run.RunNumber,
                run.Attempt,
                run.Cancelling,
                StartedAt = Ticks(run.StartedAt),
            }).ToArray(),
        },
        json = StatusJson.Serialize(payload),
    };

    /// <summary>UTC 的 tick 與時差（分鐘）。</summary>
    private static long[]? Ticks(DateTimeOffset? value) => value is { } at ? [at.UtcTicks, (long)at.Offset.TotalMinutes] : null;

    private static T Pick<T>(Random random, IReadOnlyList<T> values) => values[random.Next(values.Count)];

    private static bool Flag(Random random) => random.Next(2) == 1;

    private static DateTimeOffset Time(Random random) => new DateTimeOffset(2026, 10, 29, 2, 0, 0, TimeSpan.Zero)
        .AddTicks(Pick(random, Fractions)).AddSeconds(random.Next()).ToOffset(TimeSpan.FromMinutes(Pick(random, Offsets)));
}

/// <summary>狀態 JSON 的嚴格讀取。每一筆是把範本裡的一段換掉；結果是重新寫出的 JSON，或例外的型別名稱。</summary>
internal sealed class StatusReadGolden : IGolden
{
    private const string Template =
        """{"appVersion":"v","snapshotAt":"2026-10-29T02:00:00Z","overall":"o","signedIn":true,"apiVersionError":false,"refreshMode":"m","counts":{"failing":1,"inProgress":2},"monitoredRepos":3,"staleRepos":4,"connection":{"offline":false,"pausedUntil":"2026-10-29T03:00:00Z","serverErrors":true},"lastUpdatedAt":"2026-10-29T04:00:00Z","runs":[{"repo":"r","workflow":"w","runId":5,"runNumber":6,"attempt":7,"title":"t","branch":"b","event":"e","status":"s","conclusion":"c","state":"p","cancelling":false,"startedAt":"2026-10-29T05:00:00Z","url":"u"}]}""";

    private static readonly int[] Depths = [61, 62, 63, 64, 65];

    private static readonly string[] AnyValues = ["null", "true", "false", "0", "\"x\"", "\"\"", "{}", "[]", "[null]"];

    private static readonly string[] TextValues = ["\"中文\"", "\"\\u4E2D\\uD83D\\uDE00\"", "\"\\uD800\"", "\"\\uDC00\"", "\"a\\/b\\n\"", "\"\\x\"", "\"a\nb\"", "\"\u007F\u2028\""];

    private static readonly string[] NumberValues = ["-1", "1.0", "1e1", "01", "-0", "2147483647", "2147483648", "-2147483649", "9223372036854775807", "9223372036854775808", "\"1\""];

    private static readonly string[] TimeValues =
    [
        "\"2026-10-29T10:00:00+08:00\"", "\"2026-10-29T02:00:00-00:00\"", "\"2026-10-29T02:00:00.1234567Z\"", "\"2026-10-29T02:00:00.12345678Z\"", "\"2026-10-29T02:00:00.1234567890123456Z\"",
        "\"2026-10-29T02:00:00.12345678901234567Z\"", "\"2026-10-29T02:00:00.1000000Z\"", "\"2026-10-29T02:00:00.Z\"", "\"2026-10-29T02:00Z\"", "\"2026-10-29T02:00+08:00\"", "\"2026-10-29T02Z\"",
        "\"2026-10-29\"", "\"2026-10-29Z\"", "\"2026-10-29T02:00:00\"", "\"2026-10-29T02:00:00+08\"", "\"2026-10-29T02:00:00+0800\"", "\"2026-10-29T02:00:00+8:00\"", "\"2026-10-29T02:00:00z\"",
        "\"2026-10-29t02:00:00Z\"", "\"2026-10-29 02:00:00Z\"", "\" 2026-10-29T02:00:00Z\"", "\"2026-10-29T02:00:00Z \"", "\"2026-10-29T24:00:00Z\"", "\"2026-10-29T23:59:60Z\"", "\"2026-10-29T23:60:00Z\"",
        "\"2026-02-29T00:00:00Z\"", "\"2028-02-29T00:00:00Z\"", "\"2100-02-29T00:00:00Z\"", "\"2000-02-29T00:00:00Z\"", "\"2026-04-31T00:00:00Z\"", "\"2026-13-01T00:00:00Z\"", "\"2026-00-01T00:00:00Z\"", "\"2026-01-00T00:00:00Z\"",
        "\"0000-01-01T00:00:00Z\"", "\"0001-01-01T00:00:00Z\"", "\"0001-01-01T00:00:00+00:01\"", "\"9999-12-31T23:59:59.9999999Z\"", "\"9999-12-31T23:59:59-00:01\"", "\"2026-10-29T02:00:00+14:00\"", "\"2026-10-29T02:00:00-14:00\"",
        "\"2026-10-29T02:00:00+14:01\"", "\"2026-10-29T02:00:00+15:00\"", "\"2026-10-29T02:00:00+13:60\"", "\"12026-10-29T02:00:00Z\"", "\"-026-10-29T02:00:00Z\"", "\"2026-1-29T02:00:00Z\"", "\"２026-10-29T02:00:00Z\"",
        "\"2026-10-29T02:00:00\\u005A\"", "\"\\u0032026-10-29T02:00:00Z\"", "\"2026-10-29T02:00:00\\u002B08:00\"", "\"yesterday\"", "\"Z\"", "\"+08:00\"", "1798761600", "\"2026-10-29T02:00:00Z\\uD800\"", "\"\\uD8002026-10-29T02:00:00Z\"",
    ];

    /// <summary>欄位在範本裡的寫法與它的種類。</summary>
    private static readonly (string Field, char Kind)[] Fields =
    [
        ("\"appVersion\":\"v\"", 's'), ("\"snapshotAt\":\"2026-10-29T02:00:00Z\"", 't'), ("\"overall\":\"o\"", 's'), ("\"signedIn\":true", 'b'), ("\"apiVersionError\":false", 'b'), ("\"refreshMode\":\"m\"", 's'),
        ("\"counts\":{\"failing\":1,\"inProgress\":2}", 'o'), ("\"failing\":1", 'n'), ("\"inProgress\":2", 'n'), ("\"monitoredRepos\":3", 'n'), ("\"staleRepos\":4", 'n'),
        ("\"connection\":{\"offline\":false,\"pausedUntil\":\"2026-10-29T03:00:00Z\",\"serverErrors\":true}", 'o'), ("\"offline\":false", 'b'), ("\"pausedUntil\":\"2026-10-29T03:00:00Z\"", 't'), ("\"serverErrors\":true", 'b'),
        ("\"lastUpdatedAt\":\"2026-10-29T04:00:00Z\"", 't'), ("\"repo\":\"r\"", 's'), ("\"workflow\":\"w\"", 's'), ("\"runId\":5", 'n'), ("\"runNumber\":6", 'n'), ("\"attempt\":7", 'n'), ("\"title\":\"t\"", 's'),
        ("\"branch\":\"b\"", 's'), ("\"event\":\"e\"", 's'), ("\"status\":\"s\"", 's'), ("\"conclusion\":\"c\"", 's'), ("\"state\":\"p\"", 's'), ("\"cancelling\":false", 'b'), ("\"startedAt\":\"2026-10-29T05:00:00Z\"", 't'), ("\"url\":\"u\"", 's'),
    ];

    public string Name => "status_read";

    public IEnumerable<object> Lines()
    {
        yield return Line(Template, Template);
        foreach (var (from, to) in Replacements())
        {
            if (!Template.Contains(from, StringComparison.Ordinal))
            {
                throw new InvalidOperationException("範本裡沒有 " + from);
            }

            yield return Line(from, to);
        }
    }

    private static object Line(string from, string to)
    {
        var text = Template.Replace(from, to, StringComparison.Ordinal);
        try
        {
            var payload = StatusJson.Deserialize<StatusPayload>(text);
            if (payload is not null && payload.Runs.Any(run => run is null))
            {
                // 清單元素不在嚴格檢查的範圍，由命令列自己擋下來；Rust 版在讀的時候就算錯誤。
                return new { from, to, error = "null run" };
            }

            var json = payload is null ? "null" : StatusJson.Serialize(payload);
            return json == text ? new { from, to, same = true } : new { from, to, json };
        }
        catch (Exception ex)
        {
            return new { from, to, error = ex.GetType().Name };
        }
    }

    private static IEnumerable<(string From, string To)> Replacements()
    {
        foreach (var (field, kind) in Fields)
        {
            var colon = field.IndexOf(':', StringComparison.Ordinal);
            var name = field[1..(colon - 1)];

            // 少了這個欄位（連同前面或後面的逗號）。
            yield return Template.Contains(field + ",", StringComparison.Ordinal) ? (field + ",", "") : ("," + field, "");
            yield return (field, "\"" + char.ToUpperInvariant(name[0]) + name[1..] + "\"" + field[colon..]);
            foreach (var value in AnyValues.Concat(kind switch { 's' => name is "title" or "branch" or "overall" ? TextValues : [], 'n' => NumberValues, 't' => name is "snapshotAt" or "pausedUntil" ? TimeValues : TimeValues[..4], _ => [] }))
            {
                yield return (field, "\"" + name + "\":" + value);
            }

            // 重複的欄位：最後一個算數，前面的也要合法。
            yield return (field, "\"" + name + "\":null," + field);
            yield return (field, field + ",\"" + name + "\":null");
        }

        const string signedIn = "\"signedIn\":true";
        foreach (var extra in new[]
                 {
                     "\"unknown\":1", "\"unknown\":{\"a\":[1,{\"b\":null}]}", "\"\":0", "\"$id\":\"1\"", "\"$type\":\"x\"", "\"$ref\":\"1\"", "\"\\uD800\":1", "\"x\":\"\\uD800\"", "\"signed\\u0049n\":false", "\"signedIn\":false",
                     "\"unknown\":01", "\"unknown\":[1,]", "\"unknown\":1,", ",\"unknown\":1", "\"unknown\"", "unknown:1", "'unknown':1", "\"unknown\":NaN", "\"unknown\":/**/1", "// c\n\"unknown\":1",
                 })
        {
            yield return (signedIn, signedIn + "," + extra);
        }

        foreach (var depth in Depths)
        {
            yield return (signedIn, signedIn + ",\"x\":" + new string('[', depth) + new string(']', depth));
        }

        foreach (var whitespace in new[] { " ", "\t", "\r\n", "\u00A0", "\u000B", "\uFEFF", "\u3000" })
        {
            yield return (signedIn, whitespace + signedIn + whitespace);
            yield return (signedIn, "\"signedIn\"" + whitespace + ":" + whitespace + "true");
        }

        // 整份換掉。
        foreach (var text in new[]
                 {
                     "null", " null ", "", " ", "{", "{}", "[]", "\"x\"", "1", "nul", "null null", Template + " ", Template + "x", Template + ",", Template + "// c", "// c\n" + Template, "\uFEFF" + Template, Template + Template, Template[..^1],
                     Template[..^2] + ",]}", Template[..^1] + ",}",
                 })
        {
            yield return (Template, text);
        }

        const string runs = "\"runs\":[";
        foreach (var value in new[] { "\"runs\":[null,", "\"runs\":[[],", "\"runs\":[{},", "\"runs\":[1,", "\"Runs\":[", "\"runs\":[],\"other\":[", "\"other\":[", "\"runs\":[],\"runs\":[" })
        {
            yield return (runs, value);
        }
    }
}
