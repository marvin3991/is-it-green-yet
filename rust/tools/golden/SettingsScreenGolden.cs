using System.ComponentModel;
using System.Reflection;
using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;
using IsItGreenYet.App.Services;
using IsItGreenYet.App.ViewModels;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.GitHub;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Logging;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Tracking;

namespace IsItGreenYet.Golden;

/// <summary>
/// 設定頁與 repo 管理頁的比對共用：每一步只寫出和上一步不同的屬性，檔案才不會太大。
/// 資料在 presenter 的資料夾：<c>dotnet run --project rust/tools/golden -c Release -- rust/crates/presenter/tests/golden
/// settings_screen repos_screen settings_digit_normalization</c>。
/// </summary>
internal static class ScreenDump
{
    /// <summary>每一個公開的純值屬性；ViewModel 之後加了屬性，比對會因為多出來的名稱而失敗，不會漏掉。</summary>
    public static SortedDictionary<string, object?> Properties(object model)
    {
        var properties = new SortedDictionary<string, object?>(StringComparer.Ordinal);
        foreach (var property in model.GetType().GetProperties(BindingFlags.Public | BindingFlags.Instance))
        {
            if (property.PropertyType == typeof(string) || property.PropertyType == typeof(bool) || property.PropertyType == typeof(long))
            {
                properties[property.Name] = property.GetValue(model);
            }
        }

        return properties;
    }

    public static SortedDictionary<string, object?> Changes(
        SortedDictionary<string, object?> before, SortedDictionary<string, object?> after) =>
        new(after.Where(pair => !before.TryGetValue(pair.Key, out var old) || !Equals(old, pair.Value))
            .ToDictionary(pair => pair.Key, pair => pair.Value), StringComparer.Ordinal);

    /// <summary>
    /// 依序挑出「帶來沒看過的情況」的序列，直到檔案大小的上限：可以跑很多種子，少見的組合也選得到，檔案不會太大。
    /// </summary>
    public static IEnumerable<object> Select(IEnumerable<(object Line, IReadOnlyCollection<string> Cases)> sequences)
    {
        const int MaxBytes = 380_000;
        var options = new JsonSerializerOptions { Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping };
        var seen = new HashSet<string>(StringComparer.Ordinal);
        var bytes = 0;
        foreach (var (line, cases) in sequences)
        {
            if (cases.All(seen.Contains))
            {
                continue;
            }

            bytes += JsonSerializer.SerializeToUtf8Bytes(line, options).Length;
            if (bytes > MaxBytes)
            {
                yield break;
            }

            seen.UnionWith(cases);
            yield return line;
        }
    }

    public static MonitorSnapshot Snapshot(
        IReadOnlyList<RepoStatusRow> repos, bool repoListFetched, AuthStatus auth, TokenSource source, ConnectionIssue issues) =>
        new([], new StatusSummary(OverallState.NoData, 0, 0, 0, issues), null, null, repos, null, new LoadingProgress(0, 0), auth, source,
            null, false, RefreshMode.Auto, new HashSet<long>(), new Dictionary<long, EtaInfo>(), new Dictionary<long, TimeSpan>(),
            new Dictionary<long, IReadOnlyList<int>>())
        {
            RepoListFetched = repoListFetched,
        };

    /// <summary>注入的失敗，名稱兩邊共用。</summary>
    public static Exception Fault(string name) => name switch
    {
        "io" => new IOException("磁碟已滿"),
        "invalid" => new InvalidOperationException("登錄檔寫不進去"),
        "os" => new Win32Exception(1312, "指定的登入工作階段不存在。"),
        "argument" => new ArgumentException("太長：pat-one"),
        "format" => new FormatException("{0} 格式錯誤"),
        "cancelled" => new OperationCanceledException(),
        "disposed" => new ObjectDisposedException("engine"),
        _ => throw new ArgumentOutOfRangeException(nameof(name), name, null),
    };
}

/// <summary>
/// 設定頁（<see cref="SettingsViewModel"/>）：固定種子的操作序列，每一步之後的所有屬性、對外部資源的每一次呼叫，
/// 以及最後寫進 error.log 的標題。
/// </summary>
internal sealed class SettingsScreenGolden : IGolden
{
    private const int Sequences = 2000;
    private const int Operations = 22;

