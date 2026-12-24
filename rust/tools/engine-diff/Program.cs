using System.Diagnostics;
using System.Globalization;
using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace IsItGreenYet.EngineDiff;

internal static class Program
{
    /// <summary>執行緒池的大小不能小於處理器數，所以要騙執行階段只有 1 個；只能在行程啟動時設定。</summary>
    private const string ProcessorCount = "DOTNET_PROCESSOR_COUNT";

    private const string Usage = """
        用法：
          seeds <輸出檔> <第一個種子> <幾個>    產生情境、跑 C# 版的引擎，一行一個情境
          run <情境檔> <輸出檔>                 重跑檔案裡的情境（只看 scenario，trace 重新產生）
          golden <資料夾>                       資料夾裡的 engine_scenarios*.jsonl 都這樣重跑，寫回原檔
          show <種子>                           印出一個種子的情境與結果
        """;

    private static readonly JsonSerializerOptions Json = new() { Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping };

    private static async Task<int> Main(string[] args)
    {
        if (Environment.ProcessorCount != 1)
        {
            return await Relaunch(args).ConfigureAwait(false);
        }

        // 只有一條執行緒：引擎、使用者操作與推進時間的程式輪流跑，先後每次都相同。
        if (!ThreadPool.SetMinThreads(1, 1) || !ThreadPool.SetMaxThreads(1, 1))
        {
            throw new InvalidOperationException("執行緒池沒有辦法限制成一條。");
        }

        FastSqlite.Enable();
        Console.OutputEncoding = Encoding.UTF8;
        return await Task.Run(() => Execute(args)).ConfigureAwait(false);
    }

    private static async Task<int> Execute(string[] args)
    {
        switch (args)
        {
            case ["seeds", var output, var first, var count]:
                var seeds = Enumerable.Range(int.Parse(first, CultureInfo.InvariantCulture), int.Parse(count, CultureInfo.InvariantCulture));
                await Write(output, seeds.Select(ScenarioGenerator.Create)).ConfigureAwait(false);
                return 0;

            case ["run", var input, var output]:
                await Write(output, Scenarios(input)).ConfigureAwait(false);
                return 0;

            case ["golden", var folder]:
                foreach (var file in Directory.GetFiles(folder, "engine_scenarios*.jsonl").Order(StringComparer.Ordinal))
                {
                    await Write(file, Scenarios(file)).ConfigureAwait(false);
                }

                return 0;

            case ["show", var seed]:
                var scenario = ScenarioGenerator.Create(int.Parse(seed, CultureInfo.InvariantCulture));
                Console.WriteLine(scenario.ToJsonString(new JsonSerializerOptions(Json) { WriteIndented = true }));
                foreach (var line in await ScenarioRunner.Run(scenario.DeepClone().AsObject()).ConfigureAwait(false))
                {
                    Console.WriteLine(line);
                }

                return 0;

            default:
                Console.Error.WriteLine(Usage);
                return 1;
        }
    }

    private static List<JsonObject> Scenarios(string file) =>
        File.ReadAllLines(file).Select(line => JsonNode.Parse(line)!["scenario"]!.AsObject()).ToList();

    /// <summary>一行一個：<c>{"scenario":…,"trace":[…]}</c>。</summary>
    private static async Task Write(string output, IEnumerable<JsonObject> scenarios)
    {
        var watch = Stopwatch.StartNew();
        var count = 0;
        var writer = new StreamWriter(output, append: false, new UTF8Encoding(false)) { NewLine = "\n" };
        await using (writer.ConfigureAwait(false))
        {
            foreach (var scenario in scenarios)
            {
                // 跑的時候會改情境的內容，寫出去的要是原本的。
                var trace = await ScenarioRunner.Run(scenario.DeepClone().AsObject()).ConfigureAwait(false);
                var line = new JsonObject { ["scenario"] = scenario.DeepClone(), ["trace"] = new JsonArray([.. trace.Select(text => (JsonNode)text)]) };
                await writer.WriteLineAsync(line.ToJsonString(Json)).ConfigureAwait(false);
                count++;
            }
        }

        Console.WriteLine(string.Create(CultureInfo.InvariantCulture, $"{output}: {count} scenarios, {watch.Elapsed.TotalSeconds:0.0} s"));
    }

    private static async Task<int> Relaunch(string[] args)
    {
        var start = new ProcessStartInfo(Environment.ProcessPath!) { UseShellExecute = false };
        if (Path.GetFileNameWithoutExtension(Environment.ProcessPath!).Equals("dotnet", StringComparison.OrdinalIgnoreCase))
        {
            start.ArgumentList.Add(Environment.GetCommandLineArgs()[0]);
        }

        foreach (var arg in args)
        {
            start.ArgumentList.Add(arg);
        }

        start.Environment[ProcessorCount] = "1";
        using var child = Process.Start(start)!;
        await child.WaitForExitAsync().ConfigureAwait(false);
        return child.ExitCode;
    }
}
