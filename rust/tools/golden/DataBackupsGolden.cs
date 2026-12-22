using System.Globalization;
using System.Text;
using System.Text.Json.Nodes;
using IsItGreenYet.Core.Data;

namespace IsItGreenYet.Golden;

/// <summary>
/// 損毀檔的改名、丟棄與計數：資料夾裡一開始有哪些檔、哪一個被別的程式開著，做完之後剩下什麼。
/// Windows 的檔案共用規則與 File.Move、File.Delete 在唯讀、資料夾、已存在時的結果都包含在內，所以只在 Windows 上產生與比對。
/// </summary>
internal sealed class DataBackupsGolden : IGolden
{
    private static readonly string[] Sidecars = ["-wal", "-shm", "-journal"];

    public string Name => "data_backups";

    /// <summary>種類：file、readonly、directory。內容就是「檔名」，看得出搬到哪裡去。</summary>
    private sealed record Item(string Name, string Kind);

    public IEnumerable<object> Lines()
    {
        foreach (var (database, name) in BackupNames())
        {
            using var workspace = new DataWorkspace();
            File.WriteAllText(workspace.PathTo(name), "x");
            yield return new { database, name, count = DatabaseInitializer.CountBackups(workspace.PathTo(database)) };
        }

        var random = new Random(20261224);
        for (var number = 0; number < 260; number++)
        {
            yield return Scenario(random);
        }
    }

    private static IEnumerable<(string Database, string Name)> BackupNames()
    {
        string[] suffixes =
        [
            ".corrupt-20261024100304.bak", ".corrupt-20261024100304-2.bak", ".corrupt-20261024100304-0.bak", ".corrupt-20261024100304-00012345678901234567890.bak", ".corrupt-00000000000000.bak",
            ".corrupt-20261024100304-2-3.bak", ".corrupt-20261024100304--2.bak", ".corrupt-20261024100304-a.bak", ".corrupt-2026102410030.bak", ".corrupt-202610241003045.bak", ".corrupt-20261024100304-.bak",
            ".corrupt-20261024100304.BAK", ".CORRUPT-20261024100304.bak", ".corrupt-20261024100304.bak.bak", ".corrupt-20261024100304.bak-wal", ".corrupt-20261024100304", ".corrupt-.bak", ".corrupt-latest.bak",
            ".corrupt-２０２６１０２４１００３０４.bak", ".corrupt-20261024100304-２.bak", ".corrupt-20261024100304-2 .bak", " .corrupt-20261024100304.bak", "corrupt-20261024100304.bak", ".corrupt-2026102410030a.bak",
        ];
        string[] databases = ["cache.db", "CACHE.DB", "a+b(1).db", "快取.db", "cache", "[x].db"];
        foreach (var database in databases)
        {
            foreach (var suffix in suffixes)
            {
                yield return (database, database + suffix);
            }
        }

        yield return ("cache.db", "Cache.db.corrupt-20261024100304.bak");
        yield return ("cache.db", "xcache.db.corrupt-20261024100304.bak");
        yield return ("cache.db", "cacheXdb.corrupt-20261024100304.bak");
        yield return ("a+b(1).db", "aab1.db.corrupt-20261024100304.bak");
    }

