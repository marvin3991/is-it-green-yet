using System.Globalization;
using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Services;
using IsItGreenYet.Core.Status;

namespace IsItGreenYet.Golden;

/// <summary>用真的 SettingsService 讀寫暫存資料夾裡的 settings.json。</summary>
internal sealed class SettingsFile : IDisposable
{
    private static readonly CultureInfo UnitedStates = CultureInfo.GetCultureInfo("en-US");
    private static readonly string[] DefaultLines = Lines(new AppSettings());

    private readonly string _root = Directory.CreateTempSubdirectory("iigy-golden-").FullName;
    private int _cases;

    private string FilePath => Path.Combine(_root, _cases.ToString(CultureInfo.InvariantCulture), "settings.json");

    public string Save(AppSettings settings)
    {
        new SettingsService(FilePath, UnitedStates).Save(settings);
        return new UTF8Encoding(false, true).GetString(File.ReadAllBytes(FilePath));
    }

    /// <summary>讀到的設定以「存回去和預設值不同的行」表示，檔案才不會太大；讀不了時是例外的型別名稱。</summary>
    public (string[]? Changed, string? Error, string Peek) Load(byte[] content)
    {
        // 每次用新的資料夾：剛改名的檔案可能還被防毒軟體開著，刪不掉。
        _cases++;
        Directory.CreateDirectory(Path.GetDirectoryName(FilePath)!);
        File.WriteAllBytes(FilePath, content);
        var service = new SettingsService(FilePath, UnitedStates);
        var peek = service.PeekLanguage() == AppLanguage.English ? "en" : "zh-Hant";
        try
        {
            var settings = service.Load();
            return service.LastRecoveryBackupPath is null
                ? (Lines(settings).Except(DefaultLines).ToArray(), null, peek)
                : (null, nameof(JsonException), peek);
        }
        catch (Exception ex)
        {
            return (null, ex.GetType().Name, peek);
        }
    }

    public void Dispose() => Directory.Delete(_root, recursive: true);

    private static string[] Lines(AppSettings settings)
    {
        using var file = new SettingsFile(settings);
        return file._first!.Split("\r\n");
    }

    private readonly string? _first;

    public SettingsFile()
    {
    }

    private SettingsFile(AppSettings settings) => _first = Save(settings);
}

/// <summary>settings.json 的寬鬆讀取：每個欄位配各種值、註解與逗號、鍵的大小寫、重複的鍵、巢狀深度。</summary>
internal sealed class SettingsReadGolden : IGolden
{
    /// <summary>System.Text.Json 預設的巢狀上限是 64。</summary>
    private static readonly int[] Depths = [1, 61, 62, 63, 64, 65, 70];

    private static readonly string[] Booleans =
    [
        "ignoreGhTokenEnv", "includeForks", "includeCollaboratorRepos", "notifyTrackedFailure", "notifyMyRunSuccess", "notifyWatchedRunDone",
        "alwaysOnTop", "runAtStartup", "minimizeToTray", "allowWriteActions", "checkForUpdates",
    ];

    private static readonly string[] Integers = ["failureToastSeconds", "successToastSeconds", "logTailLines"];

    private static readonly string[] Lists = ["repos", "workflows", "events", "statuses", "branches", "actors"];

    private static readonly string[] Common =
        ["null", "true", "false", "0", "1", "-1", "\"\"", "\"x\"", "\"true\"", "\"30\"", "[]", "{}", "[1,{\"a\":[]}]", "{\"a\":{\"b\":[1]}}"];

    private static readonly string[] Numbers =
    [
        "2", "3", "20", "60", "61", "120", "121", "5000", "5001", "30.0", "30.5", "3e1", "3E+1", "300e-1", "030", "+30", ".5", "5.", "-0", "-",
        "2147483647", "2147483648", "-2147483649", "99999999999999999999", "1e400", "-1e400", "0x10", "NaN", "Infinity", "1_000", "30 ", "30/", "30a",
    ];

