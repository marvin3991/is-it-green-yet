using System.Collections;
using System.Globalization;
using System.Reflection;
using System.Text.Json.Nodes;
using IsItGreenYet.Core.Data;
using Microsoft.Data.Sqlite;

namespace IsItGreenYet.Golden;

/// <summary>cache.db 的比對共用的部分：暫存資料夾、結果與錯誤的寫法、把資料表整個寫出來。</summary>
internal sealed class DataWorkspace : IDisposable
{
    public DataWorkspace()
    {
        Root = Path.Combine(Path.GetTempPath(), "iigy-golden-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(Root);
    }

    public string Root { get; }

    public string Database => PathTo("cache.db");

    public string PathTo(string name) => Path.Combine(Root, name);

    public void Dispose()
    {
        SqliteConnection.ClearAllPools();
        try
        {
            foreach (var file in Directory.EnumerateFiles(Root, "*", SearchOption.AllDirectories))
            {
                File.SetAttributes(file, FileAttributes.Normal);
            }

            Directory.Delete(Root, recursive: true);
        }
        catch (IOException)
        {
            // 有些電腦上別的程式會在暫存資料夾放一下子的檔案（CACHE.DB-SHM.tmp），列出來時已經不見，或正被它開著。
            // 刪不掉就留給系統的暫存清理。
        }
    }

    /// <summary>已經建好表的空白資料庫。每次都從頭建很慢，建一次之後用複製的。</summary>
    public static byte[] EmptyDatabase { get; } = CreateEmptyDatabase();

    private static byte[] CreateEmptyDatabase()
    {
        using var workspace = new DataWorkspace();
        DatabaseInitializer.Ensure(workspace.Database);
        SqliteConnection.ClearAllPools();
        return File.ReadAllBytes(workspace.Database);
    }

    public void Execute(string sql)
    {
        using var connection = Open(Database);
        using var command = connection.CreateCommand();
        command.CommandText = sql;
        command.ExecuteNonQuery();
    }

    public static SqliteConnection Open(string database)
    {
        var connection = new SqliteConnection(new SqliteConnectionStringBuilder { DataSource = database, Pooling = false }.ToString());
        connection.Open();
        return connection;
    }
}

internal static class DataJson
{
    /// <summary>結果寫成 JSON：record 依宣告的順序寫成陣列，時間寫成 "O"，TimeSpan 寫成 tick，列舉寫名稱。</summary>
    public static JsonNode? Show(object? value)
    {
        switch (value)
        {
            case null:
                return null;
            case string text:
                return JsonValue.Create(text);
            case bool flag:
                return JsonValue.Create(flag);
            case int number:
                return JsonValue.Create(number);
            case long number:
                return JsonValue.Create(number);
            case DateTimeOffset time:
                return JsonValue.Create(time.ToString("O", CultureInfo.InvariantCulture));
            case TimeSpan duration:
                return JsonValue.Create(duration.Ticks);
            case Enum name:
                return JsonValue.Create(name.ToString());
            case IDictionary map:
                var pairs = new List<(long Key, object? Value)>();
                foreach (DictionaryEntry entry in map)
                {
                    pairs.Add(((long)entry.Key, entry.Value));
                }

                return new JsonArray([.. pairs.OrderBy(pair => pair.Key).Select(pair => (JsonNode)new JsonArray(Show(pair.Key), Show(pair.Value)))]);
            case IEnumerable<long> ids and ISet<long>:
                return new JsonArray([.. ids.Order().Select(id => Show(id))]);
            case IEnumerable items:
                return new JsonArray([.. items.Cast<object?>().Select(Show)]);
            default:
                var fields = value.GetType().GetProperties(BindingFlags.Public | BindingFlags.Instance).Where(property => property.CanWrite);
                return new JsonArray([.. fields.Select(property => Show(property.GetValue(value)))]);
        }
    }

    /// <summary>執行 <paramref name="read"/>，錯誤寫成種類。</summary>
    public static JsonNode? Try(Func<object?> read)
    {
        try
        {
            return Show(read());
        }
        catch (Exception ex)
        {
            return new JsonObject { ["error"] = ErrorName(ex) };
        }
    }