    private static JsonObject Scenario(Random random)
    {
        T Pick<T>(params T[] values) => values[random.Next(values.Length)];
        // 大部分是一般的檔案，偶爾是唯讀的檔或佔住位置的資料夾。
        string Kind() => random.Next(12) switch { 0 => "readonly", 1 => "directory", _ => "file" };

        var now = new DateTimeOffset(2026, 10, 24, 2, 3, 4, TimeSpan.Zero).AddSeconds(random.Next(3)).ToOffset(Pick(TimeSpan.Zero, TimeSpan.FromHours(8), new TimeSpan(-3, -30, 0)));
        var stamp = now.ToString("yyyyMMddHHmmss", CultureInfo.InvariantCulture);
        var items = new List<Item>();
        void Maybe(int oneIn, string name)
        {
            if (random.Next(oneIn) == 0)
            {
                items.Add(new Item(name, Kind()));
            }
        }

        if (random.Next(8) > 0)
        {
            items.Add(new Item("cache.db", Kind()));
        }

        foreach (var suffix in Sidecars)
        {
            Maybe(2, "cache.db" + suffix);
        }

        // 沒有備份、還差一份、剛好滿、超過。
        for (var number = Pick(0, 1, 4, 5, 5, 5, 8); number > 0; number--)
        {
            items.Add(new Item($"cache.db.corrupt-2026102309000{number}.bak", "file"));
        }

        // 同一秒已經有備份、或留下孤兒附屬檔。
        Maybe(3, $"cache.db.corrupt-{stamp}.bak");
        Maybe(4, $"cache.db.corrupt-{stamp}-2.bak");
        Maybe(4, $"cache.db.corrupt-{stamp}.bak-wal");
        Maybe(2, "cache.db.corrupt-latest.bak");
        foreach (var suffix in Sidecars)
        {
            Maybe(3, "cache.db.corrupt-latest.bak" + suffix);
        }

        var operation = Pick("set_aside", "set_aside", "set_aside", "discard", "move", "overwrite");
        var files = items.Where(item => item.Kind != "directory").ToList();
        // 共用模式：讀寫（SQLite 開檔的方式）、讀寫刪除、完全不共用。
        var held = files.Count > 0 && random.Next(3) == 0 ? new { files[random.Next(files.Count)].Name, Share = (int)Pick(FileShare.ReadWrite, FileShare.ReadWrite | FileShare.Delete, FileShare.None) } : null;

        using var workspace = new DataWorkspace();
        foreach (var (name, kind) in items)
        {
            Create(workspace.PathTo(name), name, kind);
        }

        JsonNode? result;
        using (held is null ? null : new FileStream(workspace.PathTo(held.Name), FileMode.Open, FileAccess.Read, (FileShare)held.Share))
        {
            var target = workspace.PathTo($"cache.db.corrupt-{stamp}.bak");
            result = DataJson.Try(() =>
            {
                switch (operation)
                {
                    case "set_aside":
                        return Path.GetFileName(DatabaseInitializer.SetAside(workspace.Database, new DataTime(now)));
                    case "discard":
                        DatabaseInitializer.Discard(workspace.Database);
                        return null;
                    default:
                        DatabaseInitializer.MoveWithSidecars(workspace.Database, target, overwrite: operation == "overwrite");
                        return null;
                }
            });
        }

        return new JsonObject
        {
            ["operation"] = operation,
            ["now"] = DataJson.Show(now),
            ["items"] = new JsonArray([.. items.Select(item => (JsonNode)new JsonArray(item.Name, item.Kind))]),
            ["held"] = held is null ? null : new JsonArray(held.Name, held.Share),
            ["result"] = result,
            ["left"] = Left(workspace),
        };
    }

    private static void Create(string path, string content, string kind)
    {
        if (kind == "directory")
        {
            Directory.CreateDirectory(path);
            return;
        }

        File.WriteAllText(path, content, new UTF8Encoding(false));
        if (kind == "readonly")
        {
            File.SetAttributes(path, FileAttributes.ReadOnly);
        }
    }

    /// <summary>剩下的檔案與它們的內容（原本的檔名）；資料夾的內容是 null。</summary>
    private static JsonArray Left(DataWorkspace workspace) => new(
    [
        .. new DirectoryInfo(workspace.Root).EnumerateFileSystemInfos().OrderBy(entry => entry.Name, StringComparer.Ordinal)
            .Select(entry => (JsonNode)new JsonArray(entry.Name, entry is FileInfo ? File.ReadAllText(entry.FullName) : null)),
    ]);
}