    private static readonly string[] Doubles =
    [
        "599.9", "600", "600.0", "399.99999999999994", "400", "1e3", "1E3", "1.0e+3", "1e999", "-1e999", "1e-400", "0.1", "-1280.5", "1234567890123456789",
        "123456789012345680000000", "0.30000000000000004", "5e-324", "1.7976931348623157e308", "1.7976931348623159e308", "-0.0", "\"800\"", "\"NaN\"", "1e", "1.e3", "01",
    ];

    private static readonly string[] Times =
    [
        "\"2026-11-04T12:34:56+00:00\"", "\"2026-11-04T12:34:56Z\"", "\"2026-11-04T20:34:56+08:00\"", "\"2026-11-04T12:34:56.1234567Z\"", "\"2026-11-04T12:34:56.1000000+08:00\"",
        "\"2026-11-04T12:34:56.12345678901234567Z\"", "\"2026-11-04T12:34+05:30\"", "\"2026-11-04T12:34:56-03\"", "\"2026-11-04t12:34:56z\"", "\"2026-11-04 12:34:56Z\"",
        "\"2026-02-29T00:00:00Z\"", "\"2028-02-29T00:00:00Z\"", "\"not-a-date\"", "\"\"", "1798761600", "null", "true", "\"2026-11-04T12:34:56\\u002B00:00\"",
        "\"2026-11-04T12:34:60Z\"", "\"2026-11-04T24:00:00Z\"", "\"0001-01-01T00:00:00Z\"", "\"9999-12-31T23:59:59.9999999Z\"", "\"0001-01-01T00:00:00+08:00\"",
    ];

    private static readonly string[] Strings =
    [
        "\"0.3.0\"", "\" 0.3.0 \"", "\"中文\"", "\"\\u4e2d\\u6587\"", "\"\\uD83D\\uDE00\"", "\"😀\"", "\"\\uD800\"", "\"\\uDC00\"", "\"\\uD800\\u0041\"", "\"\\uD800x\"", "\"\\uD83D\\uD83D\\uDE00\"",
        "\"a\\\"b\\\\c\\/d\\b\\f\\n\\r\\t\"", "\"\\x41\"", "\"\\u12\"", "\"\\u00zz\"", "\"a\tb\"", "\"a\nb\"", "\"\u007F\u0085\u00A0\u2028\u2029\u3000\uFEFF\"", "\"unterminated", "'single'",
        "\"\\U0041\"", "\"\\\"", "\"\\u0000\"",
    ];

    public string Name => "settings_read";

    public IEnumerable<object> Lines()
    {
        using var file = new SettingsFile();
        foreach (var text in Texts().Distinct(StringComparer.Ordinal))
        {
            var (changed, error, _) = file.Load(new UTF8Encoding(false, true).GetBytes(text));
            yield return new { text, changed, error };
        }
    }