    /// <summary>1,281 與 1,280 個字元（認證管理員的上限是 2,560 bytes）；檔案裡只寫名稱。</summary>
    private const string TooLong = "<too long>";
    private const string Longest = "<longest>";

    private static readonly string[] Pats =
    [
        "pat-one", "pat-one", "pat-one", "pat-two", "pat-two", "\u3000 pat-one\r\n", "", " ", "\u00a0", "pat one", "pat\u200bone", "pat-一", "pat\tone",
        "~!", TooLong, Longest, " " + Longest + " ",
    ];

    private static readonly string[] Numbers =
    [
        "12", "5", "200", "3", "2", "120", "60", "121", "61", "1", "20", "19", "5000", "5001", "0", "-5", "+30", "", " ", " 45 ", "\u300045\u3000", "４５", "＋４５",
        "²⁰", "㉑", "⑳", "4 5", "45.0", "1e2", "0x20", "4５", "٤٥", "0000000000045", "2147483648", "99999999999999999999", "四十五", "45\0", "45 \0", "\ufeff45",
        "𝟒𝟓", "⁺45", "+", "＋", "45秒",
    ];

    private static readonly string[] Outcomes =
        ["Ok", "Ok", "Ok", "Ok", "OkWithoutValue", "Unauthorized", "Unauthorized", "RateLimited", "Forbidden", "ServerError", "NetworkError", "cancelled", "disposed", "format"];

    private static readonly int[] StatusCodes = [0, 200, 401, 403, 500, 503];

    public string Name => "settings_screen";

    public string Crate => "presenter";

    public IEnumerable<object> Lines()
    {
        foreach (var line in ScreenDump.Select(Enumerable.Range(0, Sequences).Select(seed => new Sequence(new Random(seed)).Run())))
        {
            yield return line;
        }

        UiText.Current = AppLanguage.TraditionalChinese;
    }

    private static string Expand(string pat) =>
        pat.Replace(TooLong, new string('x', 1281), StringComparison.Ordinal).Replace(Longest, new string('x', 1280), StringComparison.Ordinal);

    private static string Shorten(string pat) => pat.Length switch { 1281 => TooLong, 1280 => Longest, _ => pat };

    private sealed class Sequence : ICredentialStore
    {
        private readonly Random _random;
        private readonly List<string> _calls = [];
        private readonly CancellationTokenSource _lifetime = new();
        private readonly AppSettings _settings;
        private readonly EngineFeed _engine;

        private bool _startupEnabled;
        private bool _startupLegacy;
        private string? _account;
        private string _accountFault = "";
        private string? _stored;

        // 每一次呼叫依序拿一個；空字串或用完了就是成功。
        private readonly Queue<string> _saveFaults = [];
        private readonly Queue<string> _startupFaults = [];
        private readonly Queue<string> _credentialFaults = [];

        private TaskCompletionSource<ApiResult<AccountInfo>>? _verify;
        private TaskCompletionSource<ConnectionCheckResult>? _check;

        public Sequence(Random random)
        {
            _random = random;
            _engine = new EngineFeed(command => _calls.Add("post " + Text(command)), (_, _) => throw new InvalidOperationException());
            _settings = new AppSettings
            {
                AuthMode = Flag() ? AuthMode.Pat : AuthMode.GhCli,
                IgnoreGhTokenEnv = Flag(),
                IncludeForks = Flag(),
                IncludeCollaboratorRepos = Flag(),
                NotifyTrackedFailure = Flag(),
                NotifyMyRunSuccess = Flag(),
                NotifyWatchedRunDone = Flag(),
                FailureToastSeconds = random.Next(3, 121),
                SuccessToastSeconds = random.Next(2, 61),
                LogTailLines = random.Next(20, 5001),
                AllowWriteActions = Flag(),
                AlwaysOnTop = Flag(),
                RunAtStartup = Flag(),
                MinimizeToTray = Flag(),
                CheckForUpdates = Flag(),
                Language = Flag() ? AppLanguage.English : AppLanguage.TraditionalChinese,
            };
            _startupEnabled = Flag();
            _startupLegacy = _startupEnabled && Flag();
            _account = Flag() ? "alice" : null;
            _stored = random.Pick<string?>(["pat-old", "pat-old", null, "", " \u3000"]);
        }

