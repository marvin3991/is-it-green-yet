using System.Globalization;
using System.Text;
using System.Text.Json.Nodes;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Core.Data;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.GitHub;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Logging;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Tests.TestSupport;
using Microsoft.Data.Sqlite;

namespace IsItGreenYet.EngineDiff;

/// <summary>
/// 把一個情境交給 C# 版的引擎跑完，回傳看得到的每一件事。引擎跑的是真的背景迴圈（<see cref="MonitorEngine.StartAsync"/>）。
/// 執行緒池只有一條執行緒（見 Program.cs），所以每次的先後都相同，也和 Rust 版的單一執行緒一樣：一件工作做到要等待才換下一件。
/// Rust 版在 tests/differential/runner.rs，兩邊要一起改。
/// </summary>
internal sealed class ScenarioRunner
{
    private static readonly DateTimeOffset Start = new(2026, 10, 24, 2, 0, 0, TimeSpan.Zero);

    /// <summary>一個步驟最多醒來幾次；超過代表迴圈停不下來。</summary>
    private const int MaxWakes = 20_000;

    /// <summary>同一刻連續幾步沒有送出請求就當成空轉，讓時間前進 1 毫秒。</summary>
    private const int IdleStepsBeforeSpin = 20;

    private readonly JsonObject _scenario;
    private readonly List<string> _lines = [];
    private readonly ScenarioClock _clock = new(Start);
    private readonly Canonical _canonical = new(Start);
    private readonly TempWorkspace _workspace = new();
    private readonly ScenarioServer _server;
    private readonly TokenQueue _tokens;
    private readonly AppSettings _settings = new() { CheckForUpdates = false };
    private readonly SecretRedactor _redactor = new();
    private readonly ApiLog _apiLog;
    private readonly ErrorLog _errorLog;
    private readonly CacheRepository _cache;
    private readonly List<Task> _operations = [];
    private readonly Dictionary<string, long> _read = [];

    private MonitorEngine? _engine;
    private CancellationTokenSource _users = new();
    private Dictionary<string, string> _shown = [];
    private MonitorSnapshot? _last;
    private TimeSpan _shownAt;
    private string _shownDue = string.Empty;
    private string _shownStatus = string.Empty;
    private int _operation;

    /// <summary>進行中的使用者操作有幾個。</summary>
    private int _running;

    /// <summary>上一個使用者操作的步驟因為 <see cref="Busy"/> 沒有開始。</summary>
    private bool _skipped;

    private int _idleSteps;
    private (int Requests, TimeSpan At) _idleSince;
    private FileStream? _held;

    /// <summary>另一個程式的連線，拿著 cache.db 的寫入鎖。</summary>
    private SqliteConnection? _locker;

    /// <summary>每一種事件呼叫過幾次處理常式；<c>throws</c> 裡列出的那幾次要丟例外。</summary>
    private readonly Dictionary<string, int> _raised = [];

    private ScenarioRunner(JsonObject scenario)
    {
        _scenario = scenario;
        _server = new ScenarioServer(scenario, _clock, Add, op => Perform(op));
        _tokens = new TokenQueue(_clock, scenario.List("tokens"));
        var paths = _workspace.Paths;
        _apiLog = new ApiLog(paths.LogsDirectory, _redactor, _clock);
        _errorLog = new ErrorLog(paths.RootDirectory, _redactor, _clock);
        DatabaseInitializer.Ensure(paths.CacheDbPath, _clock);
        _cache = new CacheRepository(paths.CacheDbPath, _clock);
        if (scenario["settings"] is JsonObject settings)
        {
            Patch(settings);
        }

        FillLog(ApiLogPath, scenario["logs"].Long("api"));
        FillLog(paths.ErrorLogPath, scenario["logs"].Long("error"));
    }

    private string ApiLogPath => Path.Combine(_workspace.Paths.LogsDirectory, "api.log");

