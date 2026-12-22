using System.Net;
using System.Text;
using IsItGreenYet.Core.GitHub;
using IsItGreenYet.Core.GitHub.Dto;
using IsItGreenYet.Core.Logging;
using IsItGreenYet.Core.Models;

namespace IsItGreenYet.Golden;

/// <summary>Link header 的 rel="next"。</summary>
internal sealed class LinkHeaderGolden : IGolden
{
    private static readonly string[] Pieces =
    [
        "<https://a/x?p=2>", "<https://a/x?p=3,4;5>", "<>", "< >", "< https://a/b >", "<\u3000https://a/c\u00A0>", "<https://a/中文>", "<", ">", "https://a/x",
        ";", ",", " ", "\t", "; rel=\"next\"", ";rel=next", "; REL = \"NEXT\"", "; rel=\"last next\"", "; rel=\"next\tlast\"", "; rel=\"\tnext \"",
        "; rel=\"nextpage\"", "; rel=\"prev\"", "; rel=prev next", "; rel=next ", "; rel=", "; rel", "; next", "; =next", "; rel=\"next", "; rel=\"a,b\" ",
        "; rel='next'", "; rel=\"next\"x", "; rel=\"x\"next", "; title=\"rel=next; , <y>\"", "; title=\"; rel=next\"; rel=next", "; rel\u3000=\u3000next",
        "; rel=\u00A0\"next\"", "; ｒｅｌ=next", "; rel=neXt;", ", ", "; rel==next", "; a=b; rel=next", "; rel=\"\"", "\"", "; rel=\"next\"; rel=\"prev\"",
    ];

    public string Name => "link_header";

    public IEnumerable<object> Lines()
    {
        foreach (var text in (string?[])[null, "", " ", "\u3000", .. Pieces, .. Pieces.Select(piece => "<https://a/x>" + piece)])
        {
            yield return Line(text);
        }

        var random = new Random(20261223);
        for (var round = 0; round < 600; round++)
        {
            yield return Line(string.Concat(Enumerable.Range(0, random.Next(2, 9)).Select(_ => Pieces[random.Next(Pieces.Length)])));
        }
    }

    private static object Line(string? header) => new { header, next = LinkHeader.Next(header) };
}

/// <summary>log 的最後 N 行：換行、BOM、不合法與被切開的 UTF-8、超長的行。</summary>
internal sealed class LogTailGolden : IGolden
{
    private static readonly byte[][] Pieces =
    [
        "a"u8.ToArray(), "b c"u8.ToArray(), "\n"u8.ToArray(), "\r"u8.ToArray(), "\r\n"u8.ToArray(), "\n\r"u8.ToArray(), "中"u8.ToArray(), "é"u8.ToArray(),
        "😀"u8.ToArray(), "\uFEFF"u8.ToArray(), "\u2028"u8.ToArray(), "\u0085"u8.ToArray(), "\v\f\0"u8.ToArray(), "\e[31m"u8.ToArray(),
        [0xFF], [0xC0, 0x80], [0xE4], [0xE4, 0xB8], [0xB8, 0xAD], [0xF0, 0x9F], [0xF0, 0x9F, 0x98], [0xED, 0xA0, 0x80], [0xF4, 0x90, 0x80, 0x80],
        [0xF5, 0x80], [0xE0, 0x80, 0x80], [0xC3], [0x80], [0xEF, 0xBB], [0xEF, 0xBB, 0xBF],
    ];

    public string Name => "log_tail";

    public IEnumerable<object> Lines()
    {
        yield return Line([], 5, 1);
        foreach (var piece in Pieces)
        {
            yield return Line(piece, 5, 1);
            yield return Line([.. piece, .. piece], 5, 2);
            yield return Line([.. "x"u8, .. piece, .. "y"u8], 5, 1);
        }

        var random = new Random(20261223);
        for (var round = 0; round < 500; round++)
        {
            var bytes = Enumerable.Range(0, random.Next(1, 14)).SelectMany(_ => Pieces[random.Next(Pieces.Length)]).ToArray();
            yield return Line(bytes, random.Next(1, 6), random.Next(1, 7));
        }

        // 上限前後的長度；最後一組剛好裁在代理對中間。
        foreach (var length in (int[])[LogTail.MaxLineLength - 1, LogTail.MaxLineLength, LogTail.MaxLineLength + 1, (2 * LogTail.MaxLineLength) + 1])
        {
            yield return Long("x", length, "");
            yield return Long("中", length, "\n");
            yield return Long("😀", (length / 2) + 1, "");
            yield return Long("😀", (length / 2) + 1, "z\r\nend");
        }
    }