    private static IEnumerable<string> Texts()
    {
        foreach (var value in Common.Concat(["\"auto\"", "\"30s\"", "\"1m\"", "\"5m\"", "\"paused\"", "\"PAUSED\"", "\" auto\"", "\"\\u0031m\"", "\"\\uD800\"", "\"5m", "[", "{\"a\":1"]))
        {
            yield return "{\"refreshMode\":" + value + ",\"logTailLines\":300}";
            yield return "{\"previousRefreshMode\":" + value + ",\"logTailLines\":300}";
        }

        foreach (var value in Common.Concat(["\"ghCli\"", "\"pat\"", "\"Pat\"", "\"p\\u0061t\"", "\"\\uDC00\""]))
        {
            yield return "{\"authMode\":" + value + ",\"logTailLines\":300}";
        }

        foreach (var value in Common.Concat(["\"en\"", "\"EN\"", "\"zh-Hant\"", "\"zh-TW\"", "\"e\\u006E\"", "\"\\uD800\""]))
        {
            yield return "{\"language\":" + value + ",\"logTailLines\":300}";
        }

        foreach (var name in Booleans)
        {
            foreach (var value in name == Booleans[0] ? Common : ["null", "true", "false", "1"])
            {
                yield return "{\"" + name + "\":" + value + "}";
            }
        }

        foreach (var name in Integers)
        {
            foreach (var value in Common.Concat(Numbers))
            {
                yield return "{\"" + name + "\":" + value + "}";
            }
        }

        foreach (var value in Common.Concat(Doubles).Concat(Numbers))
        {
            yield return "{\"window\":{\"left\":" + value + "}}";
            yield return "{\"window\":{\"width\":" + value + ",\"height\":" + value + "}}";
        }

        foreach (var value in Common.Concat(["{\"maximized\":true}", "{\"Maximized\":1}", "{\"top\":7,\"top\":8}", "{\"other\":{\"left\":1}}"]))
        {
            yield return "{\"window\":" + value + "}";
            yield return "{\"window\":{\"left\":5},\"window\":" + value + "}";
        }

        foreach (var name in Lists)
        {
            foreach (var value in name == Lists[0]
                ? Common.Concat(["[null]", "[\"a\",null,\"a\",\"A\",\" a\"]", "[\" \",\"\\u3000\",\"\\t\",\"\u00A0\",\"\u200B\",\"\uFEFF\"]", "[\"a\",1]", "[[\"a\"]]", "[\"a\",]", "[,]", "[\"a\",,\"b\"]", "[\"a\" \"b\"]"])
                : ["null", "[\"a\",\"b\",\"a\"]"])
            {
                yield return "{\"filters\":{\"" + name + "\":" + value + ",\"attentionOnly\":true}}";
            }
        }

        foreach (var value in Common)
        {
            yield return "{\"filters\":" + value + "}";
        }

        foreach (var value in Times)
        {
            yield return "{\"lastUpdateCheckUtc\":" + value + "}";
        }

        foreach (var value in Strings.Concat(Common))
        {
            yield return "{\"lastNotifiedVersion\":" + value + "}";
            yield return "{\"filters\":{\"branches\":[" + value + "]}}";
            yield return "{\"unknown\":" + value + ",\"logTailLines\":300}";
        }

        // 時間字串裡單獨的代理字元：太短時不解碼。
        yield return """{"lastUpdateCheckUtc":"\uD800"}""";
        yield return """{"lastUpdateCheckUtc":"\uD8002026-11-04T12:34:56Z"}""";

        // 鍵：大小寫、跳脫、重複、不認得的、單獨的代理字元。
        foreach (var key in new[]
                 {
                     "logTailLines", "LogTailLines", "LOGTAILLINES", "logtaillines", "log\\u0054ailLines", "logTailLine\\u017F", "logTailLineſ", " logTailLines", "logTailLines ",
                     "log_tail_lines", "", "$id", "$type", "$ref", "$values", "\\uD800", "\\uDC00x", "x\\\"y", "a\\q", "ＬogTailLines",
                 })
        {
            yield return "{\"" + key + "\":300}";
            yield return "{\"" + key + "\":{\"a\":[1]},\"alwaysOnTop\":true}";
        }

        yield return """{"logTailLines":300,"logTailLines":400}""";
        yield return """{"logTailLines":300,"LogTailLines":400}""";
        yield return """{"logTailLines":"x","logTailLines":400}""";
        yield return """{"filters":{"repos":["a"]},"filters":{"actors":["b"]}}""";
        yield return """{"filters":{"repos":["a"],"repos":["b"]}}""";
        yield return """{"a":{"\uD800":1},"logTailLines":300}""";
        yield return """{"language":"en","alwaysOnTop":"yes"}""";
        yield return """{"alwaysOnTop":"yes","lastNotifiedVersion":"\uD800"}""";
        yield return """{"lastNotifiedVersion":"\uD800","alwaysOnTop":"yes"}""";
        yield return """{"language":"en","lastNotifiedVersion":"\uD800"}""";

        // 整份文件的外形。
        foreach (var text in new[]
                 {
                     "", " ", "\r\n\t ", "null", " null ", "nul", "nullx", "true", "1", "\"a\"", "[]", "[1,2,3]", "{}", "{ }", "{", "}", "{}{}", "{} x", "{},", "{}/", "{}//", "{}// x", "{}/**/", "{}/* x",
                     "{,}", "{\"alwaysOnTop\":true,}", "{\"alwaysOnTop\":true,,}", "{\"alwaysOnTop\":true ,\n}", "{\"alwaysOnTop\"}", "{\"alwaysOnTop\":}", "{\"alwaysOnTop\" true}", "{\"alwaysOnTop\":true \"runAtStartup\":true}",
                     "{alwaysOnTop:true}", "{'alwaysOnTop':true}", "{\"alwaysOnTop\":True}", "{\"alwaysOnTop\":truex}", "{\"alwaysOnTop\":true/**/}", "{\"alwaysOnTop\"/**/:/**/true/**/,/**/}",
                     "// c\n{\"alwaysOnTop\":true}", "/* c */ {\"alwaysOnTop\":true} // end", "/* c \n * / ** */{\"alwaysOnTop\":true}", "/*/{\"alwaysOnTop\":true}", "/**/", "//", "/", "{/}", "{/ /}",
                     "{// c\r\"alwaysOnTop\":true}", "{// c\r\n\"alwaysOnTop\":true}", "{// c\u2028\"alwaysOnTop\":true}", "{// c\u2029\n\"alwaysOnTop\":true}", "{/* c\u2028 */\"alwaysOnTop\":true}", "{// c\u0085\"alwaysOnTop\":true}",
                     "{\"futureOption\":{\"nested\":[1,2,3,],},\"alwaysOnTop\":true}", "{\"futureOption\":{\"nested\":[1,2,,3]},\"alwaysOnTop\":true}", "{\"futureOption\":[tru],\"alwaysOnTop\":true}",
                     "{\"futureOption\":[01],\"alwaysOnTop\":true}", "{\"futureOption\":[1}},\"alwaysOnTop\":true}", "{\"futureOption\":[/*a*/1/*b*/,/*c*/],\"alwaysOnTop\":true}",
                     "\u00A0{\"alwaysOnTop\":true}", "{\"alwaysOnTop\":true}\0", "{\u000B\"alwaysOnTop\":true}", "{\"alwaysOnTop\":true}\u001A",
                 })
        {
            yield return text;
        }

        // 註解放在每一種位置，物件與陣列、讀得到的欄位與跳過的欄位。
        foreach (var comment in new[] { "/**/", "//\n", " /* , */ " })
        {
            foreach (var template in new[]
                     {
                         "#{\"alwaysOnTop\":true}", "{#\"alwaysOnTop\":true}", "{\"alwaysOnTop\"#:true}", "{\"alwaysOnTop\":#true}", "{\"alwaysOnTop\":true#}", "{\"alwaysOnTop\":true}#",
                         "{\"alwaysOnTop\":true#,}", "{\"alwaysOnTop\":true,#}", "{\"alwaysOnTop\":true#,#}", "{\"alwaysOnTop\":true,#\"runAtStartup\":true}", "{\"alwaysOnTop\":true#,\"runAtStartup\":true}",
                         "{\"alwaysOnTop\":true##}", "{##}", "{#}", "{\"x\"#:1,\"alwaysOnTop\":true}", "{\"x\":#1#,\"alwaysOnTop\":true}", "{\"x\":[#1#,#],\"alwaysOnTop\":true}", "{\"x\":[1,##],\"alwaysOnTop\":true}",
                         "{\"x\":{#\"a\"#:#1#,#},\"alwaysOnTop\":true}", "{\"filters\":{\"repos\":[#\"a\"#,#\"b\"#,#]#,#}#,#\"alwaysOnTop\":true}", "{\"filters\":{\"repos\":[\"a\",#]}}", "{\"filters\":{\"repos\":[#]}}",
                         "{\"filters\":#{\"repos\":#[\"a\"]}}", "{\"filters\":{\"repos\":[\"a\"#]#}#}", "{\"filters\":{\"attentionOnly\":true,#}}", "{\"window\":{\"left\":#5#}}", "{\"window\":{\"left\":5,#}}", "{\"refreshMode\":#[1,#],\"alwaysOnTop\":true}",
                         "{\"refreshMode\":#\"5m\"}", "{\"language\":#{\"a\"#:1,#}#}", "#null#", "null#", "#", "{#,}", "{,#}", "{\"alwaysOnTop\":true,#,}", "{\"lastNotifiedVersion\":#null}", "{\"lastNotifiedVersion\"#:null}", "{\"window\"#:{}}",
                     })
            {
                yield return template.Replace("#", comment, StringComparison.Ordinal);
            }
        }

        foreach (var depth in Depths)
        {
            yield return "{\"x\":" + new string('[', depth) + new string(']', depth) + ",\"alwaysOnTop\":true}";
            yield return "{\"x\":" + string.Concat(Enumerable.Repeat("{\"a\":", depth)) + "1" + new string('}', depth) + ",\"alwaysOnTop\":true}";
            yield return "{\"language\":" + new string('[', depth) + new string(']', depth) + ",\"alwaysOnTop\":true}";
        }
    }
}