    public static async Task<List<string>> Run(JsonObject scenario)
    {
        var runner = new ScenarioRunner(scenario);
        try
        {
            foreach (var sql in scenario.List("db"))
            {
                runner.Execute(sql!.GetValue<string>());
            }

            await runner.StartEngine().ConfigureAwait(false);
            var number = 0;
            foreach (var step in scenario.List("steps"))
            {
                var op = step!.AsArray();
                runner.Add(string.Create(CultureInfo.InvariantCulture, $"# {++number} {ScenarioJson.Canonical(op)}"));
                await runner.Step(op).ConfigureAwait(false);
                await runner.Settle().ConfigureAwait(false);
                runner.Observe(everything: true);
            }

            runner.Add("# end");
            await runner.StopEngine().ConfigureAwait(false);
            runner.Observe(everything: true);
            runner.DumpFiles();
            runner.DumpDatabase();
            return runner._lines;
        }
        finally
        {
            if (runner._held is { } held)
            {
                await held.DisposeAsync().ConfigureAwait(false);
            }

            runner._locker?.Dispose();

            if (runner._engine is { } engine)
            {
                await engine.DisposeAsync().ConfigureAwait(false);
            }

            runner._users.Dispose();
            runner._workspace.Dispose();
        }
    }

    // ── 步驟 ──────────────────────────────────────────────────────

    private async Task Step(JsonArray op)
    {
        switch (op[0]!.GetValue<string>())
        {
            case "run":
                await RunFor(Milliseconds(op[1]), Milliseconds(op[2])).ConfigureAwait(false);
                break;
            case "jump":
                _server.Jumped();
                _clock.Advance(Milliseconds(op[1]));
                break;
            case "restart":
                await StopEngine().ConfigureAwait(false);
                _clock.Advance(Milliseconds(op[1]));
                await StartEngine().ConfigureAwait(false);
                break;
            case "batch":
                foreach (var inner in op.Skip(1))
                {
                    Perform(inner!.AsArray());
                }

                break;
            default:
                Perform(op);
                break;
        }
    }

    /// <summary>不必等待的步驟；規則的 <c>do</c> 也用這些（在請求進行中執行）。</summary>
    private void Perform(JsonArray op)
    {
        switch (op[0]!.GetValue<string>())
        {
            case "wall":
                _clock.ShiftWall(Milliseconds(op[1]));
                break;
            case "mono":
                _server.Jumped();
                _clock.AdvanceMonotonic(Milliseconds(op[1]));
                break;
            case "zone":
                _clock.SetZone(TimeSpan.FromMinutes(op[1]!.Whole()));
                break;
            case "tick":
                _engine!.Tick();
                break;
            case "cmd":
                _engine!.Post(Command(op));
                break;
            case "settings":
                Patch(op[1]!.AsObject());
                _engine!.Post(new EngineCommand.SettingsChanged(_settings));
                break;
            case "copy" or "check" or "write" when Busy(op):
                Add("busy");
                break;
            case "copy":
                Operate(async (engine, ct) => Canonical.Result(await engine.CopyFailedLogAsync(op[1]!.Whole(), op[2]!.Whole(), ct).ConfigureAwait(false)));
                break;
            case "check":
                Operate(async (engine, ct) => Canonical.Result(await engine.CheckConnectionAsync(ct).ConfigureAwait(false)));
                break;
            case "write":
                var action = Enum.Parse<WriteAction>(op[1]!.GetValue<string>());
                Operate(async (engine, ct) => Canonical.Result(
                    await engine.SendWriteAsync(action, op[2]!.Whole(), op[3]!.Whole(), (int)op[4]!.Whole(), ct).ConfigureAwait(false)));
                break;
            case "cancelUsers":
                _users.Cancel();
                _users = new CancellationTokenSource();
                break;
            case "world":
                _server.ApplyDueEvents();
                _server.Apply(new JsonArray([.. op.Skip(1).Select(item => item?.DeepClone())]));
                break;
            case "rule":
                _server.AddRule(op[1]!.DeepClone().AsObject());
                break;
            case "unrule":
                _server.RemoveRules(op[1]?.GetValue<string>());
                break;
            case "net":
                _server.NetworkDown = !op[1]!.GetValue<bool>();
                break;
            case "tokens":
                _tokens.Replace(op[1]!.AsArray());
                break;
            case "corrupt":
                Corrupt(op[1]!.GetValue<string>());
                break;
            case "garbage":
                // 檔頭壞掉：開啟時就回 SQLITE_NOTADB。
                SqliteConnection.ClearAllPools();
                Overwrite(0, 100);
                break;
            case "hold":
                // 另一個程式開著 cache.db，不讓別人改名或刪除。
                _held ??= new FileStream(_workspace.Paths.CacheDbPath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite);
                break;
            case "release":
                _held?.Dispose();
                _held = null;
                break;
            case "lock":
                // 另一個程式開始寫入、一直沒有結束：引擎的每次寫入都真的等到 SQLite 放棄（30 秒），所以產生器不用這個步驟。
                _locker = Connect();
                Execute(_locker, "BEGIN IMMEDIATE;");
                break;
            case "unlock":
                _locker?.Dispose();
                _locker = null;
                break;
            case "sql":
                try
                {
                    Execute(op[1]!.GetValue<string>());
                }
                catch (SqliteException exception)
                {
                    Add("sql failed " + exception.SqliteErrorCode.ToString(CultureInfo.InvariantCulture));
                }

                break;
            default:
                throw new InvalidOperationException("不認得的步驟：" + ScenarioJson.Canonical(op));
        }
    }