    private static object Line(byte[] bytes, int maxLines, int chunk) =>
        new { bytes = Convert.ToBase64String(bytes), maxLines, chunk, lines = Read(bytes, maxLines, chunk) };

    /// <summary>超長的行只寫重複的文字與次數，結果寫長度與前後幾個字元。</summary>
    private static object Long(string text, int count, string ending)
    {
        var bytes = Encoding.UTF8.GetBytes("head" + string.Concat(Enumerable.Repeat(text, count)) + ending);
        var lines = Read(bytes, 5, 1000)
            .Select(line => new { length = line.Length, start = line[..Math.Min(4, line.Length)], end = line[^Math.Min(4, line.Length)..] });
        return new { repeated = text, count, ending, chunk = 1000, lines };
    }

    private static IReadOnlyList<string> Read(byte[] bytes, int maxLines, int chunk) =>
        LogTail.ReadLastLinesAsync(new ChunkedStream(bytes, chunk), maxLines, CancellationToken.None).GetAwaiter().GetResult();

    /// <summary>每次最多給固定的位元組數。</summary>
    private sealed class ChunkedStream(byte[] content, int chunk) : MemoryStream(content)
    {
        public override ValueTask<int> ReadAsync(Memory<byte> buffer, CancellationToken cancellationToken = default) =>
            base.ReadAsync(buffer[..Math.Min(chunk, buffer.Length)], cancellationToken);
    }
}

/// <summary>錯誤分類：狀態碼、限流 header 與訊息的組合。</summary>
internal sealed class ErrorClassifierGolden : IGolden
{
    private const string Date = "Sat, 24 Oct 2026 02:07:33 GMT";

    private static readonly int[] Statuses =
    [
        -1, 0, 99, 100, 199, 200, 201, 204, 299, 300, 301, 302, 304, 307, 308, 399, 400, 401, 403, 404, 405, 409, 410, 422, 429, 451, 499, 500, 502, 503,
        599, 600, 999,
    ];

    /// <summary>.NET 的 int.TryParse 接受與不接受的寫法。</summary>
    private static readonly string?[] Numbers =
    [
        null, "", " ", "0", "00", "-0", "+0", " 0", "0 ", "\t0\r\n", "\v0\f", "0\0", "0 \0", "0\0 ", "\00", "　0", "0　", "\u00A00", "\u00850", "0.0", "0,0", "0x0", "０", "٠",
        "1", "60", "060", "+60", "-60", "--1", "+", "-", "- 1", "1 1", "1e2", "2147483647", "2147483648", "-2147483648", "-2147483649", "99999999999999999999",
        "−1", "(1)", "1-",
    ];

    private static readonly string?[] Resets =
    [
        "1792807753", "1792807648", "1792807649", "1792807647", "0", "-1", "253402300799", "253402300800", "-62135596800", "-62135596801",
        "9223372036854775807", "9223372036854775808", " 1792807753 ", "+1792807753", "1792807753.5", "soon", "",
    ];

    private static readonly string?[] Dates = [Date, " Sat, 24 Oct 2026 02:07:33 GMT ", "sat, 24 OCT 2026 02:07:33 GMT", "Sun, 24 Oct 2026 02:07:33 GMT", "2026-10-24T02:07:33Z", ""];

    private static readonly string?[] Messages =
    [
        null, "", "secondary rate limit", "SECONDARY RATE LIMIT", "a Secondary Rate Limit b", "ſecondary rate limit", "secondary rate lımıt", "secondary rate lİmit",
        "secondary  rate limit", "secondary\u00A0rate limit", "Resource not accessible by x", "Resource not accessible by", "Resource not accessible b",
        "resource not accessible by x", " Resource not accessible by x", "\u200BResource not accessible by x", "Resource\u00ADnot accessible by",
        "Resource not accessible by secondary rate limit", "API rate limit exceeded",
    ];

    public string Name => "error_classifier";