/// <summary>settings.json 的位元組：BOM、UTF-16、UTF-32 與不合法的編碼（十六進位）。</summary>
internal sealed class SettingsEncodingGolden : IGolden
{
    private const string Sample = """{"filters":{"branches":["功能/登入😀"]}}""";

    public string Name => "settings_encoding";

    public IEnumerable<object> Lines()
    {
        using var file = new SettingsFile();
        foreach (var bytes in Contents())
        {
            var (changed, error, peek) = file.Load(bytes);
            yield return new { bytes = Convert.ToHexString(bytes), changed, error, peek };
        }
    }

    private static IEnumerable<byte[]> Contents()
    {
        Encoding[] encodings =
        [
            new UTF8Encoding(true), new UTF8Encoding(false), new UnicodeEncoding(false, true), new UnicodeEncoding(true, true), new UnicodeEncoding(false, false),
            new UnicodeEncoding(true, false), new UTF32Encoding(false, true), new UTF32Encoding(true, true), new UTF32Encoding(false, false),
        ];
        foreach (var encoding in encodings)
        {
            yield return [.. encoding.Preamble, .. encoding.GetBytes(Sample)];
            yield return [.. encoding.Preamble, .. encoding.GetBytes("null")];
            yield return [.. encoding.Preamble];
            yield return [.. encoding.Preamble, 0x7B];
            yield return [.. encoding.Preamble, .. encoding.Preamble, .. encoding.GetBytes(Sample)];
            // 註解裡的殘缺字元不影響讀取。
            yield return [.. encoding.Preamble, .. encoding.GetBytes(Sample + "//"), 0x41];
            yield return [.. encoding.Preamble, .. encoding.GetBytes(Sample + "//"), 0x41, 0xD8, 0x00];
        }

        // UTF-8 裡不合法的位元組：每一段最長的錯誤子序列換成一個 U+FFFD。
        byte[][] broken =
        [
            [0xFF], [0xC0, 0x80], [0xE4, 0xB8], [0xE4, 0xB8, 0x41], [0xED, 0xA0, 0x80], [0xF0, 0x9F, 0x98], [0xF0, 0x9F, 0x98, 0x80, 0x80], [0xF4, 0x90, 0x80, 0x80],
            [0xF5, 0x80, 0x80, 0x80], [0x80, 0x80], [0xE0, 0x80, 0x80], [0xF0, 0x80, 0x80, 0x80], [0xC2, 0xC2, 0x80], [0xF1, 0x80, 0xC2, 0x80],
        ];
        foreach (var part in broken)
        {
            yield return [.. "{\"filters\":{\"branches\":[\"a"u8, .. part, .. "b\"]}}"u8];
        }

        // UTF-16 與 UTF-32 裡單獨的代理字元、超出範圍的字碼。
        yield return [0xFF, 0xFE, .. Encoding.Unicode.GetBytes("{\"filters\":{\"branches\":[\"a"), 0x00, 0xD8, .. Encoding.Unicode.GetBytes("b\"]}}")];
        yield return [0xFF, 0xFE, .. Encoding.Unicode.GetBytes("{\"filters\":{\"branches\":[\"a"), 0x00, 0xDC, 0x00, 0xDC, .. Encoding.Unicode.GetBytes("b\"]}}")];
        yield return [0xFF, 0xFE, .. Encoding.Unicode.GetBytes("{\"filters\":{\"branches\":[\"a"), 0x00, 0xD8, 0x00, 0xD8, 0x00, 0xDC, .. Encoding.Unicode.GetBytes("b\"]}}")];
        yield return [0xFF, 0xFE, 0x00, 0x00, .. Encoding.UTF32.GetBytes("{\"filters\":{\"branches\":[\"a"), 0x00, 0xD8, 0x00, 0x00, .. Encoding.UTF32.GetBytes("b\"]}}")];
        yield return [0xFF, 0xFE, 0x00, 0x00, .. Encoding.UTF32.GetBytes("{\"filters\":{\"branches\":[\"a"), 0x00, 0x00, 0x11, 0x00, .. Encoding.UTF32.GetBytes("b\"]}}")];
        yield return [0xFF, 0xFE, 0x7B];
        yield return [0xFF, 0xFE, 0x7B, 0x00, 0x7D, 0x00];
        yield return [0xFF, 0xFE, 0x00];
        yield return [0xFE, 0xFF, 0x00, 0x7B, 0x00, 0x7D];
        yield return [0xEF, 0xBB];
        yield return [0xEF, 0xBB, 0xBF];
        yield return [0x00, 0x00, 0xFE, 0xFF];
        yield return [0x00, 0x00, 0xFE];
    }
}