    private static EngineCommand Command(JsonArray op) => op[1]!.GetValue<string>() switch
    {
        "RefreshAll" => new EngineCommand.RefreshAll(),
        "SetLocked" => new EngineCommand.SetLocked(op[2]!.GetValue<bool>()),
        "Suspend" => new EngineCommand.Suspend(),
        "Resume" => new EngineCommand.Resume(),
        "NetworkAvailable" => new EngineCommand.NetworkAvailable(),
        "SetRefreshMode" => new EngineCommand.SetRefreshMode(Enum.Parse<RefreshMode>(op[2]!.GetValue<string>())),
        "SetOverride" => new EngineCommand.SetOverride(op[2]!.Whole(), new RepoOverride(op[3]!.GetValue<bool>(), op[4]!.GetValue<bool>())),
        "SetWatched" => new EngineCommand.SetWatched(op[2]!.Whole(), op[3]!.GetValue<bool>()),
        "RecheckAuth" => new EngineCommand.RecheckAuth(),
        "TimeZoneChanged" => new EngineCommand.TimeZoneChanged(),
        "ToastDismissed" => new EngineCommand.ToastDismissed(),
        "RepoManagerOpened" => new EngineCommand.RepoManagerOpened(),
        "CliRefresh" => new EngineCommand.CliRefresh(),
        var name => throw new InvalidOperationException("不認得的指令：" + name),
    };

    private void Patch(JsonObject patch)
    {
        foreach (var (name, value) in patch)
        {
            switch (name)
            {
                case "lang":
                    _settings.Language = Enum.Parse<AppLanguage>(value!.GetValue<string>());
                    break;
                case "auth":
                    _settings.AuthMode = Enum.Parse<AuthMode>(value!.GetValue<string>());
                    break;
                case "ignoreEnv":
                    _settings.IgnoreGhTokenEnv = value!.GetValue<bool>();
                    break;
                case "forks":
                    _settings.IncludeForks = value!.GetValue<bool>();
                    break;
                case "collab":
                    _settings.IncludeCollaboratorRepos = value!.GetValue<bool>();
                    break;
                case "mode":
                    _settings.RefreshMode = Enum.Parse<RefreshMode>(value!.GetValue<string>());
                    break;
                case "notifyFailure":
                    _settings.NotifyTrackedFailure = value!.GetValue<bool>();
                    break;
                case "notifyMine":
                    _settings.NotifyMyRunSuccess = value!.GetValue<bool>();
                    break;
                case "notifyWatched":
                    _settings.NotifyWatchedRunDone = value!.GetValue<bool>();
                    break;
                case "failureSeconds":
                    _settings.FailureToastSeconds = (int)value!.Whole();
                    break;
                case "successSeconds":
                    _settings.SuccessToastSeconds = (int)value!.Whole();
                    break;
                case "tail":
                    _settings.LogTailLines = (int)value!.Whole();
                    break;
                case "writes":
                    _settings.AllowWriteActions = value!.GetValue<bool>();
                    break;
                case "updates":
                    _settings.CheckForUpdates = value!.GetValue<bool>();
                    break;
                case "lastCheck":
                    _settings.LastUpdateCheckUtc = value is null ? null : Start + TimeSpan.FromSeconds(value.Whole());
                    break;
                case "lastVersion":
                    _settings.LastNotifiedVersion = value?.GetValue<string>();
                    break;
                default:
                    throw new InvalidOperationException("不認得的設定：" + name);
            }
        }
    }

