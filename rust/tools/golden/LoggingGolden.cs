using IsItGreenYet.Core.Logging;

namespace IsItGreenYet.Golden;

/// <summary>遮罩：token 樣式、Authorization、自由文字裡的網址。</summary>
internal sealed class SecretRedactorGolden : IGolden
{
    private const string NonPatternToken = "tok_TESTTOKEN000000000000000000000000000000";

    private const string Body19 = "TESTTOKEN0000000000";

    private const string Body20 = Body19 + "0";

    /// <summary>主機部分：假冒 api.github.com 的各種寫法，以及兩邊的網址解析器判斷可能不同的字元。</summary>
    private static readonly string[] Hosts =
    [
        "api.github.com", "API.GitHub.COM", "api.github.com.", "api.github.com:443", "api.github.com:80", "api.github.com:8443",
        "api.github.com:", "api.github.com:99999", "api.github.com:0", "api.github.com:44a", "api%2egithub.com",
        "api.github.com%00.evil.example", @"api.github.com\@evil.example", @"api.github.com\.evil.example", "user@api.github.com",
        "@api.github.com", ":@api.github.com", "user:pw@api.github.com:443", "api.github.com@evil.example",
        "api.github.com:443@evil.example", "a@b@evil.example", "a@api.github.com@evil.example", "a:b@c:d@evil.example",
        @"evil.example\api.github.com", @"u:p\@evil.example", "u%40x:p%3A@evil.example", "u:p@", "@", ":", "", ".", "..", "-",
        "evil.example", "Evil.Example", "evil.example:8443", "evil_host.example", "-evil.example", "evil-.example", "evil..example",
        ".evil.example", "evil.example.", "127.1", "127.0.0.1", "0x7f000001", "2130706433", "1.2.3.256", "[::1]", "[::1]:8080",
        "[::1", "[api.github.com]", "xn--fiqs8s.example", "localhost", "a,b", "a;b", "a!b", "a$b", "a~b", "a*b", "(a)", "a[b", "a|b",
        "a^b", "a{b}", "a`b", "a+b", "a=b", "a&b", "a%20b", "evil.example%2f", "results-receiver.actions.githubusercontent.com",
        new('a', 63), new('a', 64), string.Join('.', Enumerable.Repeat(new string('a', 60), 5)),
    ];

    private static readonly string[] Paths =
    [
        "/", "/a/b", "/a/../b", "/a/./b/", "/../../b", "/a/b/..", "/.", "/..", "/...", "/%2e%2e/b", "/a/%2E%2e/b", "/a%20b", "/%7Eu", "/~u",
        "/%zz", "/%", "/%4", "/a//b", "//b", "/a;p=1", "/@x", "/u:p@x", "/a:b", @"/a\b", @"\a\b", "/[x]", "/{x}", "/a|b", "/a^b", "/a`b",
        "/%41%2d", "/%C3%A9", "/%c3%a9", "/a%2Fb", "/a%5Cb", "/a+b", "/a,b", "/(a)*!$&=", "/a%00b", "/a%3Fb", "/a%23b", "/%25", "/https://x",
    ];

    private static readonly string[] Tails =
        ["", "?sig=FAKESIGNATURE", "?", "#f", "#f?sig=FAKESIGNATURE", " 之後?", " 之後", "'x'?a", "\t?sig", "\r\n?sig"];