    public IEnumerable<object> Lines()
    {
        foreach (var status in Statuses)
        {
            yield return Line(status, null, null, null, null, null);
            yield return Line(status, "30", "0", "1792807753", Date, "secondary rate limit");
            yield return Line(status, null, "1", null, null, "Resource not accessible by x");
        }

        foreach (var number in Numbers)
        {
            yield return Line(403, number, null, null, null, null);
            yield return Line(429, null, number, "1792807753", Date, null);
        }

        foreach (var reset in Resets)
        {
            foreach (var date in Dates)
            {
                yield return Line(403, null, "0", reset, date, null);
            }

            yield return Line(429, "120", "0", reset, Date, null);
        }

        foreach (var message in Messages)
        {
            yield return Line(403, null, null, null, null, message);
            yield return Line(429, null, null, null, null, message);
        }
    }

    private static object Line(int status, string? retryAfter, string? remaining, string? reset, string? date, string? message)
    {
        var headers = new Dictionary<string, string?>(StringComparer.OrdinalIgnoreCase)
        {
            ["retry-after"] = retryAfter, ["x-ratelimit-remaining"] = remaining, ["x-ratelimit-reset"] = reset, ["date"] = date,
        };
        return new
        {
            status, retryAfter, remaining, reset, date, message,
            read = Result(ErrorClassifier.Classify(status, headers.GetValueOrDefault, message)),
            write = Result(ErrorClassifier.ClassifyWrite(status, headers.GetValueOrDefault, message)),
        };
    }

    private static object Result(ErrorClassification result) => new
    {
        outcome = result.Outcome.ToString(), limitKind = result.LimitKind?.ToString(), wait = result.Wait?.Ticks, result.HasRetryAfter,
        result.InsufficientPermission, writeRejected = result.WriteRejected?.ToString(),
    };
}

/// <summary>Date header 與 API 回應裡的時間。</summary>
internal sealed class GitHubTimesGolden : IGolden
{
    private static readonly string[] HttpDates =
    [
        "Sat, 24 Oct 2026 02:07:33 GMT", "Sun, 24 Oct 2026 02:07:33 GMT", "sat, 24 oct 2026 02:07:33 GMT", "SAT, 24 OCT 2026 02:07:33 GMT", "Sat, 24 Oct 2026 02:07:33 gmt",
        "Sat, 24 Oct 2026 02:07:33 UTC", "Sat, 24 Oct 2026 02:07:33 +0000", "Sat, 24 Oct 2026 02:07:33", "Sat,24 Oct 2026 02:07:33 GMT", "Sat,  24 Oct 2026 02:07:33 GMT",
        "Sat 24 Oct 2026 02:07:33 GMT", " Sat, 24 Oct 2026 02:07:33 GMT", "Sat, 24 Oct 2026 02:07:33 GMT\t", "Sat, 24 Oct 2026  02:07:33 GMT", "Sat, 24 Oct 26 02:07:33 GMT",
        "Saturday, 24-Oct-26 02:07:33 GMT", "Sat Oct 24 02:07:33 2026", "Sat, 24 October 2026 02:07:33 GMT", "Sat, 24 Okt 2026 02:07:33 GMT", "Sat, 24 Oct 2026 2:07:33 GMT",
        "Sat, 24 Oct 2026 02:07:60 GMT", "Sat, 24 Oct 2026 02:60:33 GMT", "Sat, 24 Oct 2026 24:00:00 GMT", "Sun, 25 Oct 2026 24:00:00 GMT", "Sat, 31 Oct 2026 23:59:59 GMT",
        "Sat, 32 Oct 2026 02:07:33 GMT", "Sat, 00 Oct 2026 02:07:33 GMT", "Sun, 29 Feb 2026 02:07:33 GMT", "Thu, 29 Feb 2024 02:07:33 GMT", "Mon, 01 Jan 0001 00:00:00 GMT",
        "Fri, 31 Dec 9999 23:59:59 GMT", "Sat, 01 Jan 0000 00:00:00 GMT", "Sun, 6 Nov 1994 08:49:37 GMT", "Sun, 06 Nov 1994 08:49:37 GMT", "Sun, 06 Nov 1994 08:49:37.5 GMT",
        "Sat, 24 Oct 2026 02:07:33 GMT x", "Sat, ２４ Oct 2026 02:07:33 GMT", "Sat, 24 Oct 2026 02:07:33　GMT", "Sat, +4 Oct 2026 02:07:33 GMT", "", " ", "0", "now",
        "Sat, 24 Oct 2026 02.07.33 GMT", "Sat, 24 Oct 2026 02:07:33Z GMT", "Şat, 24 Oct 2026 02:07:33 GMT", "ſat, 24 Oct 2026 02:07:33 GMT",
    ];