/// <summary>settings.json 的寫出：整份逐位元組比對。</summary>
internal sealed class SettingsWriteGolden : IGolden
{
    private const int Seed = 20261223;
    private const int RandomCases = 60;

    private static readonly double?[] Positions =
        [null, 0, -0.0, 40, -1280.5, 0.1, 1e15, 1e16, 123456789012345.67, 1e-5, 0.0001, 5e-324, double.MaxValue, double.NaN, double.PositiveInfinity, double.NegativeInfinity];

    private static readonly double[] Sizes = [600, 599.99, 400, 399.99, 1000, 1440.25, 1e21, double.NaN, double.PositiveInfinity, 0, -1];

    private static readonly string[] Texts =
    [
        "main", "Main", "", " ", "\u3000", " x ", "功能/登入", "a\"b\\c/d", "<b>&'+`", "tab\tnew\nline\r", "\u0001\u001F\u007F\u0085", "nbsp\u00A0", "\u200B\u2028\u2029\uFEFF", "😀", "\uE000\uFFFD\uFFFE",
        "ü", "u\u0308", "\u0378", "全形　空白",
    ];

    private static readonly string?[] Versions = [null, "", "0.3.0", "1.0.0-rc.1", "中文\"\u3000"];

    private static readonly int[] Seconds = [0, 2, 3, 5, 12, 60, 61, 120, 121, -1, int.MaxValue, int.MinValue];