    private static readonly string[] Fragments =
    [
        "ghp_" + Body20, "ghp_" + Body19, "gho_" + Body20 + "Zz9", "ghu_" + Body20, "ghs_" + Body20, "ghr_" + Body20, "ghx_" + Body20,
        "GHP_" + Body20, "Ghp_" + Body20, "gghp_" + Body20, "ghp_ghp_" + Body20, "ghp_" + Body19 + "_0", "ghp_" + Body19 + "０", "ghp_" + Body19 + "é",
        "ghp__" + Body20, "ghp-" + Body20, "github_pat_" + Body20, "github_pat_" + Body19, "github_pat_" + Body19 + "_", "github_pat_ghp_" + Body20,
        "github_pat_TEST_TOKEN_00000000", "github_PAT_" + Body20, "ghgithub_pat_" + Body20, "gh", "g", "ghp_",
        NonPatternToken, NonPatternToken + NonPatternToken, NonPatternToken.ToUpperInvariant(), NonPatternToken[..^1],
        "Authorization: Bearer x", "authorization:", "AUTHORIZATION:a b c", "Authorization : x", "Authorization：x", "authorızation: x",
        "authorİzation: x", "author\u200Bization: x", "Proxy-Authorization: Basic abc", "authorization:authorization: x", "xauthorization:y",
        "authorization", ": x", "a:b:authorization:c", "Authorization: *** ", "\u212Authorization: x",
        "https://evil.example/a?b", "https://api.github.com/a?b", "http://evil.example/a", "HTTPS://Evil.Example/a?b", "hTTp://u:p@evil.example/a",
        "httpſ://evil.example/a?b", "https:/evil.example/a?b", "https//evil.example?b", "://evil.example?b", "s://evil.example?b", "tps://evil.example?b",
        "xhttps://evil.example/a?b", "hhttp://evil.example/a?b", "httphttps://evil.example/a?b", "https://https://evil.example/a?b",
        "https://a/https://b/c", "ftp://evil.example/a?b", "https://evil.example/中文?b", "https://中文.example/a?b", "https://evil.example\u00A0/a?b",
        "?", "?sig=FAKESIGNATURE", "#", "'", "\"", "<", ">", "()", "，", "。", "中文", "😀", "\uFEFF", "\0", "***",
    ];

    private static readonly string[] Glue = ["", " ", "\t", "\r", "\n", "\r\n", "\v", "\f", "\u0085", "\u2028", "　", "=", "\"", "'", ":", "_", "0"];

    public string Name => "secret_redactor";

    public IEnumerable<object> Lines()
    {
        foreach (var host in Hosts)
        {
            foreach (var tail in Tails.Take(3).Append(" 之後?"))
            {
                yield return Line(null, $"下載 https://{host}/x/y{tail}");
            }

            yield return Line(null, $"http://{host}");
            yield return Line(null, $"http://{host}?sig=FAKESIGNATURE");
        }

        foreach (var path in Paths)
        {
            yield return Line(null, $"https://evil.example{path}?sig=FAKESIGNATURE");
            yield return Line(null, $"https://u:p@evil.example{path} 之後");
            yield return Line(null, $"https://api.github.com{path}?page=2");
        }

        foreach (var tail in Tails)
        {
            yield return Line(null, $"https://evil.example/a{tail}");
            yield return Line(null, $"https://u:p@evil.example/a{tail}");
            yield return Line(null, $"https://api.github.com/a{tail}");
            yield return Line(null, $"https://?{tail}");
        }

        foreach (var fragment in Fragments)
        {
            yield return Line(null, fragment);
            yield return Line(NonPatternToken, $"前{fragment}後");
        }

        // 目前的 token 本身就是樣式的一部分、網址的一部分、或含有特殊字元。
        yield return Line("ghp_" + Body19, "ghp_" + Body20 + " x");
        yield return Line("?", "https://evil.example/a?sig=FAKESIGNATURE");
        yield return Line("://", "https://evil.example/a?sig=FAKESIGNATURE");
        yield return Line("Authorization", "Authorization: Bearer x");
        yield return Line("a", "banana");
        yield return Line("aa", "aaaaa");
        yield return Line("*", "a*b");
        yield return Line(".", "a.b");
        yield return Line("中文", "x中文y中文文");
        yield return Line("\u3000tok\u00A0", "tok tik tok\u00A0");
        yield return Line("\u200Btok", "tok \u200Btok");
        yield return Line(" \u2028 ", "a \u2028 b");

        var random = new Random(20261223);
        for (var round = 0; round < 500; round++)
        {
            var text = string.Concat(Enumerable.Range(0, random.Next(2, 7))
                .Select(_ => Fragments[random.Next(Fragments.Length)] + Glue[random.Next(Glue.Length)]));
            yield return Line(round % 3 == 0 ? NonPatternToken : null, text);
        }
    }

