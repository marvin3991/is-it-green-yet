using System.Reflection;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.Models;

namespace IsItGreenYet.Golden;

/// <summary>
/// workflow 名稱的退回規則（MonitorEngine.WorkflowDisplayName）：run.name → workflow 清單的名稱 → path 的檔名。
/// 引擎的私有方法，用反映呼叫。重點放在 .NET 與 Rust 對「空白」的認定、清單裡重複的 id，與 Path.GetFileName 的規則。
/// </summary>
internal sealed class EngineWorkflowNamesGolden : IGolden
{
    private const long WorkflowId = 7;
    private const long OtherWorkflowId = 8;

    /// <summary>
    /// 沒有 UNC 與裝置路徑（\\ 開頭）：GitHub 的 path 是 repo 裡的路徑，不會有；.NET 對它們另有規則。
    /// </summary>
    private static readonly string[] Paths =
    [
        ".github/workflows/ci.yml", "ci.yml", "", " ", "/", "dir/", "dir\\", "a\\b.yml", "a/b\\c.yml", "a\\b/c.yml", "C:ci.yml", "c:ci.yml", "C:", "C:/x/y.yml",
        "C:\\x\\y.yml", "1:y", "é:y", "x:y:z", "dir/C:ci.yml", ".github/workflows/ci.yml@refs/heads/main", "dynamic/github-code-scanning/codeql",
        "工作流程/建置.yml", "🚀/🚀.yml", ".github/workflows/\u3000", "a／b.yml",
    ];

    private static readonly Func<RunInfo, IReadOnlyList<WorkflowInfo>, string> DisplayName =
        (typeof(MonitorEngine).GetMethod("WorkflowDisplayName", BindingFlags.NonPublic | BindingFlags.Static)
            ?? throw new MissingMethodException(nameof(MonitorEngine), "WorkflowDisplayName"))
        .CreateDelegate<Func<RunInfo, IReadOnlyList<WorkflowInfo>, string>>();

    public string Name => "engine_workflow_names";

    public IEnumerable<object> Lines()
    {
        string?[] names = [null, .. LogicSamples.OddTexts];
        foreach (var name in names)
        {
            foreach (var listed in names)
            {
                yield return Line(name, listed is null ? [] : [(WorkflowId, listed)], Paths[0]);
            }

            yield return Line(name, [(OtherWorkflowId, "Lint")], Paths[0]);
            yield return Line(name, [(OtherWorkflowId, "Lint"), (WorkflowId, "CI"), (WorkflowId, "後來的")], Paths[0]);

            // 同一個 id 有兩筆時只看第一筆：它是空白就直接退到檔名。
            yield return Line(name, [(WorkflowId, "\u3000"), (WorkflowId, "CI")], Paths[0]);
        }

        foreach (var path in Paths)
        {
            yield return Line(null, [], path);
            yield return Line(" ", [(WorkflowId, "")], path);
        }
    }

    private static object Line(string? name, (long Id, string Name)[] workflows, string path)
    {
        var run = LogicSamples.Run with { WorkflowId = WorkflowId, WorkflowName = name, Path = path };
        var list = workflows.Select(entry => new WorkflowInfo(run.RepoId, entry.Id, entry.Name, "", "active", "")).ToList();
        return new { name, workflows = workflows.Select(entry => new { id = entry.Id, name = entry.Name }), path, expected = DisplayName(run, list) };
    }
}