    private static readonly string[] Clocks =
    [
        "2026-10-24T02:07:33", "0001-01-01T00:00:00", "0001-01-01T14:00:00", "9999-12-31T23:59:59", "9999-12-31T09:59:59", "2024-02-29T00:00:00", "2026-02-29T00:00:00",
        "2026-10-24T24:00:00", "2026-10-24T23:59:60",
    ];

    private static readonly string[] Suffixes =
    [
        "", "Z", "z", "+00:00", "-00:00", "+08:00", "-08:00", "+0800", "+08", "+8:00", "+14:00", "+14:01", "-14:00", "-14:01", "+23:59", "+08:60", "+99:00", " +08:00", " Z", "Z ", "GMT",
        ".Z", ".1Z", ".1234567Z", ".12345678Z", ".0000000Z", ".", ".5", ".123+08:00", ".123 Z", ",5Z", "Z+08:00", "+08:00:00", "+08：00", "−08:00", ".１Z", "+0a:00", "+-8:00",
        "+8", "+800", "+8:0", "+8:", "+08:0", "+080:0", "+888", "+1400", "-9:59", "+", "-", "+:00", "+8:００",
    ];

    private static readonly string[] Others =
    [
        "", " ", "2026-10-24", "2026-10-24 02:07:33Z", "2026-10-24t02:07:33Z", "2026-1-2T02:07:33Z", "26-10-24T02:07:33Z", "+026-10-24T02:07:33Z", "12026-10-24T02:07:33Z",
        "2026/10/24T02:07:33Z", "2026-10-24T2:07:33Z", "2026-10-24T02:07Z", "2026-10-24T02:07:3Z", "　2026-10-24T02:07:33Z\u00A0", "2026-10-24T02:07:33Z\0", "yesterday",
        "２026-10-24T02:07:33Z", "2026-13-24T02:07:33Z", "2026-00-24T02:07:33Z", "2026-10-00T02:07:33Z", "0000-10-24T02:07:33Z", "2026-10-24T-2:07:33Z", "2026-10-24T02:07:33.-5Z",
        "2026-10-24T02:07:33\n", "2026-10-24T02:07:33Z2026-10-24T02:07:33Z",
    ];

    public string Name => "github_times";

    public IEnumerable<object> Lines()
    {
        foreach (var text in HttpDates)
        {
            yield return new { kind = "http", text, ticks = ErrorClassifier.ParseHttpDate(text)?.UtcTicks };
        }

        foreach (var text in Clocks.SelectMany(clock => Suffixes.Select(suffix => clock + suffix)).Concat(Others))
        {
            yield return new { kind = "api", text, ticks = DtoMapper.TryParseTime(text, out var at) ? at.UtcTicks : (long?)null };
        }
    }
}