    private static object Line(string? token, string text)
    {
        var redactor = new SecretRedactor();
        redactor.SetActiveToken(token);
        return new { token, text, redacted = redactor.Redact(text) };
    }
}

/// <summary>api.log 的網址與轉址目標。</summary>
internal sealed class DescribeRedirectGolden : IGolden
{
    private static readonly string[] Requests =
    [
        "https://api.github.com/repos/o/r/actions/jobs/7/logs", "https://results.example.test/a/b?sig=FAKESIGNATURE",
        "http://results.example.test:8080", "https://api.github.com/a/b/?x=1",
    ];

    private static readonly string[] Locations =
    [
        "https://api.github.com/user?per_page=1", "https://API.GITHUB.COM:443/user?a=b", "http://api.github.com/user?a=b",
        "https://api.github.com:8443/user?a=b", "https://api.github.com", "https://api.github.com?a=b", "https://api.github.com.evil.example/x?sig=1",
        "https://evil.example/x/y?sig=1", "https://evil.example/x/y", "https://evil.example/x/y?", "https://evil.example?sig=1", "https://evil.example",
        "https://evil.example/x#f?sig=1", "HTTPS://EVIL.example/X?SIG=1", "//evil.example/x?sig=1", "//api.github.com/x?a=1", "//evil.example",
        "///x?sig=1", "//", "/", "/z/w?sig=1", "/z/w", "w?sig=1", "w/", "w", "?sig=1", "?", "#f", ".", "./w", "..", "../w?sig=1", "../../../w", "/a/../w",
        "/a/./w/.", "/%2e%2e/w", "a:b", "ftp://evil.example/x?sig=1", "file://evil.example/x?sig=1", "file:///x?sig=1", "mailto:a@b?sig=1",
        "javascript:x?sig=1", "https:x?sig=1", "https:/x?sig=1", "https://", "https:///x?sig=1", @"\\evil.example\x?sig=1", @"/\evil.example/x?sig=1",
        @"https:\\evil.example\x?sig=1", @"https://api.github.com\@evil.example/x?sig=1", "https://user:pw@evil.example/x?sig=1",
        "https://api.github.com@evil.example/x?sig=1", "https://user@api.github.com/x?a=1", "https://evil.example:99999/x?sig=1",
        "/x y?sig=a b", "/中文?sig=中文", "/x%zz?a=%zz", "/~a/%7Eb?c=~%7E", "/a|b?c=d|e", "/a\"b?c=\"", "/a[b]?c=[d]", "/a<b>{c}`^?d=<e>{f}`^",
        "/é?sig=é", "/😀?sig=😀", "/a%2Fb%5cc?d=%2f", "/a//b?c", "//evil_host.example/x?sig=1", "//[::1]/x?sig=1", "//127.1/x?sig=1",
        "//evil.example./x?sig=1", "/a?b?c#d?e", "/a?b=https://evil.example/?sig=1", "/a;b=c?d", "/:x?a", "x:y/z?a",
    ];

    public string Name => "describe_redirect";

    public IEnumerable<object> Lines() =>
        from request in Requests
        from location in Locations
        select (object)new { request, location, described = Describe(new Uri(request), location) };

    private static string? Describe(Uri request, string location) =>
        Uri.TryCreate(location, UriKind.RelativeOrAbsolute, out var target) ? SecretRedactor.DescribeRedirect(request, target) : null;
}

/// <summary>兩個 log 寫進檔案的完整內容（含 BOM 與換行）。</summary>
internal sealed class LogFilesGolden : IGolden
{
    private static readonly (string Time, int OffsetMinutes)[] Times =
    [
        ("2026-10-24T02:07:33.1239999Z", 480), ("2026-01-01T00:00:00Z", 0), ("2026-12-31T23:59:59.9999999Z", 345), ("2026-03-01T01:02:03.0004Z", -210),
        ("0001-01-01T14:00:00Z", -840), ("9999-12-31T09:59:59.999Z", 840), ("2026-03-01T01:02:03.0100000Z", -30),
    ];