    // ── 引擎 ──────────────────────────────────────────────────────

    private async Task StartEngine()
    {
        var engine = new MonitorEngine(new EngineDependencies(
            _clock,
            _server,
            _workspace.Paths,
            _cache,
            _settings,
            _tokens,
            _apiLog,
            _errorLog,
            _redactor,
            Canonical.UserAgent,
            _clock.GetUtcNow(),
            _scenario.Text("app") ?? "0.4.0"));

        // 先登記會失敗的，再登記記錄結果的：前一個失敗時，後一個照樣要收到。
        engine.SnapshotPublished += _ => ThrowIfPlanned("snapshot");
        engine.ToastReady += _ => ThrowIfPlanned("toast");
        engine.UpdateCheckRecorded += _ => ThrowIfPlanned("record");
        engine.SnapshotPublished += OnSnapshot;
        engine.ToastReady += toast => _lines.AddRange(At(Canonical.Toast(toast)));
        engine.UpdateCheckRecorded += record =>
        {
            Add(_canonical.Record(record));
            record.ApplyTo(_settings);
        };
        _engine = engine;
        _shown = [];
        _operations.Add(Task.Run(async () =>
        {
            try
            {
                await engine.StartAsync(CancellationToken.None).ConfigureAwait(false);
            }
            catch (Exception exception)
            {
                Add("start !" + Kind(exception));
            }
        }));
        await Settle().ConfigureAwait(false);
        Observe(everything: true);
    }

    /// <summary>App 的處理常式出錯：情境的 <c>throws</c> 列出每一種事件的第幾次。種類在 Rust 版是 panic，見 Canonical.ErrorKind。</summary>
    private void ThrowIfPlanned(string name)
    {
        var count = _raised[name] = _raised.GetValueOrDefault(name) + 1;
        if (_scenario["throws"].List(name).Any(item => item!.Whole() == count))
        {
            throw new IndexOutOfRangeException("模擬處理常式出錯");
        }
    }

    private async Task StopEngine()
    {
        if (_engine is not { } engine)
        {
            return;
        }

        await engine.DisposeAsync().ConfigureAwait(false);
        _engine = null;
        await Settle().ConfigureAwait(false);

        // 輪詢與使用者操作的請求同時被取消時，誰先寫記錄沒有固定的先後，排好再比。
        _lines.AddRange(RequestLog().Order(StringComparer.Ordinal));
    }

    /// <summary>
    /// 前一個使用者操作還沒結束時不開始新的，除非步驟的最後寫了 <c>together</c>，而且前一個操作步驟真的開始了。
    /// 兩個操作排隊時，前一個結束的那一刻是下一個操作先跑、還是引擎的迴圈先跑，在 C# 版要看執行緒池，沒有固定的規則可以比。
    /// </summary>
    private bool Busy(JsonArray op)
    {
        var together = op[^1] is JsonValue last && last.TryGetValue<string>(out var text) && text == "together";
        _skipped = _running > 0 && (_skipped || !together);
        return _skipped;
    }

    /// <summary>使用者操作和引擎同時進行；完成的那一刻寫下結果。</summary>
    private void Operate(Func<MonitorEngine, CancellationToken, Task<string>> start)
    {
        var number = ++_operation;
        var engine = _engine!;
        var ct = _users.Token;
        _running++;
        _operations.Add(Task.Run(async () =>
        {
            string result;
            try
            {
                result = await start(engine, ct).ConfigureAwait(false);
            }
            catch (Exception exception)
            {
                result = "!" + Kind(exception);
            }

            _running--;
            Add(string.Create(CultureInfo.InvariantCulture, $"done {number} {result}"));
        }));
    }

    private static string Kind(Exception exception) => exception is OperationCanceledException ? "Cancelled" : exception.GetType().Name;