/// <summary>整條路徑（狀態碼、header、body → ApiResult）：每個端點的項目逐欄換成別的值。</summary>
internal sealed class GitHubItemsGolden : IGolden
{
    /// <summary>每個端點一筆欄位齊全的項目（欄位名稱、JSON），逐欄換成別的值。</summary>
    private static readonly (string Endpoint, string Prefix, string Suffix, (string Name, string Json)[] Fields)[] Items =
    [
        ("user", "", "", [("id", "1"), ("login", "\"a\""), ("type", "\"User\"")]),
        ("repos", "[", "]",
        [
            ("id", "1"), ("name", "\"r\""), ("full_name", "\"o/r\""), ("owner", "{\"id\":2,\"login\":\"o\",\"type\":\"User\"}"), ("private", "true"), ("fork", "false"),
            ("archived", "false"), ("disabled", "false"), ("pushed_at", "\"2026-10-24T01:58:12Z\""), ("default_branch", "\"main\""), ("html_url", "\"u\""),
            ("permissions", "{\"push\":true}"),
        ]),
        ("workflows", "{\"workflows\":[", "]}", [("id", "1"), ("name", "\"n\""), ("path", "\"p\""), ("state", "\"active\""), ("html_url", "\"u\"")]),
        ("runs", "{\"total_count\":1,\"workflow_runs\":[", "]}",
        [
            ("id", "1"), ("name", "\"n\""), ("display_title", "\"t\""), ("run_number", "5"), ("run_attempt", "2"), ("event", "\"push\""), ("status", "\"s\""),
            ("conclusion", "\"c\""), ("workflow_id", "7"), ("head_branch", "\"b\""), ("head_sha", "\"h\""), ("path", "\"p\""), ("actor", "{\"id\":3,\"login\":\"x\"}"),
            ("triggering_actor", "{\"login\":\"y\"}"), ("run_started_at", "\"2026-10-24T01:00:05Z\""), ("created_at", "\"2026-10-24T01:00:00Z\""),
            ("updated_at", "\"2026-10-24T01:05:00.5+08:00\""), ("html_url", "\"u\""), ("pull_requests", "[{\"number\":3},null,{},{\"number\":3},{\"number\":1}]"),
            ("head_repository", "{\"id\":4,\"full_name\":\"o/f\",\"html_url\":\"v\"}"),
        ]),
        ("pulls", "[", "]", [("number", "9"), ("html_url", "\"u\""), ("head", "{\"ref\":\"r\",\"sha\":\"s\",\"repo\":{\"id\":1,\"full_name\":\"o/r\"}}")]),
        ("jobs", "{\"jobs\":[", "]}",
        [
            ("id", "1"), ("name", "\"n\""), ("status", "\"completed\""), ("conclusion", "\"success\""), ("started_at", "\"2026-10-24T01:00:05Z\""), ("completed_at", "null"),
            ("html_url", "\"u\""),
        ]),
        ("rate_limit", "{\"resources\":{\"core\":", "}}", [("limit", "5000"), ("remaining", "1"), ("used", "2"), ("reset", "1792809000")]),
        ("release", "", "", [("tag_name", "\"v1\""), ("html_url", "\"u\"")]),
    ];

    /// <summary>換上去的值：各種型別、數字的邊界與寫法、空白、跳脫字元。</summary>
    private static readonly string[] Replacements =
    [
        "null", "0", "-1", "2147483648", "9223372036854775808", "1.0", "true", "\"\"", "\" \"", "\"\\u3000\"", "\"a/b\"", "[]", "{}",
    ];

    public string Name => "github_items";

    public IEnumerable<object> Lines()
    {
        foreach (var (endpoint, prefix, suffix, fields) in Items)
        {
            foreach (var (name, _) in fields)
            {
                yield return ApiCase.Of(endpoint, 200, [], prefix + Item(fields, name, null) + suffix);
                foreach (var replacement in Replacements)
                {
                    yield return ApiCase.Of(endpoint, 200, [], prefix + Item(fields, name, replacement) + suffix);
                }
            }
        }
    }

    /// <summary>拿掉 <paramref name="changed"/>（<paramref name="value"/> 是 null），或換成別的 JSON。</summary>
    private static string Item((string Name, string Json)[] fields, string changed, string? value) =>
        "{" + string.Join(",", fields
            .Where(field => value is not null || field.Name != changed)
            .Select(field => $"\"{field.Name}\":{(field.Name == changed ? value : field.Json)}")) + "}";
}

/// <summary>整條路徑：整份內容的各種錯誤、header 的組合、每個端點遇到每種狀態碼。</summary>
internal sealed class GitHubResponsesGolden : IGolden
{
    /// <summary>對每個端點都有意義的整份內容。</summary>
    private static readonly string[] Bodies =
    [
        "", " \t\r\n", "\u00A0", "null", " null ", "[]", "{}", "[null]", "[[]]", "[1]", "0", "\"x\"", "true", "{", "[", "{}x", "{} {}", "[],", "{\"a\":1,}", "[1,]", "{a:1}", "{'a':1}", "/**/{}", "{}//",
        "NaN", "\uFEFF{}", "{\"id\":1,\"id\":2,\"login\":\"a\"}", "{\"id\":\"x\",\"id\":2,\"login\":\"a\"}", "{\"ID\":1,\"Login\":\"a\"}", "{\"\\u0069d\":1,\"login\":\"\\ud83d\\ude00\"}",
        "{\"id\":1,\"login\":\"\\ud83d\"}", "{\"id\":1,\"login\":\"a\",\"z\":\"\\ud83d\"}", "{\"id\":1,\"login\":\"a\",\"z\":1e999}", "{\"id\":1,\"login\":\"a\",\"z\":01}",
        "{\"id\":1,\"login\":\"a\\u0000b\"}", "{\"id\":1,\"login\":\"a\nb\"}", "{\"id\":1,\"login\":\"\\x\"}", "{\"id\":-0,\"login\":\"a\"}", "{\"id\":9223372036854775807,\"login\":\"a\"}",
        "{\"total_count\":\"x\"}", "{\"total_count\":null,\"workflows\":[],\"workflow_runs\":[],\"jobs\":[]}", "{\"workflows\":{},\"workflow_runs\":{},\"jobs\":{}}",
        "{\"jobs\":[{\"id\":1,\"name\":\"n\",\"status\":\"s\"}],\"jobs\":[]}", "{\"message\":\"m\"}", "{\"message\":null}", "{\"message\":1}", "{\"message\":\"a\",\"message\":\"b\"}",
    ];

