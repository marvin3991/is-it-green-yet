using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;

namespace IsItGreenYet.Golden;

/// <summary>一組比對資料：同一個輸入交給 C# 版，把輸入與結果寫成一行 JSON。</summary>
internal interface IGolden
{
    /// <summary>輸出檔名（不含副檔名）。</summary>
    string Name { get; }

    /// <summary>放在哪個 crate 的 tests/golden 底下。沒有指定名稱時，只產生輸出資料夾那個 crate 的檔案。</summary>
    string Crate => "core";

    /// <summary>每一筆寫成一行；Rust 的測試逐行讀回來比對。輸入要固定，不可以用沒有固定種子的亂數或現在的時間。</summary>
    IEnumerable<object> Lines();
}

internal static class Program
{
    private static readonly JsonSerializerOptions Json = new() { Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping };

    /// <summary>用法：dotnet run --project rust/tools/golden -- rust/crates/&lt;core 或 presenter&gt;/tests/golden [名稱…]</summary>
    private static int Main(string[] args)
    {
        if (args.Length == 0)
        {
            Console.Error.WriteLine("用法：dotnet run --project rust/tools/golden -- <輸出資料夾> [名稱…]");
            return 1;
        }

        Directory.CreateDirectory(args[0]);
        var wanted = args.Skip(1).ToHashSet(StringComparer.Ordinal);
        var folders = Path.GetFullPath(args[0]).Split(Path.DirectorySeparatorChar);
        var all = typeof(Program).Assembly.GetTypes()
            .Where(type => type.IsClass && !type.IsAbstract && typeof(IGolden).IsAssignableFrom(type))
            .Select(type => (IGolden)Activator.CreateInstance(type)!)
            .Where(golden => wanted.Count == 0 ? folders.Contains(golden.Crate, StringComparer.Ordinal) : wanted.Contains(golden.Name))
            .OrderBy(golden => golden.Name, StringComparer.Ordinal);
        foreach (var golden in all)
        {
            var lines = golden.Lines().Select(line => JsonSerializer.Serialize(line, line.GetType(), Json)).ToList();
            File.WriteAllText(Path.Combine(args[0], golden.Name + ".jsonl"), string.Concat(lines.Select(line => line + "\n")), new UTF8Encoding(false));
            Console.WriteLine($"{golden.Name}: {lines.Count}");
        }

        return 0;
    }
}