    private static readonly int[] TailLines = [19, 20, 200, 777, 5000, 5001];

    public string Name => "settings_write";

    public IEnumerable<object> Lines()
    {
        using var file = new SettingsFile();
        yield return Line(file, new AppSettings());

        var random = new Random(Seed);
        for (var index = 0; index < RandomCases; index++)
        {
            yield return Line(file, new AppSettings
            {
                AuthMode = Pick(random, Enum.GetValues<AuthMode>()),
                IgnoreGhTokenEnv = Flag(random),
                IncludeForks = Flag(random),
                IncludeCollaboratorRepos = Flag(random),
                RefreshMode = Pick(random, Enum.GetValues<RefreshMode>()),
                PreviousRefreshMode = Pick(random, Enum.GetValues<RefreshMode>()),
                NotifyTrackedFailure = Flag(random),
                NotifyMyRunSuccess = Flag(random),
                NotifyWatchedRunDone = Flag(random),
                FailureToastSeconds = Pick(random, Seconds),
                SuccessToastSeconds = Pick(random, Seconds),
                LogTailLines = Pick(random, TailLines),
                AlwaysOnTop = Flag(random),
                RunAtStartup = Flag(random),
                MinimizeToTray = Flag(random),
                AllowWriteActions = Flag(random),
                CheckForUpdates = Flag(random),
                LastUpdateCheckUtc = Time(random),
                LastNotifiedVersion = Pick(random, Versions),
                Language = Pick(random, Enum.GetValues<AppLanguage>()),
                Window = new WindowPlacement
                {
                    Left = Pick(random, Positions),
                    Top = Pick(random, Positions),
                    Width = Pick(random, Sizes),
                    Height = Pick(random, Sizes),
                    Maximized = Flag(random),
                },
                Filters = new FilterPreferences
                {
                    Repos = TextList(random),
                    Workflows = TextList(random),
                    Events = TextList(random),
                    Statuses = TextList(random),
                    Branches = TextList(random),
                    Actors = TextList(random),
                    AttentionOnly = Flag(random),
                },
            });
        }
    }

