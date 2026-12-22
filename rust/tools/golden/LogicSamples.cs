using System.Globalization;
using IsItGreenYet.Core.Models;

namespace IsItGreenYet.Golden;

/// <summary>純邏輯各區（tracking、polling、discovery、filtering、display、notifications、updates）共用的輸入與寫法。</summary>
internal static class LogicSamples
{
    /// <summary>2026-10-24T02:00:00Z。</summary>
    public static readonly DateTimeOffset Now = new(2026, 10, 24, 2, 0, 0, TimeSpan.Zero);

    /// <summary>空白的判斷、大括號、非 ASCII、代理對：.NET 和 Rust 最可能不同的字串。</summary>
    public static readonly string[] OddTexts =
    [
        "", " ", "\t", "\u3000", "\u00a0", "\u0085", "\u2028", "\u200b", "\ufeff", "\u180e", " x ", "\u3000中文\u3000", "{0}", "{", "}{1}", "🚀", "e\u0301", "a\0b",
    ];

    /// <summary>順序：U+FF5E 和代理對的先後，UTF-16 與 UTF-8 相反。</summary>
    public static readonly string[] Branches =
    [
        "main", "Main", "feature/login", "～wave", "🚀launch", "功能/登入", "\ufb01x", "𐐨deseret", "z", "",
    ];

    public static readonly string?[] Statuses =
        [null, "", "queued", "requested", "pending", "in_progress", "waiting", "completed", "startup_failure", "brand_new"];

    public static readonly string?[] Conclusions =
        [null, "", "success", "failure", "timed_out", "startup_failure", "action_required", "cancelled", "skipped", "neutral", "stale", "brand_new"];

    public static readonly RepoInfo Repo = new(
        100, "octo-org/sample-app", "sample-app", 10, "octo-org", "Organization", false, false, false, false,
        "main", "https://github.com/octo-org/sample-app", null, RepoCategory.Own);

    public static readonly RunInfo Run = new(
        1, Repo.Id, 1, "CI", ".github/workflows/ci.yml", 1, 1, "Fix login", "push", "completed", "success",
        "main", "dcf27ad4e5f60718293a4b5c6d7e8f9012345678", Repo.Id, null, null, 9, "alice", "alice", [],
        null, Now, Now, "https://github.com/octo-org/sample-app/actions/runs/1");

    /// <summary>浮點數以位元比較。</summary>
    public static string Bits(double value) =>
        double.IsNaN(value) ? "nan" : BitConverter.DoubleToUInt64Bits(value).ToString("x16", CultureInfo.InvariantCulture);

    /// <summary>超出範圍或參數不合理時 .NET 丟例外，Rust 是 panic。</summary>
    public static object? OrThrows(Func<object?> work)
    {
        try
        {
            return work();
        }
        catch (Exception ex) when (ex is OverflowException or ArgumentException)
        {
            return "throws";
        }
    }

    public static T Pick<T>(this Random random, IReadOnlyList<T> values) => values[random.Next(values.Count)];

    public static bool Chance(this Random random, double probability) => random.NextDouble() < probability;

    public static List<T> Many<T>(this Random random, int max, Func<T> next) =>
        [.. Enumerable.Range(0, random.Next(max + 1)).Select(_ => next())];
}
