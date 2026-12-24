using System.Reflection;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.Localization;

namespace IsItGreenYet.Golden;

/// <summary>
/// X-OAuth-Scopes 的兩種判讀：寫入權限（MonitorEngine.LacksRepoScope，不分大小寫）與檢查連線的提示（MonitorEngine.ScopesNote，分大小寫）。
/// 兩個都是引擎的私有方法，用反映呼叫。重點放在 .NET 與 Rust 對「空白」的認定、空的項目與看起來像 repo 的字。
/// </summary>
internal sealed class EngineScopesGolden : IGolden
{
    private static readonly string[] Prefixes =
    [
        "", " ", ",", " , ", "read:org, ", "\u3000", "\u00a0", "\u200b", "\ufeff", "\u0085", "\u2028", "\u180e", "\u001f", "\t\v\f\r\n",
    ];

    private static readonly string[] Words = ["", "repo", "REPO", "rEpO", "public_repo", "repo:status", "ｒｅｐｏ", "repo repo", "rep\u043e"];

    private static readonly string[] Suffixes = ["", " ", ",", ", workflow", "，workflow", "\u3000", "\u200b"];

    private static readonly Func<string?, bool> LacksRepoScope = Method("LacksRepoScope").CreateDelegate<Func<string?, bool>>();

    private static readonly Func<string?, AppLanguage, string?> ScopesNote =
        Method("ScopesNote").CreateDelegate<Func<string?, AppLanguage, string?>>();

    public string Name => "engine_scopes";

    public IEnumerable<object> Lines()
    {
        yield return Line(null);
        foreach (var prefix in Prefixes)
        {
            foreach (var word in Words)
            {
                foreach (var suffix in Suffixes)
                {
                    yield return Line(prefix + word + suffix);
                }
            }
        }
    }

    private static object Line(string? scopes) =>
        new { scopes, lacks = LacksRepoScope(scopes), noted = ScopesNote(scopes, AppLanguage.English) is not null };

    private static MethodInfo Method(string name) =>
        typeof(MonitorEngine).GetMethod(name, BindingFlags.NonPublic | BindingFlags.Static)
        ?? throw new MissingMethodException(nameof(MonitorEngine), name);
}