    private static object Line(SettingsFile file, AppSettings settings)
    {
        // 存檔會就地正規化，先記下輸入。
        var input = new
        {
            authMode = settings.AuthMode.ToString(),
            flags = new[]
            {
                settings.IgnoreGhTokenEnv, settings.IncludeForks, settings.IncludeCollaboratorRepos, settings.NotifyTrackedFailure, settings.NotifyMyRunSuccess, settings.NotifyWatchedRunDone,
                settings.AlwaysOnTop, settings.RunAtStartup, settings.MinimizeToTray, settings.AllowWriteActions, settings.CheckForUpdates, settings.Window.Maximized, settings.Filters.AttentionOnly,
            },
            refreshMode = settings.RefreshMode.ToString(),
            previousRefreshMode = settings.PreviousRefreshMode.ToString(),
            numbers = new[] { settings.FailureToastSeconds, settings.SuccessToastSeconds, settings.LogTailLines },
            lastCheckTicks = settings.LastUpdateCheckUtc?.UtcTicks,
            lastCheckOffset = settings.LastUpdateCheckUtc?.Offset.TotalMinutes,
            version = settings.LastNotifiedVersion,
            language = settings.Language.ToString(),
            // 有非有限數，以位元表示。
            window = new[] { Bits(settings.Window.Left), Bits(settings.Window.Top), Bits(settings.Window.Width), Bits(settings.Window.Height) },
            filters = new[]
            {
                settings.Filters.Repos.ToArray(), settings.Filters.Workflows.ToArray(), settings.Filters.Events.ToArray(), settings.Filters.Statuses.ToArray(),
                settings.Filters.Branches.ToArray(), settings.Filters.Actors.ToArray(),
            },
        };
        return new { input, json = file.Save(settings) };
    }

    private static string? Bits(double? value) =>
        value is { } number ? BitConverter.DoubleToUInt64Bits(number).ToString("X16", CultureInfo.InvariantCulture) : null;

    private static T Pick<T>(Random random, IReadOnlyList<T> values) => values[random.Next(values.Count)];

    private static bool Flag(Random random) => random.Next(2) == 1;

    private static List<string> TextList(Random random) => Enumerable.Range(0, random.Next(5)).Select(_ => Pick(random, Texts)).ToList();

    private static DateTimeOffset? Time(Random random)
    {
        long[] fractions = [0, 1, 1_234_500, 1_000_000, 9_999_999];
        int[] offsets = [0, 480, -210, 840, -840];
        return random.Next(4) == 0
            ? null
            : new DateTimeOffset(2026, 11, 4, 12, 34, 56, TimeSpan.Zero).AddTicks(Pick(random, fractions)).AddSeconds(random.Next()).ToOffset(TimeSpan.FromMinutes(Pick(random, offsets)));
    }
}