    private static readonly string?[] Resources = ["core", null, "", " ", "　", "a\tb", "a\r\nb", "ghp_TESTTOKEN00000000000"];

    private static readonly (int? Remaining, int? Limit)[] Quotas = [(4870, 5000), (null, null), (0, null), (null, 5000), (-1, int.MaxValue)];

    private static readonly long[] ElapsedTicks = [0, -1, 9_999, 10_000, 1_829_000, long.MaxValue, long.MinValue, 36_000_000_000];

    private static readonly string[] Notes =
        ["paused", "", " ", "a\r\nb\nc\rd", "\r\r\n\n", "a\u2028b\u0085c\vd", "Authorization: x\r\ny", "https://evil.example/a?b\r\nc", "中文 😀"];

    public string Name => "log_files";

    public IEnumerable<object> Lines()
    {
        foreach (var (time, offset) in Times)
        {
            yield return Entry(time, offset, 200, "core", 1, 2, 10_000, null);
            yield return Note(time, offset, "x");
            yield return Message(time, offset, "情境", "訊息");
        }

        var (now, zone) = Times[0];
        foreach (var resource in Resources)
        {
            foreach (var (remaining, limit) in Quotas)
            {
                yield return Entry(now, zone, 0, resource, remaining, limit, 0, null);
            }
        }

        foreach (var elapsed in ElapsedTicks)
        {
            yield return Entry(now, zone, 304, "core", 1, 2, elapsed, null);
        }

        foreach (var retryAfter in (int[])[0, 60, int.MaxValue])
        {
            yield return Entry(now, zone, 429, null, null, null, 0, retryAfter);
        }

        foreach (var note in Notes)
        {
            yield return Note(now, zone, note);
            yield return Message(now, zone, "情境", note);
            yield return Message(now, zone, note, "訊息");
        }
    }

    private static object Entry(string time, int offset, int status, string? resource, int? remaining, int? limit, long elapsedTicks, int? retryAfter)
    {
        var entry = new ApiLogEntry("GET", new Uri("https://api.github.com/user"), status, resource, remaining, limit,
            TimeSpan.FromTicks(elapsedTicks), null, retryAfter);
        return new
        {
            kind = "entry", time, offset, status, resource, remaining, limit, elapsedTicks, retryAfter,
            file = Written("api.log", directory => new ApiLog(directory, new SecretRedactor(), Clock(time, offset)).Write(entry)),
        };
    }

    private static object Note(string time, int offset, string text) => new
    {
        kind = "note", time, offset, text,
        file = Written("api.log", directory => new ApiLog(directory, new SecretRedactor(), Clock(time, offset)).Note(text)),
    };

    private static object Message(string time, int offset, string context, string text) => new
    {
        kind = "message", time, offset, context, text,
        file = Written("error.log", directory => new ErrorLog(directory, new SecretRedactor(), Clock(time, offset)).WriteMessage(context, text)),
    };

    private static FixedTime Clock(string time, int offset) =>
        new(DateTimeOffset.Parse(time, System.Globalization.CultureInfo.InvariantCulture), TimeSpan.FromMinutes(offset));

    private static string Written(string name, Action<string> write)
    {
        var directory = Directory.CreateTempSubdirectory("iigy-golden-");
        try
        {
            write(directory.FullName);
            return System.Text.Encoding.UTF8.GetString(File.ReadAllBytes(Path.Combine(directory.FullName, name)));
        }
        finally
        {
            directory.Delete(recursive: true);
        }
    }

    private sealed class FixedTime(DateTimeOffset now, TimeSpan offset) : TimeProvider
    {
        public override TimeZoneInfo LocalTimeZone { get; } = TimeZoneInfo.CreateCustomTimeZone("golden", offset, "golden", "golden");

        public override DateTimeOffset GetUtcNow() => now;
    }
}
