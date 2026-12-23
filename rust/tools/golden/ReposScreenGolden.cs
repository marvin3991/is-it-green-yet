using IsItGreenYet.App.ViewModels;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Core.Discovery;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Models;

namespace IsItGreenYet.Golden;

/// <summary>
/// repo 管理頁（<see cref="RepoManagerViewModel"/>）：固定種子的快照、搜尋、篩選、靜音、強制納入與換語言，
/// 每一步之後的整頁屬性、畫面上的列，以及每一列和上一步不同的屬性。
/// </summary>
internal sealed class ReposScreenGolden : IGolden
{
    private const int Sequences = 2000;
    private const int Operations = 16;
    private const int MostRepos = 6;

    /// <summary>大小寫轉換不一樣的字（ı、ſ、İ、ß、ǆ、希臘文帶下標）、代理對、中文、頭尾空白與空字串。</summary>
    private static readonly string[] Names =
    [
        "octo-org/sample-app", "octo-org/Sample-App-2", "alice/tools", "ALICE/ı", "bob/straße", "bob/\u017Fecond", "istanbul/İstanbul", "x/ǆungla",
        "ελλάς/ᾳ", "octo-org/🚀-launch", "𐐨/deseret", "中文/專案 管理", "octo-org/ sample ", "a/e\u0301", "octo-org/a_b_c", "",
    ];

    private static readonly string[] Searches =
    [
        "", " ", "\u3000", "sample", "SAMPLE", " Sample ", "octo-org/", "I", "i", "ı", "İ", "S", "s", "ß", "SS", "Ǆ", "ǅ", "ᾼ", "🚀", "𐐀", "中文", "專案 管", "é", "a_b", "{0}", "zzz",
    ];

    private static readonly string?[] Notes = [null, null, "", "權限不足：Actions（{0}）。執行紀錄讀不到", "Not found"];

    public string Name => "repos_screen";

    public string Crate => "presenter";

    public IEnumerable<object> Lines()
    {
        foreach (var line in ScreenDump.Select(Enumerable.Range(0, Sequences).Select(seed => Run(new Random(seed)))))
        {
            yield return line;
        }

        UiText.Current = AppLanguage.TraditionalChinese;
    }

    private static (object Line, IReadOnlyCollection<string> Cases) Run(Random random)
    {
        var cases = new HashSet<string>(StringComparer.Ordinal);
        UiText.Current = random.Next(2) == 0 ? AppLanguage.English : AppLanguage.TraditionalChinese;
        var language = UiText.Current.ToString();
        var model = new RepoManagerViewModel();
        var steps = new List<object>();
        var page = new SortedDictionary<string, object?>(StringComparer.Ordinal);
        var rows = new Dictionary<long, SortedDictionary<string, object?>>();
        var current = new List<RepoStatusRow>();
        Record(new { op = "open" }, null);
        for (var index = 0; index < Operations; index++)
        {
            switch (index == 0 ? 0 : random.Next(14))
            {
                case < 5:
                    var fetched = random.Chance(0.7);
                    Record(Snapshot(fetched), null);
                    break;

                case < 7:
                    var search = random.Pick(Searches);
                    model.SearchText = search;
                    Record(new { op = "search", text = search }, null);
                    break;

                case 7:
                    model.SkippedOnly = random.Next(2) == 0;
                    Record(new { op = "skipped", on = model.SkippedOnly }, null);
                    break;

                case 8:
                    UiText.Current = random.Next(2) == 0 ? AppLanguage.English : AppLanguage.TraditionalChinese;
                    model.RefreshLanguage();
                    Record(new { op = "language", language = UiText.Current.ToString() }, null);
                    break;

                case < 12 when model.Rows.Count > 0:
                    var muted = model.Rows[random.Next(model.Rows.Count)];
                    Record(new { op = "mute", id = muted.RepoId }, Text(muted.ToggleMute()));

                    // 馬上反悔：送出中的值和快照相同，之後的快照可能只反映了前一個指令。
                    if (random.Chance(0.4))
                    {
                        Record(new { op = "mute", id = muted.RepoId }, Text(muted.ToggleMute()));
                    }

                    break;

                case < 14 when model.Rows.Count > 0:
                    var forced = model.Rows[random.Next(model.Rows.Count)];

                    // 視窗在按鈕停用時不送（RepoManagerWindow.OnForceClick）。
                    Record(new { op = "force", id = forced.RepoId }, forced.CanToggleForce ? Text(forced.ToggleForce()) : null);
                    break;
            }
        }

        return (new { language, steps }, cases);

        void Record(object op, string? result)
        {
            var after = ScreenDump.Properties(model);
            var changed = new SortedDictionary<long, object>();
            var shown = new Dictionary<long, SortedDictionary<string, object?>>();
            foreach (var row in model.Rows)
            {
                var properties = ScreenDump.Properties(row);
                var changes = ScreenDump.Changes(rows.GetValueOrDefault(row.RepoId) ?? new(StringComparer.Ordinal), properties);
                if (changes.Count > 0)
                {
                    changed[row.RepoId] = changes;
                }

                shown[row.RepoId] = properties;

                // 一種情況：狀態、兩個按鈕與說明的組合。
                cases.Add($"{row.CategoryText}|{row.StatusText}|{row.MuteButtonText}|{row.ForceButtonText}|{row.CanToggleForce}|{row.ForceTooltip}");
            }

            cases.Add($"{model.EmptyText}|{model.HasEmptyState}|{model.SkippedOnly}");

            steps.Add(new { op, result, set = ScreenDump.Changes(page, after), ids = model.Rows.Select(row => row.RepoId).ToArray(), rows = changed });
            page = after;
            rows = shown;
        }

        // 多半沿用上一份：引擎只反映了其中幾個指令，或一筆不見、多一筆、順序不同。
        object Snapshot(bool fetched)
        {
            current = current.Where(_ => random.Chance(0.9)).Select(row => random.Chance(0.6) ? row : Next(row.Repo)).ToList();
            while (current.Count < MostRepos && random.Chance(0.6))
            {
                // 編號只有幾個：同一個 repo 會重複出現，或不見之後又回來。
                var id = random.Next(1, MostRepos + 2);
                current.Insert(random.Next(current.Count + 1), Next(LogicSamples.Repo with
                {
                    Id = id,
                    FullName = random.Pick(Names),
                    IsFork = random.Chance(0.2),
                    Category = random.Pick(Enum.GetValues<RepoCategory>()),
                }));
            }

            model.Apply(ScreenDump.Snapshot([.. current], fetched, AuthStatus.Ok, TokenSource.GhStored, ConnectionIssue.None));
            return new { op = "snapshot", fetched, repos = current.Select(Written).ToArray() };
        }

        RepoStatusRow Next(RepoInfo repo)
        {
            var monitored = random.Next(2) == 0;
            var reason = monitored && random.Chance(0.9) ? SkipReason.None : random.Pick(Enum.GetValues<SkipReason>());
            var choice = new RepoOverride(random.Next(3) == 0, random.Next(3) == 0);
            return new RepoStatusRow(repo, monitored, reason, random.Next(2) == 0, choice, random.Pick(Notes));
        }

        static object Written(RepoStatusRow row) => new object?[]
        {
            row.Repo.Id, row.Repo.FullName, row.Repo.IsFork, row.Repo.Category.ToString(), row.Monitored, row.Reason.ToString(),
            row.CanForceInclude, row.Override.Muted, row.Override.ForceIncluded, row.ProblemNote,
        };

        static string Text(RepoOverride value) => (value.Muted ? "muted" : "-") + "," + (value.ForceIncluded ? "forced" : "-");
    }
}