/// <summary>System.Text.Json 寫出 double 的格式（視窗位置與大小）。</summary>
internal sealed class JsonNumberGolden : IGolden
{
    private const int Seed = 20261224;
    private const int RandomCases = 500;

    public string Name => "json_number";

    public IEnumerable<object> Lines()
    {
        foreach (var value in Values())
        {
            yield return new { bits = BitConverter.DoubleToUInt64Bits(value).ToString("X16", CultureInfo.InvariantCulture), text = JsonSerializer.Serialize(value) };
        }
    }

    private static IEnumerable<double> Values()
    {
        double[] edges = [0, -0.0, 1, -1, 0.1, 0.5, 100, 1000, 640, 1.5, 1e14, 1e15, 1e16, 1e17, 999999999999999, 9999999999999998, 123456789012345680, double.Epsilon, double.MaxValue, double.MinValue, 0.1 + 0.2, 1.0 / 3];
        foreach (var value in edges)
        {
            yield return value;
        }

        for (var exponent = -20; exponent <= 25; exponent++)
        {
            yield return Math.Pow(10, exponent);
            yield return 1.25 * Math.Pow(10, exponent);
            yield return -9.875 * Math.Pow(10, exponent);
        }

        var random = new Random(Seed);
        for (var index = 0; index < RandomCases; index++)
        {
            var value = BitConverter.UInt64BitsToDouble((ulong)random.NextInt64());
            if (double.IsFinite(value))
            {
                yield return value;
            }

            yield return Math.Round((random.NextDouble() - 0.5) * 10000, random.Next(5));
        }
    }
}

/// <summary>兩種 JSON 編碼器對 BMP 每個字元的處理：設定檔用寬鬆的，狀態 JSON 用預設的。</summary>
internal sealed class JsonEscapeGolden : IGolden
{
    private const int BmpSize = 0x10000;
    private const int AsciiSize = 0x80;

    private static readonly JsonSerializerOptions Relaxed = new() { Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping };

    public string Name => "json_escape";

    public IEnumerable<object> Lines()
    {
        // ASCII 逐字列出；其他只有「原樣」與「\uXXXX」兩種，連續的合成一段。
        for (var code = 0; code < AsciiSize; code++)
        {
            var text = ((char)code).ToString();
            yield return new { code, relaxed = JsonSerializer.Serialize(text, Relaxed), ascii = JsonSerializer.Serialize(text, StatusJson.Options) };
        }

        var start = AsciiSize;
        for (var code = AsciiSize + 1; code <= BmpSize; code++)
        {
            if (code == BmpSize || Kind(code) != Kind(start))
            {
                yield return new { from = start, to = code - 1, relaxed = Kind(start).Relaxed, ascii = Kind(start).Ascii };
                start = code;
            }
        }

        foreach (var text in new[] { "😀", "𠮷", "a😀b", "\U0010FFFF", "\U000E0001" })
        {
            yield return new { text, relaxed = JsonSerializer.Serialize(text, Relaxed), ascii = JsonSerializer.Serialize(text, StatusJson.Options) };
        }
    }

    /// <summary>代理字元不能單獨出現在 Rust 的字串裡，標成 skip。</summary>
    private static (string Relaxed, string Ascii) Kind(int code) => char.IsSurrogate((char)code)
        ? ("skip", "skip")
        : (Kind(JsonSerializer.Serialize(((char)code).ToString(), Relaxed), code), Kind(JsonSerializer.Serialize(((char)code).ToString(), StatusJson.Options), code));

    private static string Kind(string json, int code) =>
        json == "\"" + (char)code + "\"" ? "raw"
        : json == "\"\\u" + code.ToString("X4", CultureInfo.InvariantCulture) + "\"" ? "escaped"
        : throw new InvalidOperationException($"U+{code:X4}: {json}");
}