    private static string ErrorName(Exception ex) => ex switch
    {
        SqliteException sqlite => "sqlite " + (sqlite.SqliteErrorCode & 0xFF).ToString(CultureInfo.InvariantCulture),
        ArgumentException => "argument",
        FormatException or InvalidDataException or OverflowException => "data",
        InvalidOperationException => "invalid operation",
        IOException or UnauthorizedAccessException => "io",
        _ => ex.GetType().Name,
    };

    /// <summary>每張有資料的表的每一列，連同儲存的型別：整數是數字、文字是字串、浮點數是位元、blob 是十六進位。</summary>
    public static JsonObject Dump(string database)
    {
        using var connection = DataWorkspace.Open(database);
        var tables = new List<string>();
        using (var command = connection.CreateCommand())
        {
            command.CommandText = "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name;";
            using var reader = command.ExecuteReader();
            while (reader.Read())
            {
                tables.Add(reader.GetString(0));
            }
        }

        var dump = new JsonObject();
        foreach (var table in tables)
        {
            using var command = connection.CreateCommand();
            command.CommandText = $"SELECT * FROM {table};";
            using var reader = command.ExecuteReader();
            // 主鍵最多三欄，而且都在最前面；寫入的先後不影響內容。
            var order = string.Join(", ", Enumerable.Range(1, Math.Min(3, reader.FieldCount)));
            reader.Close();
            command.CommandText = $"SELECT * FROM {table} ORDER BY {order};";
            using var sorted = command.ExecuteReader();
            var rows = new JsonArray();
            while (sorted.Read())
            {
                rows.Add(new JsonArray([.. Enumerable.Range(0, sorted.FieldCount).Select(column => Stored(sorted.GetValue(column)))]));
            }

            if (rows.Count > 0)
            {
                dump[table] = rows;
            }
        }

        return dump;
    }

    private static JsonNode? Stored(object value) => value switch
    {
        DBNull => null,
        long number => JsonValue.Create(number),
        double number => new JsonObject { ["real"] = BitConverter.DoubleToInt64Bits(number).ToString("X16", CultureInfo.InvariantCulture) },
        byte[] bytes => new JsonObject { ["blob"] = Convert.ToHexString(bytes) },
        _ => JsonValue.Create((string)value),
    };
}

/// <summary>固定的時間；本地時區是固定的時差。</summary>
internal sealed class DataTime(DateTimeOffset now) : TimeProvider
{
    public DateTimeOffset Now { get; set; } = now;

    public override DateTimeOffset GetUtcNow() => Now.ToUniversalTime();

    public override TimeZoneInfo LocalTimeZone => TimeZoneInfo.CreateCustomTimeZone("golden", Now.Offset, "golden", "golden");
}

/// <summary>建立資料庫的每一個陳述式，與會影響檔案格式的設定。</summary>
internal sealed class DataSchemaGolden : IGolden
{
    public string Name => "data_schema";

    public IEnumerable<object> Lines()
    {
        using var workspace = new DataWorkspace();
        DatabaseInitializer.Ensure(workspace.Database);
        using var connection = DataWorkspace.Open(workspace.Database);
        foreach (var pragma in new[] { "journal_mode", "page_size", "encoding", "auto_vacuum", "user_version", "application_id" })
        {
            using var command = connection.CreateCommand();
            command.CommandText = $"PRAGMA {pragma};";
            yield return new { pragma, value = Convert.ToString(command.ExecuteScalar(), CultureInfo.InvariantCulture) };
        }

        using var objects = connection.CreateCommand();
        objects.CommandText = "SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY rowid;";
        using var reader = objects.ExecuteReader();
        while (reader.Read())
        {
            yield return new
            {
                type = reader.GetString(0),
                name = reader.GetString(1),
                table = reader.GetString(2),
                sql = reader.IsDBNull(3) ? null : reader.GetString(3).ReplaceLineEndings("\n"),
            };
        }
    }
}

/// <summary>時間欄的寫入與讀回。讀回的部分包含這個程式不會寫出的格式：檔案被外部改過才會遇到。</summary>
internal sealed class DataTimesGolden : IGolden
{
    public string Name => "data_times";