    private static readonly (string Name, string Value)[][] HeaderSets =
    [
        [],
        [("ETag", "W/\"x\""), ("Link", "<https://api.github.com/x?page=2>; rel=\"next\"")],
        [("ETag", ""), ("Link", "")],
        [("Link", "<https://a/1>; rel=\"prev\""), ("Link", "<https://a/2>; rel=\"next\"")],
        [("x-ratelimit-limit", "5000"), ("x-ratelimit-remaining", "0"), ("x-ratelimit-used", "5000"), ("x-ratelimit-reset", "1792807753"), ("x-ratelimit-resource", "core"), ("Date", "Sat, 24 Oct 2026 02:07:33 GMT")],
        [("X-RateLimit-Remaining", " 7 "), ("x-ratelimit-limit", "x")],
        [("x-ratelimit-resource", "")],
        [("x-ratelimit-remaining", "0"), ("x-ratelimit-remaining", "0")],
        [("Retry-After", "60")],
        [("Retry-After", "0")],
        [("x-poll-interval", "60"), ("X-GitHub-SSO", "required; url=x"), ("X-OAuth-Scopes", ""), ("X-Accepted-OAuth-Scopes", "repo, read:org"), ("X-Accepted-GitHub-Permissions", "actions=read")],
        [("x-poll-interval", "0")],
        [("Deprecation", "")],
        [("Sunset", "x")],
    ];

    private static readonly string[] Endpoints = ["user", "repos", "workflows", "runs", "run", "pulls", "jobs", "rate_limit", "release", "cancel", "log"];

    public string Name => "github_responses";

    public IEnumerable<object> Lines()
    {
        foreach (var body in Bodies)
        {
            foreach (var endpoint in (string[])["user", "repos", "runs", "jobs", "release"])
            {
                yield return ApiCase.Of(endpoint, 200, [], body);
            }

            yield return ApiCase.Of("user", 404, [], body);
            yield return ApiCase.Of("cancel", 422, [], body);
        }

        // 不合法的 UTF-8：用到的字串、沒用到的字串、欄位名稱、錯誤訊息。
        foreach (var (before, after) in ((string, string)[])[("{\"id\":1,\"login\":\"a", "\"}"), ("{\"id\":1,\"login\":\"a\",\"z\":\"", "\"}"), ("{\"id\":1,\"login\":\"a\",\"z", "\":1}"), ("", "{\"id\":1,\"login\":\"a\"}"), ("{\"message\":\"m", "\"}")])
        {
            foreach (var invalid in (byte[][])[[0xFF], [0xE4, 0xB8], [0xED, 0xA0, 0x80]])
            {
                byte[] body = [.. Encoding.UTF8.GetBytes(before), .. invalid, .. Encoding.UTF8.GetBytes(after)];
                yield return ApiCase.Of("user", 200, [], body);
                yield return ApiCase.Of("user", 404, [], body);
            }
        }

        foreach (var headers in HeaderSets)
        {
            foreach (var status in (int[])[200, 403])
            {
                yield return ApiCase.Of("runs", status, headers, "{}");
                yield return ApiCase.Of("cancel", status, headers, "{}");
                yield return ApiCase.Of("log", status, headers, "{}");
            }
        }

        foreach (var endpoint in Endpoints)
        {
            foreach (var status in (int[])[200, 201, 204, 206, 300, 303, 304, 400, 401, 403, 404, 409, 410, 422, 429, 500, 503])
            {
                yield return ApiCase.Of(endpoint, status, [], "{\"message\":\"Resource not accessible by x\"}");
            }
        }
    }

}