        public (object Line, IReadOnlyCollection<string> Cases) Run()
        {
            var cases = new HashSet<string>(StringComparer.Ordinal);
            var directory = Path.Combine(Path.GetTempPath(), "iigy-golden-" + Guid.NewGuid().ToString("N"));
            UiText.Current = Flag() ? AppLanguage.English : AppLanguage.TraditionalChinese;
            var start = new
            {
                language = UiText.Current.ToString(),
                settings = Text(_settings),
                startup = _startupEnabled,
                legacy = _startupLegacy,
                account = _account,
                stored = _stored,
                snapshot = _random.Chance(0.7) ? Publish() : null,
            };
            var errorLog = new ErrorLog(directory, new SecretRedactor(), TimeProvider.System);
            var model = new SettingsViewModel(new SettingsDependencies(
                _settings,
                Save,
                _engine,
                _ => (_check = new()).Task,
                (token, _) =>
                {
                    _calls.Add("verify " + Shorten(token));
                    return (_verify = new()).Task;
                },
                this,
                () => _startupEnabled,
                () => _startupLegacy,
                SetStartup,
                ReadAccount,
                errorLog));

            var steps = new List<object>();
            var before = new SortedDictionary<string, object?>(StringComparer.Ordinal);
            Record(new { op = "open" }, null);
            Task<bool>? save = null;
            for (var index = 0; index < Operations; index++)
            {
                Step();
            }

            var log = Path.Combine(directory, "error.log");
            var contexts = File.Exists(log)
                ? File.ReadAllLines(log).Where(line => line.StartsWith('[')).Select(line => line[(line.IndexOf(']') + 2)..]).ToArray()
                : [];
            if (Directory.Exists(directory))
            {
                Directory.Delete(directory, recursive: true);
            }

            cases.UnionWith(contexts);
            return (new { start, steps, contexts, settings = Text(_settings) }, cases);

            void Record(object op, string? result)
            {
                var after = ScreenDump.Properties(model);
                steps.Add(new { op, result, calls = _calls.ToArray(), set = ScreenDump.Changes(before, after) });

                // 一種情況：呼叫的順序（不含設定的內容）、結果與畫面上的錯誤。
                cases.Add(string.Join('|', _calls.Select(call => string.Join(' ', call.Split(' ').Where(word => !word.Contains(',')))).Append(result).Append(model.ErrorText)));
                before = after;
                _calls.Clear();
            }

            string Result()
            {
                if (!save!.IsCompleted)
                {
                    return "pending";
                }

                return save.IsFaulted ? save.Exception!.InnerException!.GetType().Name
                    : save.IsCanceled ? nameof(OperationCanceledException)
                    : save.Result ? "saved" : "not saved";
            }

            void Step()
            {
                // 等驗證的期間多半直接給結果，偶爾先做別的事。
                if (_verify is { } verify && _random.Chance(0.6))
                {
                    var outcome = _random.Pick(Outcomes);
                    var status = _random.Pick(StatusCodes);
                    _verify = null;
                    if (outcome is "cancelled" or "disposed" or "format")
                    {
                        verify.SetException(ScreenDump.Fault(outcome));
                    }
                    else
                    {
                        var account = outcome == "Ok" ? new AccountInfo(1, "alice") : null;
                        verify.SetResult(new ApiResult<AccountInfo>
                        {
                            Outcome = outcome == "OkWithoutValue" ? ApiOutcome.Ok : Enum.Parse<ApiOutcome>(outcome),
                            Value = account,
                            StatusCode = status,
                        });
                    }

                    Record(new { op = "verified", outcome, status }, Result());
                    return;
                }

                switch (_random.Next(24))
                {
                    case < 6:
                        var pat = _random.Pick(Pats);
                        var again = _verify is not null;
                        var started = model.SaveAsync(Expand(pat), _lifetime.Token);
                        if (!again)
                        {
                            save = started;
                        }

                        Record(new { op = "save", pat }, again ? started.Result ? "saved" : "not saved" : Result());
                        return;

                    case < 10:
                        Record(Edit(model), null);
                        return;

                    case < 12:
                        var isPat = Flag() || Flag();
                        if (isPat)
                        {
                            model.IsPatMode = true;
                        }
                        else
                        {
                            model.IsGhCliMode = true;
                        }

                        Record(new { op = "auth", pat = isPat }, null);
                        return;

                    case < 14:
                        var snapshot = Publish();
                        model.ApplySnapshot(_engine.LatestSnapshot!);
                        Record(snapshot, null);
                        return;

                    case 14:
                        model.RequestClearPat();
                        Record(new { op = "clear" }, null);
                        return;

                    case 15:
                        model.CancelClearPat();
                        Record(new { op = "keep" }, null);
                        return;

                    case < 19:
                        Record(Faults(), null);
                        return;

                    case 19:
                        // 設定頁開著的期間，別的地方改了設定、登錄檔或帳號。
                        _settings.AlwaysOnTop = Flag();
                        _settings.IgnoreGhTokenEnv = Flag();
                        _settings.RefreshMode = _random.Pick(Enum.GetValues<RefreshMode>());
                        _startupEnabled = Flag();
                        _startupLegacy = _startupEnabled && Flag();
                        _account = _random.Pick<string?>(["alice", "bob", null]);
                        _accountFault = _random.Chance(0.2) ? "format" : "";
                        Record(
                            new { op = "outside", settings = Text(_settings), startup = _startupEnabled, legacy = _startupLegacy, account = _account, accountFault = _accountFault },
                            null);
                        return;

                    case 20:
                        UiText.Current = Flag() ? AppLanguage.English : AppLanguage.TraditionalChinese;
                        model.RefreshLanguage();
                        Record(new { op = "language", language = UiText.Current.ToString() }, null);
                        return;

                    case 21 or 22:
                        if (_check is { } check)
                        {
                            _check = null;
                            Record(FinishCheck(check), null);
                        }
                        else
                        {
                            _ = model.CheckConnectionAsync(_lifetime.Token);
                            Record(new { op = "check" }, null);
                        }

                        return;

                    default:
                        if (_random.Chance(0.2))
                        {
                            _lifetime.Cancel();
                            Record(new { op = "cancel" }, null);
                        }
                        else
                        {
                            model.ReportLinkFailed(new InvalidOperationException("x"));
                            Record(new { op = "link" }, null);
                        }

                        return;
                }
            }
        }