    public IEnumerable<object> Lines()
    {
        var random = new Random(20261223);
        long[] ticks =
        [
            0, 1, 9_999_999, 10_000_000, DateTimeOffset.UnixEpoch.Ticks - 1, DateTimeOffset.UnixEpoch.Ticks, DateTimeOffset.UnixEpoch.Ticks + 1,
            DateTime.MaxValue.Ticks, DateTime.MaxValue.Ticks - 1, new DateTime(2024, 2, 29).Ticks, new DateTime(1900, 3, 1).Ticks - 1,
            .. Enumerable.Range(0, 60).Select(_ => random.NextInt64(DateTime.MaxValue.Ticks)),
            .. Enumerable.Range(0, 40).Select(_ => new DateTime(2026, 1, 1).Ticks + random.NextInt64(TimeSpan.TicksPerDay * 400)),
        ];
        foreach (var tick in ticks)
        {
            yield return new { ticks = tick, written = CacheRepository.FormatTime(new DateTimeOffset(tick, TimeSpan.Zero)) };
        }

        foreach (var text in Texts(random))
        {
            string? read;
            try
            {
                read = CacheRepository.ParseTime(text).ToString("O", CultureInfo.InvariantCulture);
            }
            catch (FormatException)
            {
                read = null;
            }

            yield return new { text, read };
        }
    }

    private static IEnumerable<string> Texts(Random random)
    {
        string[] offsets = ["+00:00", "-00:00", "Z", "+08:00", "-03:30", "+14:00", "-14:00", "+14:01", "-15:00", "+05:45"];
        for (var count = 0; count < 120; count++)
        {
            var at = new DateTime(2026, 1, 1).AddTicks(random.NextInt64(TimeSpan.TicksPerDay * 400));
            var digits = count % 8;
            var format = digits == 0 ? "yyyy-MM-ddTHH:mm:ss" : "yyyy-MM-ddTHH:mm:ss." + new string('f', digits);
            yield return at.ToString(format, CultureInfo.InvariantCulture) + offsets[count % offsets.Length];
        }

        string[] texts =
        [
            "", " ", "昨天", "2026", "null", "0",
            // 日期或時間不存在
            "2026-02-29T00:00:00.0000000+00:00", "2024-02-29T00:00:00.0000000+00:00", "2026-13-01T00:00:00.0000000+00:00", "2026-00-10T00:00:00.0000000+00:00",
            "2026-10-32T00:00:00.0000000+00:00", "2026-10-24T24:00:00.0000000+00:00", "2026-10-24T23:60:00.0000000+00:00", "2026-10-24T23:59:60.0000000+00:00",
            // 換成 UTC 之後超出範圍
            "0001-01-01T00:00:00.0000000+00:00", "0001-01-01T00:00:00.0000000+08:00", "0001-01-01T08:00:00.0000000+08:00", "0001-01-01T00:00:00.0000000-08:00",
            "9999-12-31T23:59:59.9999999+00:00", "9999-12-31T23:59:59.9999999-08:00", "9999-12-31T23:59:59.9999999+08:00", "0000-01-01T00:00:00.0000000+00:00", "10000-01-01T00:00:00.0000000+00:00",
            // 前後多了東西
            "2026-10-24T02:00:00.0000000+00:00 ", " 2026-10-24T02:00:00.0000000+00:00", "2026-10-24T02:00:00.0000000+00:00x", "2026-10-24T02:00:00.0000000+00:00\n", "\"2026-10-24T02:00:00.0000000+00:00\"",
            // 缺了東西。七位小數而沒有時差的不放：C# 版當成電腦的時區，結果每台電腦不同。
            "2026-10-24T02:00:00", "2026-10-24T02:00", "2026-10-24", "2026-10-24T02:00:00.+00:00", "2026-10-24T02:00:00.0000000+00", "2026-10-24T02:00:00.0000000+0000",
            // 其他寫法
            "2026-10-24t02:00:00.0000000z", "2026-10-24 02:00:00.0000000+00:00", "2026-10-24 02:00:00", "2026/10/24 02:00:00", "10/24/2026 02:00", "Sat, 24 Oct 2026 02:00:00 GMT",
            "2026-10-24T02:00:00.00000001+00:00", "2026-10-24T02:00:00.99999995+00:00", "2026-10-24T02:00:00.0000000 +00:00", "2026-10-24T02:00:00,0000000+00:00",
            "-2026-10-24T02:00:00.0000000+00:00", "+2026-10-24T02:00:00.0000000+00:00", "２０２６-10-24T02:00:00.0000000+00:00", "2026-1-2T03:04:05.0000000+00:00",
            "2026-10-24T02:00:00.0000000−08:00", "2026-10-24T02:00:00.0000000+08:60", "2026-10-24T02:00:00.0000000+8:00",
        ];
        foreach (var text in texts)
        {
            yield return text;
        }
    }
}

/// <summary>欄位的內容不是這個程式會寫的：型別不符、NULL、超出範圍、壞掉的 JSON。讀得到什麼、什麼時候是錯誤，要和 C# 版一樣。</summary>
internal sealed class DataOddRowsGolden : IGolden
{
    public string Name => "data_odd_rows";