/// <summary>把一個固定的回應交給 C# 版的 GitHubApi，連同結果寫成一行。</summary>
internal static class ApiCase
{
    private static readonly RepoInfo Repo = new(2001, "octo-org/sample-app", "sample-app", 3001, "octo-org", "Organization",
        IsPrivate: false, IsFork: false, IsArchived: false, IsDisabled: false, "main", "https://github.com/octo-org/sample-app", null, RepoCategory.Organization);

    /// <summary>不寫進檔案的狀態碼，檔案才不會太大。</summary>
    private const int DefaultStatus = 200;

    public static object Of(string endpoint, int status, (string Name, string Value)[] headers, string body)
    {
        var line = Of(endpoint, status, headers, Encoding.UTF8.GetBytes(body));
        line.Remove("bytes");
        line["body"] = body;
        return line;
    }

    /// <summary>不是合法 UTF-8 的 body 寫成 base64。</summary>
    public static Dictionary<string, object> Of(string endpoint, int status, (string Name, string Value)[] headers, byte[] body)
    {
        var handler = new Handler(() =>
        {
            var response = new HttpResponseMessage((HttpStatusCode)status) { Content = new ByteArrayContent(body) };
            foreach (var header in headers.GroupBy(header => header.Name, header => header.Value, StringComparer.OrdinalIgnoreCase))
            {
                response.Headers.TryAddWithoutValidation(header.Key, header);
            }

            return response;
        });
        using var client = new GitHubClient(handler, new NoCache(), () => null, null, TimeProvider.System, "golden");
        var api = new GitHubApi(client);
        var none = CancellationToken.None;
        var result = endpoint switch
        {
            "user" => Result(api.GetUserAsync(none).Result, value => new { value.UserId, value.Login }),
            "repos" => Result(api.GetRepoPageAsync(GitHubApi.RepoListUrl(false, false), none).Result, page => page.Repos.Select(repo => new
            {
                repo.Id, repo.FullName, repo.Name, repo.OwnerId, repo.OwnerLogin, repo.OwnerType, repo.IsPrivate, repo.IsFork, repo.IsArchived, repo.IsDisabled,
                repo.DefaultBranch, repo.HtmlUrl, pushedAt = repo.PushedAt?.UtcTicks, canPush = page.CanPush[repo.Id],
            })),
            "workflows" => Result(api.GetWorkflowsAsync(Repo, none).Result, list => list.Select(item => new { item.RepoId, item.Id, item.Name, item.Path, item.State, item.HtmlUrl })),
            "runs" => Result(api.GetRunsAsync(Repo, none).Result, list => list.Select(Run)),
            "run" => Result(api.GetRunAsync(Repo, 1, none).Result, Run),
            "pulls" => Result(api.GetOpenPullRequestsAsync(Repo, none).Result,
                list => list.Select(item => new { item.RepoId, item.Number, item.HeadRepoId, item.HeadRepoFullName, item.HeadRef, item.HeadSha, item.HtmlUrl })),
            "jobs" => Result(api.GetJobsAsync(Repo, 1, none).Result, list => list.Select(item => new
            {
                item.Id, item.Name, item.Status, item.Conclusion, startedAt = item.StartedAt?.UtcTicks, completedAt = item.CompletedAt?.UtcTicks, item.HtmlUrl,
            })),
            "rate_limit" => Result(api.GetRateLimitAsync(none).Result, Quota),
            "release" => Result(api.GetLatestReleaseAsync(true, none).Result, value => new { value.TagName, value.HtmlUrl }),
            "cancel" => Result(api.CancelRunAsync(Repo, 1, none).Result, _ => new { }),
            _ => Result(api.GetJobLogTailAsync(Repo, 1, 5, none).Result.Result, _ => new { }),
        };
        var line = new Dictionary<string, object> { ["endpoint"] = endpoint, ["bytes"] = Convert.ToBase64String(body), ["result"] = result };
        if (status != DefaultStatus)
        {
            line["status"] = status;
        }

        if (headers.Length > 0)
        {
            line["headers"] = headers.Select(header => (string[])[header.Name, header.Value]);
        }

        return line;
    }