    /// <summary>推進這麼久，中間每個到期的計時器都各停一次；<paramref name="tick"/> 不是 0 時每隔這麼久像 App 一樣呼叫 Tick。</summary>
    private async Task RunFor(TimeSpan length, TimeSpan tick)
    {
        var end = _clock.Elapsed + length;
        var nextTick = tick > TimeSpan.Zero ? _clock.Elapsed + tick : TimeSpan.MaxValue;
        for (var wakes = 0; wakes < MaxWakes; wakes++)
        {
            var now = _clock.Elapsed;
            var next = nextTick < end ? nextTick : end;
            if (_clock.Due is [var due, ..] && due < next)
            {
                next = due;
            }

            _clock.Advance(next > now ? next - now : TimeSpan.Zero);
            await Settle().ConfigureAwait(false);
            if (next == nextTick)
            {
                // 等到期的工作都做完才呼叫：同一刻的先後才固定。
                _engine!.Tick();
                nextTick += tick;
                await Settle().ConfigureAwait(false);
            }

            Observe(everything: false);
            if (next >= end)
            {
                return;
            }
        }

        Add("still running after " + MaxWakes.ToString(CultureInfo.InvariantCulture) + " wakes");
    }

    /// <summary>讓出執行緒，直到沒有人在做事；到期的計時器一個一個觸發。</summary>
    private async Task Settle()
    {
        const int Rounds = 30;
        do
        {
            long before;
            do
            {
                before = _clock.Reads;
                for (var round = 0; round < Rounds; round++)
                {
                    await Task.Yield();
                }
            }
            while (before != _clock.Reads);
        }
        while (_clock.FireNext());

        foreach (var failed in _operations.Where(operation => operation.IsFaulted).ToList())
        {
            await failed.ConfigureAwait(false);
        }

        _operations.RemoveAll(operation => operation.IsCompleted);
    }

    // ── 看結果 ────────────────────────────────────────────────────

    private void Add(string line) => _lines.AddRange(At([line]));

    /// <summary>時間和上一行不同時先寫一行現在是第幾秒。</summary>
    private IEnumerable<string> At(IEnumerable<string> lines)
    {
        var now = _clock.Elapsed;
        if (now != _shownAt)
        {
            _shownAt = now;
            yield return "@ " + Canonical.Seconds(now.Ticks);
        }

        foreach (var line in lines)
        {
            yield return line;
        }
    }

    private void OnSnapshot(MonitorSnapshot snapshot)
    {
        _last = snapshot;
        _canonical.SnapshotNow = _clock.GetUtcNow();
        var items = _canonical.Snapshot(snapshot);
        var changed = items.Where(item => !_shown.TryGetValue(item.Key, out var shown) || shown != item.Value).ToList();
        var current = items.ToDictionary(item => item.Key, item => item.Value);
        var gone = _shown.Keys.Where(key => !current.ContainsKey(key)).Order(StringComparer.Ordinal).ToList();
        if (changed.Count > 0 || gone.Count > 0)
        {
            Add("snapshot " + snapshot.Sequence.ToString(CultureInfo.InvariantCulture));
            _lines.AddRange(changed.Select(item => $"  {item.Key}: {item.Value}"));
            _lines.AddRange(gone.Select(key => "  - " + key));
        }

        _shown = current;
        Spin();
    }

    /// <summary>
    /// .NET 的 Task.Delay 捨去不到 1 毫秒的部分：真實的時鐘會空轉到那一刻，假的時鐘不動就停不下來。
    /// 同一刻一直做沒有送出請求的步驟時，讓時間前進 1 毫秒。
    /// </summary>
    private void Spin()
    {
        var now = (_server.Requests, _clock.Elapsed);
        if (now != _idleSince)
        {
            _idleSince = now;
            _idleSteps = 0;
            return;
        }

        if (++_idleSteps >= IdleStepsBeforeSpin)
        {
            Add("spinning");
            _clock.Advance(TimeSpan.FromMilliseconds(1));
        }
    }