    /// <summary>可以放進任何欄位的值（SQL）。</summary>
    private static readonly string[] Values =
    [
        "NULL", "0", "1", "-1", "2147483647", "2147483648", "-2147483649", "9223372036854775807", "1.5", "-9.7", "1e300", "9e999", "''", "'abc'", "'12abc'", "' 7x'", "'-5.9x'",
        "'99999999999999999999x'", "'-99999999999999999999x'", "'1e3x'", "'.5x'", "'+3x'", "'1e+x'", "x''", "x'3132'", "CAST(x'FF41C3' AS TEXT)", "CAST(x'410042' AS TEXT)", "'\U0001F680'", "'Own'", "'2026-10-24T02:00:00.0000000+00:00'",
    ];

    public IEnumerable<object> Lines()
    {
        // 不檢查 NOT NULL，才放得進 NULL；欄位的型別（決定存進去時怎麼轉）和真正的表相同。
        foreach (var (table, column, query) in Columns())
        {
            var values = column switch
            {
                "pr_numbers" or "item_ids" => [.. Values, .. JsonTexts()],
                "category" => [.. Values, "'own'", "'Organization'", "'Collaborator'", "' Own'", "'2'", "'3'", "'Own, Organization'"],
                // .NET 把 1.5 讀成「今年」的 1 月 5 日，每年結果不同。
                "run_started_at" or "created_at" or "requested_at" or "stopped_at" => [.. Values.Where(value => value != "1.5")],
                _ => Values,
            };
            foreach (var value in values)
            {
                using var workspace = new DataWorkspace();
                CreateRow(workspace, table, column, value);
                yield return new { table, column, value, read = DataJson.Try(() => Read(new CacheRepository(workspace.Database, new DataTime(DateTimeOffset.UnixEpoch)), query)) };
            }
        }
    }

    /// <summary>每種欄位各挑幾個，涵蓋每一種讀取方式。</summary>
    private static IEnumerable<(string Table, string Column, string Query)> Columns() =>
    [
        ("runs", "run_number", "runs"), ("runs", "workflow_id", "runs"), ("runs", "actor_id", "runs"), ("runs", "display_title", "runs"), ("runs", "status", "runs"),
        ("runs", "pr_numbers", "runs"), ("runs", "run_started_at", "runs"), ("runs", "created_at", "runs"),
        ("repos", "is_fork", "repos"), ("repos", "category", "repos"), ("repos", "workflows_total", "states"), ("repos", "missing_rounds", "states"),
        ("duration_samples", "duration_seconds", "samples"), ("http_cache", "item_ids", "cache"), ("http_cache", "etag", "cache"),
        ("pending_reruns", "prev_attempt", "reruns"), ("pending_reruns", "requested_at", "reruns"),
        ("status_snapshot", "stopped_at", "snapshot"), ("status_snapshot", "refresh_partial", "snapshot"),
    ];