    private static object Run(RunInfo run) => new
    {
        run.Id, run.RepoId, run.WorkflowId, run.WorkflowName, run.Path, run.RunNumber, run.RunAttempt, run.DisplayTitle, run.Event, run.Status, run.Conclusion,
        run.HeadBranch, run.HeadSha, run.HeadRepoId, run.HeadRepoFullName, run.HeadRepoHtmlUrl, run.ActorId, run.ActorLogin, run.TriggeringActorLogin,
        run.PullRequestNumbers, runStartedAt = run.RunStartedAt?.UtcTicks, createdAt = run.CreatedAt.UtcTicks, updatedAt = run.UpdatedAt.UtcTicks, run.HtmlUrl,
    };

    private static object Quota(RateLimitSnapshot quota) =>
        new { quota.Limit, quota.Remaining, quota.Used, quota.ResetEpoch, quota.Resource, serverDate = quota.ServerDate?.UtcTicks };

    /// <summary>只寫不是預設值的欄位，檔案才不會太大；JSON 錯誤的說明兩邊的函式庫不同，只留前面的分類。</summary>
    private static Dictionary<string, object> Result<T>(ApiResult<T> result, Func<T, object> project)
        where T : class
    {
        var message = result.Message is { } text && text.StartsWith("JSON 格式錯誤", StringComparison.Ordinal) ? "JSON 格式錯誤" : result.Message;
        var fields = new (string Name, object? Value)[]
        {
            ("outcome", result.Outcome.ToString()), ("value", result.Value is { } value ? project(value) : null), ("statusCode", result.StatusCode == DefaultStatus ? null : result.StatusCode),
            ("rateLimit", result.RateLimit is { } quota ? Quota(quota) : null),
            ("cacheEntry", result.CacheEntry is { } entry ? new { entry.Url, entry.ETag, entry.NextUrl, entry.ItemIds } : null),
            ("movedTo", result.MovedTo?.ToString()), ("limitKind", result.LimitKind?.ToString()), ("retryWait", result.RetryWait?.Ticks),
            ("hasRetryAfter", result.HasRetryAfter ? true : null), ("insufficientPermission", result.InsufficientPermission ? true : null),
            ("acceptedPermissions", result.AcceptedPermissions), ("oauthScopes", result.OAuthScopes), ("acceptedOauthScopes", result.AcceptedOAuthScopes),
            ("message", message), ("pollInterval", result.PollInterval?.Ticks), ("deprecated", result.Deprecated ? true : null), ("sso", result.Sso),
            ("writeRejected", result.WriteRejected?.ToString()), ("notDispatched", result.Dispatched ? null : true),
        };
        return fields.Where(field => field.Value is not null).ToDictionary(field => field.Name, field => field.Value!);
    }

    private sealed class Handler(Func<HttpResponseMessage> respond) : HttpMessageHandler
    {
        protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken) => Task.FromResult(respond());
    }

    private sealed class NoCache : IHttpCacheStore
    {
        public HttpCacheEntry? Get(string url) => null;
    }
}

/// <summary><c>/repos/{owner}/{repo}</c> 的檢查與編碼；null 代表丟 ArgumentException。</summary>
internal sealed class RepoPathGolden : IGolden
{
    private static readonly string[] Parts =
    [
        "", " ", "\u3000", "\u200B", "a", "octo-org", "Sample.App_1~", " a ", "a b", "中文", "é", "e\u0301", "😀", "\u00A0x", "a%2Fb", "%", "a+b", "a&b=c", "a?b#c", "a:b@c", "a\\b", "a!b*c'd(e)",
        "a\"b<c>d", "a\tb", "a\0b", "\u007F", "[a]", "{a}|^`", "..", ".",
    ];

    public string Name => "repo_path";

    public IEnumerable<object> Lines()
    {
        foreach (var name in Parts.SelectMany(part => (string[])[part + "/r", "o/" + part, part, part + "/" + part, "o/r/" + part, "/" + part, "//" + part]))
        {
            string? path;
            try
            {
                path = GitHubClient.RepoPath(name);
            }
            catch (ArgumentException)
            {
                path = null;
            }

            yield return new { name, path };
        }
    }
}