        private object Edit(SettingsViewModel model)
        {
            var field = _random.Next(15);
            var flag = Flag();
            var number = _random.Pick(Numbers);
            switch (field)
            {
                case 0: model.IgnoreGhTokenEnv = flag; break;
                case 1: model.IncludeForks = flag; break;
                case 2: model.IncludeCollaboratorRepos = flag; break;
                case 3: model.NotifyTrackedFailure = flag; break;
                case 4: model.NotifyMyRunSuccess = flag; break;
                case 5: model.NotifyWatchedRunDone = flag; break;
                case 6: model.AllowWriteActions = flag; break;
                case 7: model.AlwaysOnTop = flag; break;
                case 8: model.RunAtStartup = flag; break;
                case 9: model.MinimizeToTray = flag; break;
                case 10: model.CheckForUpdates = flag; break;
                case 11 when flag: model.IsEnglish = true; break;
                case 11: model.IsTraditionalChinese = true; break;
                case 12: model.FailureToastSecondsText = number; break;
                case 13: model.SuccessToastSecondsText = number; break;
                default: model.LogTailLinesText = number; break;
            }

            return new { op = "edit", field, flag, number };
        }

        private object Faults()
        {
            Refill(_saveFaults, ["", "io", "io", "format"]);
            Refill(_startupFaults, ["", "invalid", "invalid", "format"]);
            Refill(_credentialFaults, ["", "os", "argument", "format", "disposed", "cancelled"]);
            return new { op = "faults", save = _saveFaults.ToArray(), startup = _startupFaults.ToArray(), credential = _credentialFaults.ToArray() };
        }