    private static IEnumerable<string> JsonTexts() =>
        new[]
        {
            "[]", "[1]", "[3,1,2,1]", " [ 1 , 2 ] ", "[1,2", "[1,2]x", "[1,2,]", "[,1]", "[1.0]", "[1.5]", "[1e2]", "[-1]", "[-0]", "[01]", "[+1]", "[2147483647]", "[2147483648]", "[9223372036854775807]",
            "[9223372036854775808]", "[null]", "[\"1\"]", "[true]", "[[1]]", "null", "true", "1", "{}", "\"[1]\"", "[1]//x", "[1]/*x*/", "\uFEFF[1]", "[NaN]", "[1]\u00A0", "\t[1]\r\n",
        }.Select(text => "'" + text.Replace("'", "''", StringComparison.Ordinal) + "'");

    private static void CreateRow(DataWorkspace workspace, string table, string column, string value)
    {
        File.WriteAllBytes(workspace.Database, DataWorkspace.EmptyDatabase);
        using var connection = DataWorkspace.Open(workspace.Database);
        using var command = connection.CreateCommand();
        command.CommandText = RowSql(table, column, value);
        command.ExecuteNonQuery();
    }

    /// <summary>把表換成沒有 NOT NULL 的同一張，放一列正常的資料，再把一個欄位改成 <paramref name="value"/>。Rust 的測試組同樣的 SQL。</summary>
    private static string RowSql(string table, string column, string value) => $"""
        PRAGMA writable_schema = ON;
        UPDATE sqlite_master SET sql = replace(sql, ' NOT NULL', '') WHERE type = 'table' AND name = '{table}';
        PRAGMA writable_schema = RESET;
        {NormalRow(table)}
        UPDATE {table} SET {column} = {value};
        """;

    private static string NormalRow(string table) => table switch
    {
        "runs" => """
            INSERT INTO runs (run_id, repo_id, workflow_id, path, run_number, run_attempt, display_title, event, head_sha, head_repo_id, pr_numbers, created_at, updated_at, html_url, fetched_at)
            VALUES (5, 1, 2, 'p', 3, 4, 't', 'push', 's', 1, '[]', '2026-10-24T02:00:00.0000000+00:00', '2026-10-24T02:00:00.0000000+00:00', 'u', 'f');
            """,
        "repos" => """
            INSERT INTO repos (repo_id, full_name, name, owner_id, owner_login, owner_type, category, is_fork, is_archived, is_disabled, is_private, default_branch, html_url)
            VALUES (1, 'o/r', 'r', 9, 'o', 'User', 'Own', 0, 0, 0, 0, 'main', 'u');
            """,
        "duration_samples" => "INSERT INTO duration_samples VALUES (5, 1, 1, 2, 10, 'c');",
        "http_cache" => "INSERT INTO http_cache VALUES ('/user', 'e', 'n', '[1]', 'u');",
        "pending_reruns" => "INSERT INTO pending_reruns VALUES (5, 1, 2, '2026-10-24T02:00:00.0000000+00:00', 1), (6, 1, 2, '2026-10-24T02:00:00.0000000+00:00', 1);",
        "status_snapshot" => "INSERT INTO status_snapshot VALUES (1, '2026-10-24T02:00:00.0000000+00:00', '2026-10-24T02:00:00.0000000+00:00', NULL, 'v', 'j', 1, 2, 0);",
        _ => throw new ArgumentOutOfRangeException(nameof(table)),
    };

    private static object? Read(CacheRepository repository, string query)
    {
        switch (query)
        {
            case "runs":
                return repository.GetRuns(1);
            case "repos":
                return repository.GetRepos();
            case "states":
                return repository.GetRepoStates();
            case "samples":
                return repository.GetDurationSamples(1, 2);
            case "cache":
                return repository.Get("/user");
            case "snapshot":
                return repository.GetStatusSnapshot();
            default:
                var skipped = new List<long>();
                var rows = repository.GetPendingReruns((runId, _) => skipped.Add(runId));
                return new object[] { rows, skipped };
        }
    }
}

/// <summary>命令列讀狀態表：資料庫在各種建立到一半、版本不同、壞掉的狀態。</summary>
internal sealed class DataStatusReaderGolden : IGolden
{
    public string Name => "data_status_reader";