    private void Observe(bool everything)
    {
        var due = string.Join(" ", _clock.Due.Select(at => Canonical.Seconds(at.Ticks)));
        if (due != _shownDue)
        {
            _shownDue = due;
            Add("due " + due);
        }

        _lines.AddRange(RequestLog());
        _lines.AddRange(Canonical.ErrorEntries(NewText(_workspace.Paths.ErrorLogPath)));
        if (!everything)
        {
            return;
        }

        _idleSteps = 0;
        if (_last is { } last)
        {
            _lines.AddRange(Canonical.Eta(last));
        }

        Add(string.Create(CultureInfo.InvariantCulture, $"published {_last?.Sequence ?? 0} tokens {_tokens.Calls}"));
        ShowStatus();
    }

    private IEnumerable<string> RequestLog() => NewText(ApiLogPath)
        .Split("\r\n", StringSplitOptions.RemoveEmptyEntries).Select(line => "api " + line.Replace('\t', ' '));

    /// <summary>啟動前記錄檔已經有這麼多位元組，快滿或已經超過上限；結果只看之後寫的。</summary>
    private void FillLog(string path, long size)
    {
        if (size > 0)
        {
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            File.WriteAllText(path, new string('x', (int)size - Environment.NewLine.Length) + Environment.NewLine);
            _read[path] = size;
        }
    }

    /// <summary>上次讀到哪裡之後多出來的內容。檔案太大而換掉時，先把舊檔剩下的讀完。</summary>
    private string NewText(string path)
    {
        var file = new FileInfo(path);
        var read = _read.GetValueOrDefault(path);
        if (!file.Exists || file.Length == read)
        {
            return string.Empty;
        }

        _read[path] = file.Length;
        return file.Length > read ? ReadFrom(path, read) : ReadFrom(Rotated(path), read) + ReadFrom(path, 0);
    }

    private static string Rotated(string path) => Path.GetFileName(path) == "api.log" ? path[..^".log".Length] + ".1.log" : path + ".old";

    private static string ReadFrom(string path, long position)
    {
        using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
        stream.Position = position;
        using var reader = new StreamReader(stream, Encoding.UTF8);
        return reader.ReadToEnd().TrimStart('\uFEFF');
    }

    private void ShowStatus()
    {
        string status;
        try
        {
            status = Query("SELECT written_at || ' ' || heartbeat_at || ' ' || ifnull(stopped_at, '~') || ' ' || app_version || ' ' || refresh_started_seq || '/' "
                + "|| refresh_done_seq || '/' || refresh_partial || ' ' || status_json FROM status_snapshot;").FirstOrDefault() ?? "none";
        }
        catch (SqliteException exception)
        {
            status = "unreadable " + exception.SqliteErrorCode.ToString(CultureInfo.InvariantCulture);
        }

        if (status != _shownStatus)
        {
            _shownStatus = status;
            Add("status " + Canonical.Line(status));
        }
    }

    private void DumpFiles()
    {
        var root = _workspace.Root;
        var files = Directory.EnumerateFiles(root, "*", SearchOption.AllDirectories)
            .Select(path => Path.GetRelativePath(root, path).Replace('\\', '/'))

            // 連線都關閉時 SQLite 會刪掉附屬檔，和資料的內容無關。
            .Where(name => !name.EndsWith("-wal", StringComparison.Ordinal) && !name.EndsWith("-shm", StringComparison.Ordinal))

            // C# 版的 error.log 帶堆疊，比較早換檔。
            .Where(name => name != "error.log.old")

            // 引擎不寫 .tmp。電腦上別的程式偶爾會在資料庫關閉時留下 CACHE.DB-SHM.tmp。
            .Where(name => !name.EndsWith(".tmp", StringComparison.Ordinal))
            .Order(StringComparer.Ordinal);
        _lines.Add("files " + string.Join(" ", files));
    }

    /// <summary>每一張資料表的每一列，值用 SQLite 自己的 quote() 寫成文字。</summary>
    private void DumpDatabase()
    {
        List<string> tables;
        try
        {
            tables = Query("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name;");
        }
        catch (SqliteException exception)
        {
            _lines.Add("db unreadable " + exception.SqliteErrorCode.ToString(CultureInfo.InvariantCulture));
            return;
        }

        foreach (var table in tables)
        {
            try
            {
                var columns = Query($"SELECT name FROM pragma_table_info('{table}') ORDER BY cid;");
                var show = string.Join(" || ' ' || ", columns.Select(column => $"quote({column})"));
                _lines.AddRange(Query($"SELECT {show} AS shown FROM {table} ORDER BY {string.Join(", ", columns)};").Select(row => $"db {table} {row}"));
            }
            catch (SqliteException exception)
            {
                _lines.Add($"db {table} unreadable " + exception.SqliteErrorCode.ToString(CultureInfo.InvariantCulture));
            }
        }
    }