        private void Refill(Queue<string> faults, string[] choices)
        {
            faults.Clear();
            for (var count = _random.Next(3); count > 0; count--)
            {
                faults.Enqueue(_random.Pick(choices));
            }
        }

        private static void Next(Queue<string> faults)
        {
            if (faults.TryDequeue(out var fault) && fault.Length > 0)
            {
                throw ScreenDump.Fault(fault);
            }
        }

        private object FinishCheck(TaskCompletionSource<ConnectionCheckResult> check)
        {
            var fault = _random.Pick(["", "", "", "cancelled", "disposed", "format"]);
            var login = _random.Pick<string?>(["alice", "carol", null]);
            var note = _random.Pick<string?>([null, "可能看不到 {0} 私有 repo"]);
            const string Message = "看得到 3 個 repo（其中私有 1 個）";
            if (fault.Length > 0)
            {
                check.SetException(ScreenDump.Fault(fault));
            }
            else
            {
                check.SetResult(new ConnectionCheckResult(login is not null, login, 3, 1, note, Message));
            }

            return new { op = "checked", fault, login, note, message = Message };
        }

        private object Publish()
        {
            var auth = _random.Pick([AuthStatus.Ok, AuthStatus.Ok, AuthStatus.Unauthorized, AuthStatus.Unknown]);
            var source = _random.Pick(Enum.GetValues<TokenSource>());
            var issues = _random.Pick(
                [ConnectionIssue.None, ConnectionIssue.None, ConnectionIssue.None, ConnectionIssue.Unauthorized, ConnectionIssue.Offline,
                    ConnectionIssue.RateLimited, ConnectionIssue.VersionError, ConnectionIssue.RateLimited | ConnectionIssue.VersionError]);
            _engine.Publish(ScreenDump.Snapshot([], false, auth, source, issues));
            return new { op = "snapshot", auth = auth.ToString(), source = source.ToString(), issues = (int)issues };
        }

        private void Save()
        {
            _calls.Add("save " + Text(_settings));
            Next(_saveFaults);
        }

        private void SetStartup(bool enabled)
        {
            _calls.Add("startup " + (enabled ? "on" : "off"));
            Next(_startupFaults);
            _startupEnabled = enabled;
            _startupLegacy = false;
        }

        private AccountInfo? ReadAccount()
        {
            if (_accountFault.Length > 0)
            {
                throw ScreenDump.Fault(_accountFault);
            }

            return _account is null ? null : new AccountInfo(1, _account);
        }

        string? ICredentialStore.Read(string target)
        {
            _calls.Add("read");
            Next(_credentialFaults);
            return _stored;
        }

        void ICredentialStore.Write(string target, string secret)
        {
            _calls.Add("write " + Shorten(secret));
            Next(_credentialFaults);
            _stored = secret;
        }

        void ICredentialStore.Delete(string target)
        {
            _calls.Add("delete");
            Next(_credentialFaults);
            _stored = null;
        }

        private bool Flag() => _random.Next(2) == 0;

        private static string Text(EngineCommand command) => command switch
        {
            EngineCommand.SettingsChanged changed => "SettingsChanged " + Text(changed.Settings),
            _ => command.GetType().Name,
        };

        /// <summary>設定頁改得到的 16 個欄位，加上它不能動到的更新模式。</summary>
        private static string Text(AppSettings settings)
        {
            var text = new StringBuilder(settings.AuthMode + "," + settings.Language + "," + settings.RefreshMode + ",");
            foreach (var flag in (bool[])
            [
                settings.IgnoreGhTokenEnv, settings.IncludeForks, settings.IncludeCollaboratorRepos, settings.NotifyTrackedFailure,
                settings.NotifyMyRunSuccess, settings.NotifyWatchedRunDone, settings.AllowWriteActions, settings.AlwaysOnTop,
                settings.RunAtStartup, settings.MinimizeToTray, settings.CheckForUpdates,
            ])
            {
                text.Append(flag ? '1' : '0');
            }

            return text.Append(',').Append(settings.FailureToastSeconds).Append(',').Append(settings.SuccessToastSeconds)
                .Append(',').Append(settings.LogTailLines).ToString();
        }
    }
}