    private const string Row = "INSERT INTO status_snapshot VALUES (1, '2026-10-29T02:00:00.0000000+00:00', '2026-10-29T10:00:01.0000000+08:00', NULL, '0.2.0', '{\"a\":\"修正 \U0001F680\"}', 7, 6, 1);";

    private static readonly string[] Versions = ["NULL", "0", "1", "2", "-1", "1.0", "1.5", "'1'", "' 1'", "'1x'", "'x'", "x'31'", "9223372036854775807"];

    public IEnumerable<object> Lines()
    {
        // 從空白檔案開始，或從建好的資料庫開始
        foreach (var (empty, sql) in Cases())
        {
            using var workspace = new DataWorkspace();
            File.WriteAllBytes(workspace.Database, empty ? [] : DataWorkspace.EmptyDatabase);
            if (sql.Length > 0)
            {
                workspace.Execute(sql);
            }

            yield return new { empty, sql, read = DataJson.Try(() => StatusSnapshotReader.Read(workspace.Database, TimeSpan.FromSeconds(1))) };
        }

        foreach (var ticks in new[] { long.MinValue, -10_000_001, -1, 0, 1, 9_999_999, 10_000_000, 10_000_001, 49_999_999, 50_000_000, 50_000_001, 21474836469999999, 21474836470000000, 21474836470000001, long.MaxValue })
        {
            var builder = new SqliteConnectionStringBuilder(StatusSnapshotReader.BuildConnectionString("cache.db", TimeSpan.FromTicks(ticks)));
            yield return new { ticks, seconds = builder.DefaultTimeout };
        }
    }

    private static IEnumerable<(bool Empty, string Sql)> Cases()
    {
        yield return (true, "");
        yield return (true, "CREATE TABLE other (x);");
        yield return (true, "CREATE TABLE schema_version (version INTEGER NOT NULL);");
        yield return (true, "CREATE TABLE schema_version (version INTEGER NOT NULL); INSERT INTO schema_version VALUES (1);");
        yield return (true, "CREATE TABLE schema_version (version INTEGER NOT NULL); INSERT INTO schema_version VALUES (2);");
        yield return (true, "CREATE TABLE schema_version (other INTEGER);");
        yield return (true, "CREATE TABLE Schema_Version (version INTEGER); INSERT INTO Schema_Version VALUES (2);");
        yield return (true, "CREATE VIEW schema_version AS SELECT 2 AS version;");
        yield return (true, "CREATE TABLE status_snapshot (id INTEGER PRIMARY KEY);");
        yield return (true, "CREATE VIEW status_snapshot AS SELECT 1 AS id;");
        yield return (false, "");
        yield return (false, Row);
        yield return (false, "DELETE FROM schema_version;" + Row);
        yield return (false, "DROP TABLE schema_version;" + Row);
        yield return (false, "DROP TABLE status_snapshot;");
        yield return (false, "DROP TABLE status_snapshot; UPDATE schema_version SET version = 2;");
        yield return (false, "INSERT INTO schema_version VALUES (1);" + Row);
        yield return (false, "INSERT INTO schema_version VALUES (2);" + Row);
        foreach (var version in Versions)
        {
            yield return (false, $"DROP TABLE schema_version; CREATE TABLE schema_version (version); INSERT INTO schema_version VALUES ({version});" + Row);
            yield return (false, $"DROP TABLE schema_version; CREATE TABLE schema_version (version INTEGER); INSERT INTO schema_version VALUES ({version});" + Row);
        }

        foreach (var change in new[] { "written_at = '昨天'", "heartbeat_at = ''", "stopped_at = 'x'", "stopped_at = '2026-10-29T02:00:02.0000000+00:00'", "status_json = ''", "status_json = x'FF'", "app_version = 5", "refresh_done_seq = 'x'", "refresh_partial = 2" })
        {
            yield return (false, Row + $"UPDATE status_snapshot SET {change};");
        }
    }
}