    // ── 資料庫 ────────────────────────────────────────────────────

    private SqliteConnection Connect()
    {
        var connection = new SqliteConnection(new SqliteConnectionStringBuilder { DataSource = _workspace.Paths.CacheDbPath, Pooling = false }.ToString());
        connection.Open();
        return connection;
    }

    private List<string> Query(string sql)
    {
        using var connection = Connect();
        using var command = connection.CreateCommand();
        command.CommandText = sql;
        using var reader = command.ExecuteReader();
        var rows = new List<string>();
        while (reader.Read())
        {
            rows.Add(reader.GetString(0));
        }

        return rows;
    }

    private void Execute(string sql)
    {
        using var connection = Connect();
        Execute(connection, sql);
    }

    private static void Execute(SqliteConnection connection, string sql)
    {
        using var command = connection.CreateCommand();
        command.CommandText = sql;
        command.ExecuteNonQuery();
    }

    /// <summary>把某個資料表的根頁蓋成垃圾：其他資料表都還能讀，讀寫它時才回 SQLITE_CORRUPT（同 MonitorEngineReviewTests.CorruptTable）。</summary>
    private void Corrupt(string table)
    {
        long page;
        long size;
        try
        {
            Execute("PRAGMA wal_checkpoint(TRUNCATE);");
            page = long.Parse(Query($"SELECT CAST(rootpage AS TEXT) FROM sqlite_master WHERE name = '{table}';")[0], CultureInfo.InvariantCulture);
            size = long.Parse(Query("SELECT CAST(page_size AS TEXT) FROM pragma_page_size;")[0], CultureInfo.InvariantCulture);
        }
        catch (SqliteException)
        {
            // 已經壞到讀不出結構，不必再弄壞。
            return;
        }

        SqliteConnection.ClearAllPools();
        Overwrite((page - 1) * size, (int)size);
    }

    private void Overwrite(long position, int count)
    {
        using var file = new FileStream(_workspace.Paths.CacheDbPath, FileMode.Open, FileAccess.Write, FileShare.ReadWrite);
        file.Position = position;
        file.Write(Enumerable.Repeat((byte)0xFF, count).ToArray());
    }

    private static TimeSpan Milliseconds(JsonNode? node) => TimeSpan.FromMilliseconds(node!.Whole());

    /// <summary>
    /// 依序給出情境排好的 token：<c>t</c> 是名稱，null 是 gh 沒有登入，<c>fail</c> 是取得時出錯，<c>delay</c> 是 gh 要跑多久。
    /// 用到最後一個之後一直重複它。
    /// </summary>
    private sealed class TokenQueue(ScenarioClock clock, JsonArray first) : ITokenProvider
    {
        private readonly Queue<JsonNode> _next = new(first.Select(item => item!));
        private JsonNode? _current;

        public int Calls { get; private set; }

        public void Replace(JsonArray items)
        {
            _next.Clear();
            foreach (var item in items)
            {
                _next.Enqueue(item!.DeepClone());
            }
        }

        public async Task<TokenResult> GetTokenAsync(CancellationToken ct)
        {
            Calls++;
            ct.ThrowIfCancellationRequested();
            if (_next.TryDequeue(out var next))
            {
                _current = next;
            }

            var token = _current!;
            if (token.Long("delay") is var delay && delay > 0)
            {
                await Task.Delay(TimeSpan.FromMilliseconds(delay), clock, ct).ConfigureAwait(false);
            }

            if (token.Flag("fail"))
            {
                throw new InvalidOperationException("模擬取得 token 失敗");
            }

            return token.Text("t") is { } name
                ? new TokenResult(ScenarioServer.TokenText(name), Enum.Parse<TokenSource>(token.Text("src") ?? nameof(TokenSource.GhStored)), null)
                : new TokenResult(null, TokenSource.None, "gh 沒有登入");
        }
    }
}
